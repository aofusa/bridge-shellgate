//! `POST /api/v1/exec` と `GET /api/v1/dns/resolve`。

use super::{json_error, ExecLimits, ExecRequest};
use crate::auth::require_bearer;
use crate::config::AppState;
use crate::exec::run_sync;
use veil::api::{Request, Response};

#[veil::route(path = "/healthz", method = "GET")]
async fn healthz(_req: Request) -> Response {
    Response::json(&serde_json::json!({ "status": "ok" }))
}

#[veil::route(path = "/api/v1/exec", method = "POST")]
async fn exec_command(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    let body = match req.json::<ExecRequest>() {
        Ok(body) => body,
        Err(err) => return json_error(400, &format!("invalid json: {err}")),
    };
    if body.program.is_empty() {
        return json_error(400, "program is required");
    }
    if body.shell && !state.allow_shell {
        return json_error(403, "shell execution is disabled");
    }
    let limits = limits_for(&state, body.timeout_secs);
    match veil::tokio::task::spawn_blocking(move || run_sync(body, limits)).await {
        Ok(Ok(response)) => Response::json(&response),
        Ok(Err(message)) => {
            let status = if message.contains("shell") { 403 } else { 500 };
            json_error(status, &message)
        }
        Err(_) => json_error(500, "command task failed"),
    }
}

#[veil::route(path = "/api/v1/dns/resolve", method = "GET")]
async fn resolve_dns(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    let Some(host) = req.query_param("host") else {
        return json_error(400, "host is required");
    };
    let host = host.into_owned();
    if host.is_empty() {
        return json_error(400, "host is required");
    }
    let port = match req.query_param("port") {
        None => 80u16,
        Some(value) => match value.parse::<u16>() {
            Ok(port) => port,
            Err(_) => return json_error(400, "port is invalid"),
        },
    };
    match veil::tokio::net::lookup_host((host.clone(), port)).await {
        Ok(addresses) => {
            let addresses: Vec<String> = addresses.map(|addr| addr.to_string()).collect();
            Response::json(&serde_json::json!({
                "host": host,
                "port": port,
                "addresses": addresses,
            }))
        }
        Err(err) => json_error(502, &format!("dns lookup failed: {err}")),
    }
}

fn limits_for(state: &AppState, requested: Option<u64>) -> ExecLimits {
    let cap = state.exec_timeout_secs;
    let seconds = requested.unwrap_or(cap).min(cap);
    ExecLimits {
        timeout: std::time::Duration::from_secs(seconds),
        max_output_bytes: state.max_output_bytes,
        allow_shell: state.allow_shell,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AppState, CliArgs};
    use clap::Parser;
    use veil::api::testing::TestClient;

    fn client(allow_shell: bool) -> TestClient {
        let mut argv = vec!["bridge-shellgate", "--auth-token", "secret"];
        if allow_shell {
            argv.push("--allow-shell");
        }
        let state = AppState::from_cli(CliArgs::try_parse_from(argv).unwrap()).unwrap();
        veil::api::App::new()
            .state(state)
            .route_from_macros()
            .into_test_client()
            .expect("test client")
    }

    fn bearer(token: &str) -> Vec<(bytes::Bytes, bytes::Bytes)> {
        vec![(
            bytes::Bytes::from_static(b"authorization"),
            bytes::Bytes::from(format!("Bearer {token}")),
        )]
    }

    #[test]
    fn exec_requires_auth_and_returns_stdout() {
        let api = client(false);
        let health = api.call(Request::new("GET", "/healthz", vec![], ""));
        assert_eq!(health.status, 200, "{}", health.text());
        let health_body: serde_json::Value = serde_json::from_slice(&health.body).unwrap();
        assert_eq!(health_body["status"], "ok");

        let denied = api.call(Request::new(
            "POST",
            "/api/v1/exec",
            vec![],
            r#"{"program":"echo","args":["hi"]}"#,
        ));
        assert_eq!(denied.status, 401);
        assert!(denied.text().contains("unauthorized"));

        let ok = api.call(Request::new(
            "POST",
            "/api/v1/exec",
            bearer("secret"),
            r#"{"program":"echo","args":["hi"]}"#,
        ));
        assert_eq!(ok.status, 200, "{}", ok.text());
        let body: serde_json::Value = serde_json::from_slice(&ok.body).unwrap();
        assert_eq!(body["exit_code"], 0);
        assert!(body["stdout"].as_str().unwrap().contains("hi"));

        let shell = api.call(Request::new(
            "POST",
            "/api/v1/exec",
            bearer("secret"),
            r#"{"program":"echo hi","shell":true}"#,
        ));
        assert_eq!(shell.status, 403);

        let empty = api.call(Request::new(
            "POST",
            "/api/v1/exec",
            bearer("secret"),
            r#"{"program":""}"#,
        ));
        assert_eq!(empty.status, 400);

        // `App::state` はプロセス全体で一度だけ確定する。DNS も同じクライアントで確認する。
        let missing = api.call(Request::new(
            "GET",
            "/api/v1/dns/resolve",
            bearer("secret"),
            "",
        ));
        assert_eq!(missing.status, 400);

        let resolved = api.call(Request::new(
            "GET",
            "/api/v1/dns/resolve?host=localhost&port=80",
            bearer("secret"),
            "",
        ));
        assert_eq!(resolved.status, 200, "{}", resolved.text());
        let body: serde_json::Value = serde_json::from_slice(&resolved.body).unwrap();
        assert_eq!(body["host"], "localhost");
        assert_eq!(body["port"], 80);
        let addresses = body["addresses"].as_array().unwrap();
        assert!(!addresses.is_empty());
    }
}
