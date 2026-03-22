// SNOWCODE - ソフトウェア製品
// (C) SNOWCODE
// 開発者: 雪符しき
// https://snowcode.jp
// 問い合わせ: info@snowcode.jp

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;

use crate::state::AppState;

#[derive(Deserialize)]
pub struct MountRequest {
    pub client_id: String,
    pub mount_path: String,
}

#[derive(Deserialize)]
pub struct UnmountRequest {
    pub mount_path: String,
}

/// Expand ~ to home directory
fn expand_tilde(path: &str) -> String {
    if path.starts_with("~/") || path == "~" {
        if let Ok(home) = std::env::var("HOME") {
            return path.replacen('~', &home, 1);
        }
    }
    path.to_string()
}

/// Check if path is safe (no traversal, within allowed base)
fn validate_mount_path(path: &str, allowed_base: &str) -> Result<String, String> {
    // Reject paths containing ".."
    if path.contains("..") {
        return Err("Path must not contain '..'".to_string());
    }

    let expanded = expand_tilde(path);
    let allowed_expanded = expand_tilde(allowed_base);

    // Normalize: ensure both end consistently
    let expanded_clean = expanded.trim_end_matches('/');
    let allowed_clean = allowed_expanded.trim_end_matches('/');

    // Must be under allowed base
    if !expanded_clean.starts_with(allowed_clean) {
        return Err(format!(
            "Mount path must be under '{}' (got '{}')",
            allowed_base, path
        ));
    }

    Ok(expanded)
}

/// Validate that a string looks like a UUID (8-4-4-4-12 hex)
fn is_valid_uuid(s: &str) -> bool {
    uuid::Uuid::parse_str(s).is_ok()
}

/// POST /api/mount
/// Body: {"client_id": "xxx", "mount_path": "~/Public/mount"}
/// Mounts the WebDAV share. Uses 127.0.0.1 HTTP (port 17200) which bypasses
/// macOS Tahoe's HTTP WebDAV block (only blocks non-loopback HTTP).
pub async fn mount_webdav(
    State(state): State<Arc<AppState>>,
    Json(body): Json<MountRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let client_id = &body.client_id;

    // Validate client_id is UUID format
    if !is_valid_uuid(client_id) {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid client_id format"})),
        ));
    }

    // Validate mount path is under allowed base directory
    let base_mount_path = match validate_mount_path(&body.mount_path, &state.allowed_mount_base) {
        Ok(path) => path,
        Err(e) => {
            return Err((
                StatusCode::FORBIDDEN,
                Json(json!({"error": e})),
            ));
        }
    };
    let base_mount_path = &base_mount_path;

    // Check client exists
    {
        let clients = state.clients.read().await;
        if !clients.contains_key(client_id) {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({"error": "クライアントが見つかりません"})),
            ));
        }
    }

    // Create mount point: base_mount_path/ljc-{client_id_short}
    let short_id = &client_id[..8.min(client_id.len())];
    let mount_point = format!("{}/ljc-{}", base_mount_path.trim_end_matches('/'), short_id);

    // Clean up any stale mounts under the base path before proceeding.
    // When a Windows client reconnects it gets a new UUID, leaving the old
    // mount as a dead entry (Permission denied in Finder). Unmount all
    // ljc-* mounts under the base path that are no longer backed by a
    // live client.
    cleanup_stale_mounts(base_mount_path, &state).await;

    // If the mount point itself is already mounted (e.g. stale), unmount it first
    if is_mount_point(&mount_point).await {
        tracing::info!("Mount point already occupied, unmounting: {}", mount_point);
        let _ = tokio::process::Command::new("diskutil")
            .args(["unmount", &mount_point])
            .output()
            .await;
        // Give the system a moment to release the mount
        tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
    }

    // Create mount-point directory (and all parents)
    let mkdir_result = tokio::process::Command::new("mkdir")
        .args(["-p", &mount_point])
        .output()
        .await;

    match mkdir_result {
        Ok(output) if !output.status.success() => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::error!("mkdir failed: {}", stderr);
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("ディレクトリ作成失敗: {}", stderr)})),
            ));
        }
        Err(e) => {
            return Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("mkdir実行エラー: {}", e)})),
            ));
        }
        _ => {}
    }

    // Verify the mount-point directory actually exists before mounting
    if !std::path::Path::new(&mount_point).is_dir() {
        tracing::error!("Mount point directory missing after mkdir: {}", mount_point);
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("マウントポイントのディレクトリが作成されていません: {}", mount_point)})),
        ));
    }

    let port = state.port;
    let webdav_url = format!("http://127.0.0.1:{}/webdav/{}/", port, client_id);

    tracing::info!("Mounting WebDAV: {} -> {}", webdav_url, mount_point);

    // macOS Tahoe: mount_webdav -S creates mounts that get Permission denied
    // on read. Finder "mount volume" works and mounts to /Volumes/.
    // Use Finder as the primary (and only) strategy.
    let applescript = format!(
        r#"tell application "Finder" to mount volume "{}""#,
        webdav_url
    );

    tracing::info!("Mounting via Finder ...");
    let finder_result = tokio::process::Command::new("osascript")
        .args(["-e", &applescript])
        .output()
        .await;

    match finder_result {
        Ok(output) if output.status.success() => {
            let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
            tracing::info!("Finder mount success: stdout={}", stdout);

            // Finder mounts to /Volumes/<last-path-segment>. Wait briefly
            // for the mount to appear in the mount table.
            tokio::time::sleep(tokio::time::Duration::from_millis(1000)).await;

            let actual_mount = find_webdav_mount(client_id)
                .await
                .unwrap_or_else(|| format!("/Volumes/{}", client_id));

            tracing::info!("Actual mount point: {}", actual_mount);

            Ok(Json(json!({
                "ok": true,
                "mount_point": actual_mount,
                "webdav_url": webdav_url,
            })))
        }
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            tracing::error!("Finder mount failed: {}", stderr.trim());
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": format!("マウント失敗: {}", stderr.trim()),
                    "mount_point": mount_point,
                })),
            ))
        }
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("osascript実行エラー: {}", e)})),
        )),
    }
}

/// Find the actual mount point for a WebDAV client from system mount table.
async fn find_webdav_mount(client_id: &str) -> Option<String> {
    let output = tokio::process::Command::new("mount")
        .output()
        .await
        .ok()?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    for line in stdout.lines() {
        if line.contains(client_id) || line.contains("/webdav/") {
            let parts: Vec<&str> = line.splitn(3, " on ").collect();
            if let Some(rest) = parts.get(1) {
                let mount_point = rest.split(" (").next().unwrap_or("").trim().to_string();
                if !mount_point.is_empty() {
                    return Some(mount_point);
                }
            }
        }
    }
    None
}

/// POST /api/unmount
/// Body: {"mount_path": "/Volumes/<client_id>" or "/Users/.../mount/ljc-xxx"}
pub async fn unmount_webdav(
    State(_state): State<Arc<AppState>>,
    Json(body): Json<UnmountRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let mount_path = &body.mount_path;

    // Reject path traversal
    if mount_path.contains("..") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Invalid path"})),
        ));
    }

    // Only allow unmounting our WebDAV mounts: verify the path is actually
    // a WebDAV mount with our server's URL before unmounting.
    let is_our_mount = is_our_webdav_mount(mount_path).await;
    if !is_our_mount {
        return Err((
            StatusCode::FORBIDDEN,
            Json(json!({"error": "Not a SnowSync WebDAV mount"})),
        ));
    }

    tracing::info!("Unmounting: {}", mount_path);

    let result = tokio::process::Command::new("diskutil")
        .args(["unmount", mount_path])
        .output()
        .await;

    match result {
        Ok(output) => {
            if output.status.success() {
                tracing::info!("Unmount success: {}", mount_path);
                Ok(Json(json!({
                    "ok": true,
                    "mount_path": mount_path,
                })))
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr);
                Err((
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({"error": format!("アンマウント失敗: {}", stderr)})),
                ))
            }
        }
        Err(e) => Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({"error": format!("umount実行エラー: {}", e)})),
        )),
    }
}

/// GET /api/mounts
/// Returns list of currently mounted WebDAV filesystems.
pub async fn list_mounts(
    State(state): State<Arc<AppState>>,
) -> Json<Value> {
    let port_str = state.port.to_string();
    let https_port_str = (state.port + 1).to_string();
    let result = tokio::process::Command::new("mount")
        .output()
        .await;

    match result {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let mounts: Vec<Value> = stdout
                .lines()
                .filter(|line| {
                    line.contains("webdav")
                        || line.contains(&port_str)
                        || line.contains(&https_port_str)
                        || line.contains("/webdav/")
                })
                .map(|line| {
                    let parts: Vec<&str> = line.splitn(3, " on ").collect();
                    let url = parts.first().unwrap_or(&"").trim().to_string();
                    let rest = parts.get(1).unwrap_or(&"").trim().to_string();
                    let mount_point = rest.split(" (").next().unwrap_or("").to_string();
                    json!({
                        "url": url,
                        "mount_point": mount_point,
                        "raw": line,
                    })
                })
                .collect();
            Json(json!(mounts))
        }
        Err(_) => Json(json!([])),
    }
}

/// Check if a path is currently a mount point.
async fn is_mount_point(path: &str) -> bool {
    let output = tokio::process::Command::new("mount")
        .output()
        .await;
    match output {
        Ok(o) => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            stdout.lines().any(|line| line.contains(path))
        }
        Err(_) => false,
    }
}

/// Check if the given path is a WebDAV mount from our server.
async fn is_our_webdav_mount(path: &str) -> bool {
    let output = match tokio::process::Command::new("mount").output().await {
        Ok(o) => o,
        Err(_) => return false,
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout.lines().any(|line| {
        line.contains("/webdav/") && {
            let parts: Vec<&str> = line.splitn(3, " on ").collect();
            let rest = parts.get(1).unwrap_or(&"").trim();
            let mp = rest.split(" (").next().unwrap_or("").trim();
            mp == path
        }
    })
}

/// Unmount any WebDAV mounts whose client_id is no longer in the server's
/// connected-client list. Checks both /Volumes/ (Finder mounts) and
/// custom mount paths. This prevents stale mounts from lingering after
/// a client reconnects with a new ID.
async fn cleanup_stale_mounts(_base_path: &str, state: &Arc<AppState>) {
    let output = match tokio::process::Command::new("mount").output().await {
        Ok(o) => o,
        Err(_) => return,
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let clients = state.clients.read().await;

    for line in stdout.lines() {
        if !line.contains("/webdav/") {
            continue;
        }
        let parts: Vec<&str> = line.splitn(3, " on ").collect();
        let url = parts.first().unwrap_or(&"").trim();
        let rest = parts.get(1).unwrap_or(&"").trim();
        let mp = rest.split(" (").next().unwrap_or("").trim();

        // Extract client_id from the WebDAV URL: .../webdav/<client_id>/
        let client_id = url
            .rsplit("/webdav/")
            .next()
            .unwrap_or("")
            .trim_end_matches('/');

        if client_id.is_empty() {
            continue;
        }

        // If this client is still connected, leave the mount alone
        if clients.contains_key(client_id) {
            continue;
        }

        // Stale mount — unmount it
        tracing::info!("Cleaning up stale mount: {} (client {} gone)", mp, client_id);
        let _ = tokio::process::Command::new("diskutil")
            .args(["unmount", mp])
            .output()
            .await;
    }
}
