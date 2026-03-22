// SNOWCODE - ソフトウェア製品
// (C) SNOWCODE
// 開発者: 雪符しき
// https://snowcode.jp
// 問い合わせ: info@snowcode.jp

use axum::extract::ws::Message;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::oneshot;
use tokio::time::{timeout, Duration};

use crate::state::AppState;

/// Default directories/files to skip during sync.
const SKIP_NAMES: &[&str] = &[
    "node_modules",
    ".git",
    "__pycache__",
    ".venv",
    "venv",
    ".next",
    "target",
    "dist",
    "build",
    ".DS_Store",
    "Thumbs.db",
];

#[derive(Deserialize)]
pub struct SyncRequest {
    pub client_id: String,
    /// Remote path to copy (e.g. "/" for root)
    #[serde(default = "default_remote_path")]
    pub remote_path: String,
    /// Local destination directory
    pub dest: String,
    /// Additional directory names to skip
    #[serde(default)]
    pub skip: Vec<String>,
}

fn default_remote_path() -> String {
    "/".to_string()
}

/// Send a command to the Windows client and wait for the response.
async fn send_command(
    state: &Arc<AppState>,
    client_id: &str,
    cmd: Value,
) -> Result<Value, String> {
    let request_id = uuid::Uuid::new_v4().to_string();
    let mut cmd = cmd;
    cmd["id"] = json!(request_id);

    let tx = {
        let clients = state.clients.read().await;
        match clients.get(client_id) {
            Some(client) => client.tx.clone(),
            None => return Err("Client not found".to_string()),
        }
    };

    let (resp_tx, resp_rx) = oneshot::channel();
    {
        let mut pending = state.pending.write().await;
        pending.insert(request_id.clone(), resp_tx);
    }

    if tx.send(Message::Text(cmd.to_string().into())).is_err() {
        let mut pending = state.pending.write().await;
        pending.remove(&request_id);
        return Err("Failed to send to client".to_string());
    }

    match timeout(Duration::from_secs(60), resp_rx).await {
        Ok(Ok(response)) => {
            if response.get("ok").and_then(|v| v.as_bool()).unwrap_or(false) {
                Ok(response)
            } else {
                let err = response
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Unknown error");
                Err(err.to_string())
            }
        }
        Ok(Err(_)) => Err("Client connection lost".to_string()),
        Err(_) => {
            let mut pending = state.pending.write().await;
            pending.remove(&request_id);
            Err("Request timed out".to_string())
        }
    }
}

/// Simple base64 decoder (same as webdav_bridge).
fn base64_decode(s: &str) -> Vec<u8> {
    use std::collections::HashMap;
    let chars = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let map: HashMap<u8, u8> = chars
        .bytes()
        .enumerate()
        .map(|(i, b)| (b, i as u8))
        .collect();

    let mut result = Vec::new();
    let bytes: Vec<u8> = s
        .bytes()
        .filter(|b| *b != b'=' && *b != b'\n' && *b != b'\r')
        .collect();

    for chunk in bytes.chunks(4) {
        let vals: Vec<u8> = chunk.iter().filter_map(|b| map.get(b).copied()).collect();
        if vals.len() >= 2 {
            result.push((vals[0] << 2) | (vals[1] >> 4));
        }
        if vals.len() >= 3 {
            result.push((vals[1] << 4) | (vals[2] >> 2));
        }
        if vals.len() >= 4 {
            result.push((vals[2] << 6) | vals[3]);
        }
    }
    result
}

/// Recursively copy files from the Windows client to a local directory.
async fn copy_recursive(
    state: &Arc<AppState>,
    client_id: &str,
    remote_path: &str,
    local_dir: &Path,
    skip: &[String],
    stats: &mut SyncStats,
) -> Result<(), String> {
    // Read remote directory
    let resp = send_command(
        state,
        client_id,
        json!({ "type": "readdir", "path": remote_path }),
    )
    .await?;

    let entries = resp
        .get("data")
        .and_then(|d| d.as_array())
        .cloned()
        .unwrap_or_default();

    // Process entries — collect files first, then directories
    let mut dirs = Vec::new();
    let mut files = Vec::new();

    for entry in &entries {
        let name = entry.get("name").and_then(|v| v.as_str()).unwrap_or("");
        let is_dir = entry.get("is_dir").and_then(|v| v.as_bool()).unwrap_or(false);

        if name.is_empty() || name == "." || name == ".." {
            continue;
        }

        // Check skip list
        if SKIP_NAMES.contains(&name) || skip.contains(&name.to_string()) {
            stats.skipped += 1;
            continue;
        }

        if is_dir {
            dirs.push(name.to_string());
        } else {
            files.push(name.to_string());
        }
    }

    // Download files concurrently (up to 4 at a time)
    let semaphore = Arc::new(tokio::sync::Semaphore::new(4));
    let mut handles = Vec::new();

    for name in files {
        let remote_file = if remote_path == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", remote_path.trim_end_matches('/'), name)
        };
        let local_file = local_dir.join(&name);
        let state = state.clone();
        let client_id = client_id.to_string();
        let sem = semaphore.clone();

        handles.push(tokio::spawn(async move {
            let _permit = sem.acquire().await.unwrap();
            let resp = send_command(
                &state,
                &client_id,
                json!({ "type": "readFile", "path": remote_file }),
            )
            .await?;

            let data_str = resp
                .get("data")
                .and_then(|d| d.get("data"))
                .and_then(|d| d.as_str())
                .unwrap_or("");

            let bytes = base64_decode(data_str);
            let size = bytes.len() as u64;

            tokio::fs::write(&local_file, &bytes)
                .await
                .map_err(|e| format!("Write error {}: {}", local_file.display(), e))?;

            Ok::<u64, String>(size)
        }));
    }

    // Collect results
    for handle in handles {
        match handle.await {
            Ok(Ok(size)) => {
                stats.files += 1;
                stats.bytes += size;
            }
            Ok(Err(e)) => {
                tracing::warn!("Sync file error: {}", e);
                stats.errors += 1;
            }
            Err(e) => {
                tracing::warn!("Sync task error: {}", e);
                stats.errors += 1;
            }
        }
    }

    // Recurse into subdirectories
    for name in dirs {
        let remote_sub = if remote_path == "/" {
            format!("/{}", name)
        } else {
            format!("{}/{}", remote_path.trim_end_matches('/'), name)
        };
        let local_sub = local_dir.join(&name);

        tokio::fs::create_dir_all(&local_sub)
            .await
            .map_err(|e| format!("mkdir error {}: {}", local_sub.display(), e))?;

        stats.dirs += 1;

        if let Err(e) = Box::pin(copy_recursive(
            state, client_id, &remote_sub, &local_sub, skip, stats,
        ))
        .await
        {
            tracing::warn!("Sync dir error {}: {}", remote_sub, e);
            stats.errors += 1;
        }
    }

    Ok(())
}

#[derive(Default)]
struct SyncStats {
    files: u64,
    dirs: u64,
    bytes: u64,
    skipped: u64,
    errors: u64,
}

/// POST /api/sync
/// Body: {"client_id": "xxx", "dest": "~/Projects/myproject", "skip": ["node_modules"]}
/// Recursively copies files from the Windows client to a local directory.
pub async fn sync_files(
    State(state): State<Arc<AppState>>,
    Json(body): Json<SyncRequest>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let client_id = &body.client_id;

    // Check client exists
    {
        let clients = state.clients.read().await;
        if !clients.contains_key(client_id) {
            return Err((
                StatusCode::NOT_FOUND,
                Json(json!({"error": "Client not found"})),
            ));
        }
    }

    // Expand ~ in destination
    let dest = if body.dest.starts_with("~/") {
        if let Ok(home) = std::env::var("HOME") {
            body.dest.replacen('~', &home, 1)
        } else {
            body.dest.clone()
        }
    } else {
        body.dest.clone()
    };

    // Reject path traversal
    if dest.contains("..") {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(json!({"error": "Path must not contain '..'"})),
        ));
    }

    let dest_path = Path::new(&dest);

    // Create destination directory
    tokio::fs::create_dir_all(dest_path)
        .await
        .map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({"error": format!("Failed to create destination: {}", e)})),
            )
        })?;

    tracing::info!(
        "Sync started: client={} remote={} -> {}",
        client_id,
        body.remote_path,
        dest
    );

    let start = std::time::Instant::now();
    let mut stats = SyncStats::default();

    match copy_recursive(
        &state,
        client_id,
        &body.remote_path,
        dest_path,
        &body.skip,
        &mut stats,
    )
    .await
    {
        Ok(()) => {
            let elapsed = start.elapsed();
            let mb = stats.bytes as f64 / 1_048_576.0;
            tracing::info!(
                "Sync complete: {} files, {} dirs, {:.1} MB in {:.1}s ({} errors, {} skipped)",
                stats.files,
                stats.dirs,
                mb,
                elapsed.as_secs_f64(),
                stats.errors,
                stats.skipped,
            );

            Ok(Json(json!({
                "ok": true,
                "files": stats.files,
                "dirs": stats.dirs,
                "bytes": stats.bytes,
                "errors": stats.errors,
                "skipped": stats.skipped,
                "elapsed_ms": elapsed.as_millis() as u64,
                "dest": dest,
            })))
        }
        Err(e) => {
            tracing::error!("Sync failed: {}", e);
            Err((
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({
                    "error": format!("Sync failed: {}", e),
                    "files_before_error": stats.files,
                    "bytes_before_error": stats.bytes,
                })),
            ))
        }
    }
}
