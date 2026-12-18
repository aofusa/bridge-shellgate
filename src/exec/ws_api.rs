//! `GET /api/v1/exec/ws`。受信ループは送信キューのフラッシュを兼ねる。

use super::{json_error, ExecRequest, WsServerEvent};
use crate::auth::require_bearer;
use crate::config::AppState;
use crate::exec::run_streaming;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use veil::api::extract::FromRequest;
use veil::api::ws::{Message, WebSocket, WebSocketUpgrade};
use veil::api::{Request, Response};

#[veil::route(path = "/api/v1/exec/ws", method = "GET")]
async fn exec_ws(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    // ハンドシェイク抽出より先に認証する。未認証の要求は 400 ではなく 401 にする。
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    let upgrade = match WebSocketUpgrade::from_request(&req) {
        Ok(upgrade) => upgrade,
        Err(response) => return response,
    };
    let allow_shell = state.allow_shell;
    let timeout_cap = state.exec_timeout_secs;
    let max_output_bytes = state.max_output_bytes;
    upgrade.on_upgrade(move |ws: WebSocket| async move {
        let (tx, mut rx) = ws.split();
        let first = rx.recv().await;
        let request = match first {
            Some(Ok(Message::Text(text))) => {
                match serde_json::from_str::<ExecRequest>(text.as_str()) {
                    Ok(request) => request,
                    Err(err) => {
                        let _ = tx.send(text_event(&WsServerEvent::Error {
                            message: format!("invalid json: {err}"),
                        }));
                        return;
                    }
                }
            }
            Some(Ok(Message::Close(_))) | None => return,
            Some(Ok(_)) => {
                let _ = tx.send(text_event(&WsServerEvent::Error {
                    message: "the first message must be a text ExecRequest".into(),
                }));
                return;
            }
            Some(Err(_)) => return,
        };
        if request.program.is_empty() {
            let _ = tx.send(text_event(&WsServerEvent::Error {
                message: "program is required".into(),
            }));
            return;
        }
        if request.shell && !allow_shell {
            let _ = tx.send(text_event(&WsServerEvent::Error {
                message: "shell execution is disabled".into(),
            }));
            return;
        }
        let limits = limits_for_request(
            timeout_cap,
            max_output_bytes,
            allow_shell,
            request.timeout_secs,
        );
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancelled);
        let worker_tx = tx.clone();
        std::thread::spawn(move || {
            run_streaming(request, limits, worker_cancel, move |event| {
                let _ = worker_tx.send(text_event(&event));
            });
        });
        while let Some(message) = rx.recv().await {
            match message {
                Ok(Message::Close(_)) => {
                    cancelled.store(true, Ordering::Release);
                    break;
                }
                Ok(Message::Text(text)) if is_cancel(text.as_str()) => {
                    cancelled.store(true, Ordering::Release);
                    break;
                }
                Err(_) => {
                    cancelled.store(true, Ordering::Release);
                    break;
                }
                _ => {}
            }
        }
        cancelled.store(true, Ordering::Release);
    })
}

fn text_event(event: &WsServerEvent) -> Message {
    let body = serde_json::to_string(event).unwrap_or_else(|_| {
        "{\"type\":\"error\",\"message\":\"failed to encode event\"}".to_string()
    });
    Message::text(body)
}

fn is_cancel(text: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| {
            value
                .get("type")
                .and_then(|kind| kind.as_str())
                .map(|kind| kind == "cancel")
        })
        .unwrap_or(false)
}

// `limits_for` は sync_api の私有関数なので、WS 側でも同じクランプを行う。
pub(crate) fn limits_for_request(
    cap: u64,
    max_output_bytes: usize,
    allow_shell: bool,
    requested: Option<u64>,
) -> crate::exec::ExecLimits {
    let seconds = requested.unwrap_or(cap).min(cap);
    crate::exec::ExecLimits {
        timeout: std::time::Duration::from_secs(seconds),
        max_output_bytes,
        allow_shell,
    }
}
