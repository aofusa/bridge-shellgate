//! Web ダッシュボード（`GET /`, `GET /ui`）および関連 API（`GET /api/v1/info`, `POST /api/v1/http/request`）。

use crate::auth::{issue_ws_ticket, require_bearer};
use crate::config::AppState;
use crate::exec::json_error;
use crate::mcp::http_client::{send_proxy_http_request_blocking, ProxyHttpRequest};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashMap;
use std::time::{Duration, Instant};
use veil::api::{Request, Response};

const DASHBOARD_HTML: &str = include_str!("dashboard.html");
const XTERM_JS: &str = include_str!("vendor/xterm/xterm.js");
const XTERM_CSS: &str = include_str!("vendor/xterm/xterm.css");
const XTERM_FIT_JS: &str = include_str!("vendor/xterm/addon-fit.js");

#[veil::route(path = "/", method = "GET")]
async fn dashboard_root(req: Request) -> Response {
    serve_dashboard(&req)
}

#[veil::route(path = "/ui", method = "GET")]
async fn dashboard_ui(req: Request) -> Response {
    serve_dashboard(&req)
}

#[veil::route(path = "/ui/xterm.js", method = "GET")]
async fn dashboard_xterm_js(req: Request) -> Response {
    serve_ui_asset(&req, XTERM_JS, "application/javascript; charset=utf-8")
}

#[veil::route(path = "/ui/xterm.css", method = "GET")]
async fn dashboard_xterm_css(req: Request) -> Response {
    serve_ui_asset(&req, XTERM_CSS, "text/css; charset=utf-8")
}

#[veil::route(path = "/ui/addon-fit.js", method = "GET")]
async fn dashboard_xterm_fit_js(req: Request) -> Response {
    serve_ui_asset(&req, XTERM_FIT_JS, "application/javascript; charset=utf-8")
}

fn serve_ui_asset(req: &Request, body: &'static str, content_type: &'static str) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if !state.enable_ui {
        return json_error(404, "ui is disabled");
    }
    Response::text(body)
        .with_header("content-type", content_type)
        .with_header("x-content-type-options", "nosniff")
        .with_header("cache-control", "public, max-age=86400")
}

fn serve_dashboard(req: &Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if !state.enable_ui {
        return json_error(404, "ui is disabled");
    }
    Response::html(DASHBOARD_HTML)
        .with_header("x-content-type-options", "nosniff")
        .with_header("x-frame-options", "DENY")
        .with_header("referrer-policy", "no-referrer")
}

#[veil::route(path = "/api/v1/auth/ws-ticket", method = "POST")]
async fn ws_ticket_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    Response::json(&json!({
        "ticket": issue_ws_ticket(),
        "expires_in_secs": 30,
    }))
}

#[veil::route(path = "/api/v1/info", method = "GET")]
async fn server_info_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    Response::json(&json!({
        "name": "bridge-shellgate",
        "version": env!("CARGO_PKG_VERSION"),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "allow_shell": state.allow_shell,
        "enable_mcp": state.enable_mcp,
        "enable_files": state.enable_files,
        "max_file_bytes": state.max_file_bytes,
        "enable_screen": state.enable_screen,
        "screen_min_interval_ms": state.screen_min_interval_ms,
        "exec_timeout_secs": state.exec_timeout_secs,
        "max_output_bytes": state.max_output_bytes,
        "proxies": {
            "socks5": state.enable_socks5,
            "socks5_port": state.enable_socks5.then_some(state.socks5_listen.port()),
            "http_proxy": state.enable_http_proxy,
            "http_proxy_port": state.enable_http_proxy.then_some(state.http_proxy_listen.port()),
            "unified_proxy": state.unified_proxy_listen.is_some(),
            "unified_proxy_port": state.unified_proxy_listen.map(|a| a.port()),
            "proxy_auth": state.proxy_user.is_some(),
        }
    }))
}

#[derive(Debug, Deserialize)]
struct HttpProxyApiRequest {
    url: String,
    #[serde(default = "default_method")]
    method: String,
    #[serde(default)]
    headers: HashMap<String, String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    timeout_secs: Option<u64>,
    #[serde(default)]
    insecure_tls: bool,
}

fn default_method() -> String {
    "GET".to_string()
}

#[veil::route(path = "/api/v1/http/request", method = "POST")]
async fn http_proxy_api(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    let body = match req.json::<HttpProxyApiRequest>() {
        Ok(body) => body,
        Err(err) => return json_error(400, &format!("invalid json: {err}")),
    };
    if body.url.trim().is_empty() {
        return json_error(400, "url is required");
    }
    let cap = state.exec_timeout_secs.max(1);
    let total_timeout = Duration::from_secs(body.timeout_secs.unwrap_or(cap).min(cap).max(1));
    let proxy_req = ProxyHttpRequest {
        url: body.url,
        method: body.method,
        headers: body.headers,
        body: body.body,
        acl: state.acl.clone(),
        connect_timeout: state.proxy_connect_timeout,
        total_timeout,
        max_body_bytes: state.max_output_bytes,
        insecure_tls: body.insecure_tls,
    };
    let started = Instant::now();
    match veil::tokio::task::spawn_blocking(move || send_proxy_http_request_blocking(proxy_req))
        .await
    {
        Ok(Ok(resp)) => Response::json(&json!({
            "status": resp.status,
            "headers": resp.headers,
            "body": resp.body,
            "truncated": resp.truncated,
            "duration_ms": started.elapsed().as_millis() as u64,
        })),
        Ok(Err(err)) => {
            let status = if err.contains("forbidden") {
                403
            } else if err.contains("url must be") || err.contains("invalid") {
                400
            } else {
                502
            };
            json_error(status, &err)
        }
        Err(_) => json_error(500, "http request task failed"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppState, CliArgs};
    use clap::Parser;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use veil::api::testing::TestClient;

    fn bearer(token: &str) -> Vec<(bytes::Bytes, bytes::Bytes)> {
        vec![(
            bytes::Bytes::from_static(b"authorization"),
            bytes::Bytes::from(format!("Bearer {token}")),
        )]
    }

    #[test]
    fn dashboard_and_ui_apis_work_with_auth() {
        let argv = vec!["bridge-shellgate", "--auth-token", "secret"];
        let state = AppState::from_cli(CliArgs::try_parse_from(argv).unwrap()).unwrap();
        let api: TestClient = veil::api::App::new()
            .state(state)
            .route_from_macros()
            .into_test_client()
            .expect("test client");

        // 1. ダッシュボード HTML および同梱 xterm 資産が返ること
        let page = api.call(Request::new("GET", "/", vec![], ""));
        assert_eq!(page.status, 200);
        assert!(page.text().contains("bridge-shellgate"));
        assert!(page.text().contains("pty-disabled-banner"));
        assert!(page.text().contains("exec-fallback-wrap"));
        assert!(page.text().contains("pty-select"));
        assert_eq!(api.call(Request::new("GET", "/ui/xterm.js", vec![], "")).status, 200);
        assert_eq!(api.call(Request::new("GET", "/ui/xterm.css", vec![], "")).status, 200);
        assert_eq!(api.call(Request::new("GET", "/ui/addon-fit.js", vec![], "")).status, 200);

        // 2. /api/v1/info は未認証 401、認証あり 200
        let unauth = api.call(Request::new("GET", "/api/v1/info", vec![], ""));
        assert_eq!(unauth.status, 401);

        let info = api.call(Request::new("GET", "/api/v1/info", bearer("secret"), ""));
        assert_eq!(info.status, 200, "{}", info.text());
        let info_json: serde_json::Value = serde_json::from_slice(&info.body).unwrap();
        assert_eq!(info_json["os"], std::env::consts::OS);

        // 3. /api/v1/http/request（ローカルモックへ疎通）
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mock = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf);
            let body = r#"{"hello":"dashboard"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes());
        });
        let payload = json!({
            "url": format!("http://{addr}/test"),
            "method": "GET"
        })
        .to_string();
        let res = api.call(Request::new(
            "POST",
            "/api/v1/http/request",
            bearer("secret"),
            payload,
        ));
        mock.join().unwrap();
        assert_eq!(res.status, 200, "{}", res.text());
        let res_json: serde_json::Value = serde_json::from_slice(&res.body).unwrap();
        assert_eq!(res_json["status"], 200);
        assert!(res_json["body"].as_str().unwrap().contains("dashboard"));
    }
}
