//! 永続 PTY シェルセッション管理（`/api/v1/sessions`, `/api/v1/sessions/ws`）。
//! `portable-pty`（Unix: POSIX PTY / Windows: ConPTY）でシェルを常駐保持し、
//! クライアントやブラウザが切断・再接続しても作業ディレクトリや環境変数を引き継いで使い回せる。

pub mod client;

use crate::auth::{require_bearer, require_bearer_or_ws_ticket};
use crate::config::AppState;
use crate::exec::json_error;
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use veil::api::extract::FromRequest;
use veil::api::ws::{Message, WebSocket, WebSocketUpgrade, WsSender};
use veil::api::{Request, Response};

const MAX_SESSIONS: usize = 8;
const HISTORY_CAP_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct SessionSummary {
    pub id: String,
    pub shell: String,
    pub alive: bool,
    pub history_bytes: usize,
}

struct PtySession {
    id: String,
    shell: String,
    alive: AtomicBool,
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    child: Mutex<Box<dyn Child + Send + Sync>>,
    history: Mutex<VecDeque<u8>>,
    subscribers: Mutex<Vec<(u64, WsSender)>>,
}

impl PtySession {
    fn summary(&self) -> SessionSummary {
        let history_bytes = self.history.lock().map(|h| h.len()).unwrap_or(0);
        SessionSummary {
            id: self.id.clone(),
            shell: self.shell.clone(),
            alive: self.alive.load(Ordering::Acquire),
            history_bytes,
        }
    }

    fn write_input(&self, data: &[u8]) -> Result<(), String> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| "session writer lock poisoned".to_string())?;
        writer
            .write_all(data)
            .map_err(|err| format!("failed to write to pty: {err}"))?;
        writer
            .flush()
            .map_err(|err| format!("failed to flush pty: {err}"))?;
        Ok(())
    }

    fn resize(&self, cols: u16, rows: u16) -> Result<(), String> {
        let master = self
            .master
            .lock()
            .map_err(|_| "session master lock poisoned".to_string())?;
        master
            .resize(PtySize {
                rows: rows.clamp(5, 300),
                cols: cols.clamp(20, 400),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| format!("failed to resize pty: {err}"))
    }

    fn history_snapshot(&self) -> String {
        let Ok(hist) = self.history.lock() else {
            return String::new();
        };
        let bytes: Vec<u8> = hist.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn subscribe(&self, sub_id: u64, tx: WsSender) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.push((sub_id, tx));
        }
    }

    fn unsubscribe(&self, sub_id: u64) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|(id, _)| *id != sub_id);
        }
    }

    fn broadcast_text(&self, payload: &str) {
        if let Ok(mut subs) = self.subscribers.lock() {
            subs.retain(|(_, tx)| tx.send(Message::text(payload.to_string())).is_ok());
        }
    }

    fn kill(&self) {
        self.alive.store(false, Ordering::Release);
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
        self.broadcast_text(&json!({ "type": "exit" }).to_string());
    }
}

pub struct SessionManager {
    sessions: Mutex<HashMap<String, Arc<PtySession>>>,
    next_id: AtomicU64,
    next_sub_id: AtomicU64,
}

impl SessionManager {
    fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicU64::new(1),
            next_sub_id: AtomicU64::new(1),
        }
    }

    pub fn list(&self) -> Vec<SessionSummary> {
        let Ok(map) = self.sessions.lock() else {
            return Vec::new();
        };
        let mut items: Vec<_> = map.values().map(|s| s.summary()).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    pub fn create(
        &self,
        name: Option<String>,
        shell_override: Option<String>,
        cwd: Option<String>,
        cols: u16,
        rows: u16,
    ) -> Result<SessionSummary, (u16, String)> {
        let mut map = self
            .sessions
            .lock()
            .map_err(|_| (500, "session store poisoned".to_string()))?;
        if map.len() >= MAX_SESSIONS {
            return Err((429, format!("maximum sessions ({MAX_SESSIONS}) reached")));
        }
        let id = match name.map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
            Some(n) => {
                if !n
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return Err((
                        400,
                        "session name must contain only [a-zA-Z0-9_-]".into(),
                    ));
                }
                if map.contains_key(&n) {
                    return Err((409, format!("session `{n}` already exists")));
                }
                n
            }
            None => loop {
                let candidate = format!("s{}", self.next_id.fetch_add(1, Ordering::Relaxed));
                if !map.contains_key(&candidate) {
                    break candidate;
                }
            },
        };

        let shell = shell_override
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(default_shell);

        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows: rows.clamp(5, 300),
                cols: cols.clamp(20, 400),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|err| (500, format!("failed to open pty: {err}")))?;

        let mut cmd = CommandBuilder::new(&shell);
        if let Some(dir) = cwd.filter(|s| !s.trim().is_empty()) {
            cmd.cwd(dir);
        }
        let child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|err| (500, format!("failed to spawn shell `{shell}`: {err}")))?;
        drop(pair.slave);

        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|err| (500, format!("failed to clone pty reader: {err}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|err| (500, format!("failed to take pty writer: {err}")))?;

        let session = Arc::new(PtySession {
            id: id.clone(),
            shell,
            alive: AtomicBool::new(true),
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            child: Mutex::new(child),
            history: Mutex::new(VecDeque::with_capacity(4096)),
            subscribers: Mutex::new(Vec::new()),
        });

        let bg = Arc::clone(&session);
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let chunk = &buf[..n];
                        if let Ok(mut hist) = bg.history.lock() {
                            for &b in chunk {
                                if hist.len() >= HISTORY_CAP_BYTES {
                                    hist.pop_front();
                                }
                                hist.push_back(b);
                            }
                        }
                        let text = String::from_utf8_lossy(chunk).into_owned();
                        let payload = json!({ "type": "output", "data": text }).to_string();
                        bg.broadcast_text(&payload);
                    }
                }
            }
            bg.alive.store(false, Ordering::Release);
            bg.broadcast_text(&json!({ "type": "exit" }).to_string());
        });

        let summary = session.summary();
        map.insert(id, session);
        Ok(summary)
    }

    fn get(&self, id: &str) -> Option<Arc<PtySession>> {
        self.sessions.lock().ok()?.get(id).cloned()
    }

    pub fn delete(&self, id: &str) -> Result<(), (u16, String)> {
        let session = {
            let mut map = self
                .sessions
                .lock()
                .map_err(|_| (500, "session store poisoned".to_string()))?;
            map.remove(id)
        };
        let Some(session) = session else {
            return Err((404, format!("session `{id}` not found")));
        };
        session.kill();
        Ok(())
    }

    fn next_subscriber_id(&self) -> u64 {
        self.next_sub_id.fetch_add(1, Ordering::Relaxed)
    }
}

fn manager() -> &'static SessionManager {
    static MANAGER: OnceLock<SessionManager> = OnceLock::new();
    MANAGER.get_or_init(SessionManager::new)
}

fn default_shell() -> String {
    #[cfg(unix)]
    {
        std::env::var("SHELL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "/bin/sh".into())
    }
    #[cfg(windows)]
    {
        "powershell.exe".into()
    }
}

#[derive(Debug, Deserialize)]
struct CreateSessionRequest {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    shell: Option<String>,
    #[serde(default)]
    cwd: Option<String>,
    #[serde(default = "default_cols")]
    cols: u16,
    #[serde(default = "default_rows")]
    rows: u16,
}

fn default_cols() -> u16 {
    100
}

fn default_rows() -> u16 {
    30
}

#[veil::route(path = "/api/v1/sessions", method = "GET")]
async fn list_sessions_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    if !state.allow_shell {
        return json_error(403, "persistent shell sessions require --allow-shell");
    }
    Response::json(&json!({ "sessions": manager().list() }))
}

#[veil::route(path = "/api/v1/sessions", method = "POST")]
async fn create_session_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    if !state.allow_shell {
        return json_error(403, "persistent shell sessions require --allow-shell");
    }
    let body: CreateSessionRequest = if req.body().is_empty() {
        CreateSessionRequest {
            name: None,
            shell: None,
            cwd: None,
            cols: default_cols(),
            rows: default_rows(),
        }
    } else {
        match req.json::<CreateSessionRequest>() {
            Ok(b) => b,
            Err(err) => return json_error(400, &format!("invalid json: {err}")),
        }
    };
    match veil::tokio::task::spawn_blocking(move || {
        manager().create(body.name, body.shell, body.cwd, body.cols, body.rows)
    })
    .await
    {
        Ok(Ok(summary)) => Response::json(&summary),
        Ok(Err((status, msg))) => json_error(status, &msg),
        Err(_) => json_error(500, "create session task failed"),
    }
}

#[veil::route(path = "/api/v1/sessions", method = "DELETE")]
async fn delete_session_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer(&req, &state.auth_token) {
        return resp;
    }
    if !state.allow_shell {
        return json_error(403, "persistent shell sessions require --allow-shell");
    }
    let Some(id) = req.query_param("id").map(|s| s.into_owned()) else {
        return json_error(400, "id is required");
    };
    match veil::tokio::task::spawn_blocking(move || manager().delete(&id)).await {
        Ok(Ok(())) => Response::json(&json!({ "deleted": true })),
        Ok(Err((status, msg))) => json_error(status, &msg),
        Err(_) => json_error(500, "delete session task failed"),
    }
}

#[veil::route(path = "/api/v1/sessions/ws", method = "GET")]
async fn session_ws_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(resp) = require_bearer_or_ws_ticket(&req, &state.auth_token) {
        return resp;
    }
    if !state.allow_shell {
        return json_error(403, "persistent shell sessions require --allow-shell");
    }
    let Some(id) = req.query_param("id").map(|s| s.into_owned()) else {
        return json_error(400, "id is required");
    };
    let Some(session) = manager().get(&id) else {
        return json_error(404, &format!("session `{id}` not found"));
    };
    let upgrade = match WebSocketUpgrade::from_request(&req) {
        Ok(up) => up,
        Err(resp) => return resp,
    };
    let sub_id = manager().next_subscriber_id();

    upgrade.on_upgrade(move |ws: WebSocket| async move {
        let (tx, mut rx) = ws.split();
        // 再接続時に直近の出力履歴を再生する。
        let snap = session.history_snapshot();
        if !snap.is_empty() {
            let _ = tx.send(Message::text(
                json!({ "type": "output", "data": snap }).to_string(),
            ));
        }
        session.subscribe(sub_id, tx.clone());
        if !session.alive.load(Ordering::Acquire) {
            let _ = tx.send(Message::text(json!({ "type": "exit" }).to_string()));
        }

        while let Some(msg) = rx.recv().await {
            match msg {
                Ok(Message::Text(text)) => {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(text.as_str()) {
                        match val.get("type").and_then(|v| v.as_str()) {
                            Some("input") => {
                                if let Some(data) = val.get("data").and_then(|v| v.as_str()) {
                                    if let Err(err) = session.write_input(data.as_bytes()) {
                                        let _ = tx.send(Message::text(
                                            json!({ "type": "error", "message": err }).to_string(),
                                        ));
                                    }
                                }
                            }
                            Some("resize") => {
                                let cols = val
                                    .get("cols")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(100) as u16;
                                let rows = val
                                    .get("rows")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(30) as u16;
                                let _ = session.resize(cols, rows);
                            }
                            _ => {}
                        }
                    }
                }
                Ok(Message::Close(_)) | Err(_) => break,
                _ => {}
            }
        }
        // WebSocket 切断時は購読解除のみ行い、PTY セッション本体は生かし続ける。
        session.unsubscribe(sub_id);
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn persistent_pty_session_keeps_shell_state_across_commands() {
        let mgr = SessionManager::new();
        #[cfg(unix)]
        let shell = Some("/bin/sh".to_string());
        #[cfg(windows)]
        let shell = Some("cmd.exe".to_string());

        let created = mgr
            .create(Some("test1".into()), shell, None, 80, 24)
            .unwrap();
        assert_eq!(created.id, "test1");
        assert!(created.alive);

        let session = mgr.get("test1").unwrap();
        #[cfg(unix)]
        {
            session
                .write_input(b"BSG_PTY_VAR=PERSIST_OK\n")
                .unwrap();
            session
                .write_input(b"echo CHECK=$BSG_PTY_VAR\n")
                .unwrap();
        }
        #[cfg(windows)]
        {
            session
                .write_input(b"set BSG_PTY_VAR=PERSIST_OK\r\n")
                .unwrap();
            session
                .write_input(b"echo CHECK=%BSG_PTY_VAR%\r\n")
                .unwrap();
        }

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut saw = false;
        while Instant::now() < deadline {
            if session.history_snapshot().contains("CHECK=PERSIST_OK") {
                saw = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            saw,
            "expected CHECK=PERSIST_OK in PTY history, got: {}",
            session.history_snapshot()
        );

        mgr.delete("test1").unwrap();
        assert!(mgr.list().is_empty());
    }
}
