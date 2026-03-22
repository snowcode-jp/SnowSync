// SNOWCODE - ソフトウェア製品
// (C) SNOWCODE
// 開発者: 雪符しき
// https://snowcode.jp
// 問い合わせ: info@snowcode.jp

use axum::extract::ws::{Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use std::sync::Arc;
use tokio::sync::mpsc;

use crate::state::{AppState, ClientInfo, ConnectedClient};

/// Interval between server-sent Ping frames (seconds).
const PING_INTERVAL_SECS: u64 = 20;
/// If no Pong (or any message) is received within this many seconds, consider the client dead.
const PONG_TIMEOUT_SECS: u64 = 40;

pub async fn handle_ws(socket: WebSocket, state: Arc<AppState>) {
    let (mut ws_tx, mut ws_rx) = socket.split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Message>();

    // Wait for the initial registration message from the Windows client
    // Expected: {"type":"register","name":"PC Name","folderName":"My Folder"}
    let registration = match ws_rx.next().await {
        Some(Ok(Message::Text(text))) => {
            match serde_json::from_str::<serde_json::Value>(&text) {
                Ok(v) => v,
                Err(e) => {
                    tracing::warn!("Invalid registration JSON: {}", e);
                    let err = serde_json::json!({
                        "type": "error",
                        "code": "invalid_json",
                        "message": "登録メッセージの形式が不正です。",
                    });
                    let _ = ws_tx.send(Message::Text(err.to_string().into())).await;
                    return;
                }
            }
        }
        other => {
            tracing::warn!("No registration message received (got: {:?})", other.as_ref().map(|r| r.as_ref().map(|m| match m {
                Message::Text(_) => "Text",
                Message::Binary(_) => "Binary",
                Message::Ping(_) => "Ping",
                Message::Pong(_) => "Pong",
                Message::Close(_) => "Close",
            }).unwrap_or("Err")));
            return;
        }
    };

    // Validate token from registration message
    let token = registration["token"]
        .as_str()
        .unwrap_or("");
    if token != state.api_token {
        tracing::warn!("WebSocket registration rejected: invalid token");
        let err = serde_json::json!({
            "type": "error",
            "code": "invalid_token",
            "message": "認証トークンが無効です。HTMLファイルを再ダウンロードしてください。",
        });
        let _ = ws_tx.send(Message::Text(err.to_string().into())).await;
        return;
    }

    let client_id = uuid::Uuid::new_v4().to_string();
    let name = registration["name"]
        .as_str()
        .unwrap_or("Unknown PC")
        .to_string();
    let folder_name = registration["folderName"]
        .as_str()
        .unwrap_or("Unknown")
        .to_string();

    let info = ClientInfo {
        id: client_id.clone(),
        name: name.clone(),
        folder_name: folder_name.clone(),
        connected_at: chrono_now(),
    };

    // Send client_id back to Windows
    let ack = serde_json::json!({
        "type": "registered",
        "clientId": &client_id,
    });
    if tx.send(Message::Text(ack.to_string().into())).is_err() {
        return;
    }

    // Register client
    {
        let mut clients = state.clients.write().await;
        clients.insert(
            client_id.clone(),
            ConnectedClient {
                info,
                tx: tx.clone(),
            },
        );
    }
    tracing::info!("Client connected: {} ({}) - folder: {}", name, client_id, folder_name);

    // Spawn task to forward messages from channel to WebSocket AND send periodic Pings
    let send_task = tokio::spawn(async move {
        let mut ping_interval =
            tokio::time::interval(tokio::time::Duration::from_secs(PING_INTERVAL_SECS));
        ping_interval.tick().await; // consume the immediate first tick

        loop {
            tokio::select! {
                msg = rx.recv() => {
                    match msg {
                        Some(m) => {
                            if ws_tx.send(m).await.is_err() {
                                break;
                            }
                        }
                        None => break,
                    }
                }
                _ = ping_interval.tick() => {
                    if ws_tx.send(Message::Ping(bytes::Bytes::from_static(b"keepalive"))).await.is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Read messages from WebSocket (responses from Windows client)
    // Use a timeout so we detect silent disconnects (no Pong within PONG_TIMEOUT_SECS).
    let pong_timeout = tokio::time::Duration::from_secs(PONG_TIMEOUT_SECS);
    loop {
        match tokio::time::timeout(pong_timeout, ws_rx.next()).await {
            Ok(Some(msg)) => match msg {
                Ok(Message::Text(text)) => {
                    if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                        // Route response to pending request
                        if let Some(id) = value.get("id").and_then(|v| v.as_str()) {
                            let mut pending = state.pending.write().await;
                            if let Some(responder) = pending.remove(id) {
                                let _ = responder.send(value);
                            }
                        }
                    }
                }
                Ok(Message::Pong(_)) => {
                    // Client is alive — reset timeout by continuing the loop
                    tracing::debug!("Pong received from {}", client_id);
                }
                Ok(Message::Close(_)) => break,
                Err(e) => {
                    tracing::warn!("WS error from {}: {}", client_id, e);
                    break;
                }
                _ => {}
            },
            Ok(None) => {
                // Stream ended (client disconnected)
                break;
            }
            Err(_) => {
                // Timeout — no message received within PONG_TIMEOUT_SECS
                tracing::warn!(
                    "Client {} timed out (no response for {}s), disconnecting",
                    client_id,
                    PONG_TIMEOUT_SECS
                );
                break;
            }
        }
    }

    // Cleanup
    send_task.abort();
    {
        let mut clients = state.clients.write().await;
        clients.remove(&client_id);
    }
    tracing::info!("Client disconnected: {} ({})", name, client_id);
}

fn chrono_now() -> String {
    // Simple ISO 8601 timestamp without chrono dependency
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    format!("{}", now)
}
