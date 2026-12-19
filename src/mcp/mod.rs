//! MCP（Model Context Protocol）サーバ。
//! Streamable HTTP エンドポイント `POST /mcp` と `mcp-stdio` ブリッジを提供する。

pub mod http_client;
pub mod stdio;

use crate::auth::require_bearer;
use crate::config::AppState;
use crate::exec::{json_error, run_sync, ExecLimits, ExecRequest};
use crate::mcp::http_client::{send_proxy_http_request_blocking, ProxyHttpRequest};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Duration;
use veil::api::{Request, Response};

const MCP_PROTOCOL_VERSION: &str = "2025-03-26";

#[veil::route(path = "/mcp", method = "POST")]
async fn mcp_endpoint(req: Request) -> Response {
    let Some(state) = req.state::<AppState>() else {
        return json_error(500, "server state is not initialized");
    };
    if !state.enable_mcp {
        return json_error(404, "mcp is disabled");
    }
    if let Err(response) = require_bearer(&req, &state.auth_token) {
        return response;
    }
    let payload: Value = match req.json::<Value>() {
        Ok(value) => value,
        Err(err) => {
            return Response::json(&jsonrpc_error(
                Value::Null,
                -32700,
                &format!("Parse error: {err}"),
            ))
            .status(400);
        }
    };
    handle_jsonrpc(payload, &state).await
}

async fn handle_jsonrpc(payload: Value, state: &AppState) -> Response {
    let Some(obj) = payload.as_object() else {
        return Response::json(&jsonrpc_error(
            Value::Null,
            -32600,
            "Invalid Request: expected JSON object",
        ))
        .status(400);
    };
    let id = obj.get("id").cloned();
    let Some(method) = obj.get("method").and_then(Value::as_str) else {
        return Response::json(&jsonrpc_error(
            id.unwrap_or(Value::Null),
            -32600,
            "Invalid Request: method is required",
        ))
        .status(400);
    };
    let params = obj.get("params").cloned().unwrap_or_else(|| json!({}));

    // 通知（id なし、または notifications/*）は 202 Accepted（空ボディ）を返す。
    if id.is_none() || method.starts_with("notifications/") {
        return Response::new(202);
    }
    let id = id.unwrap_or(Value::Null);

    match method {
        "initialize" => {
            let protocol = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .filter(|v| !v.is_empty())
                .unwrap_or(MCP_PROTOCOL_VERSION);
            Response::json(&jsonrpc_result(
                id,
                json!({
                    "protocolVersion": protocol,
                    "capabilities": {
                        "tools": {}
                    },
                    "serverInfo": {
                        "name": "bridge-shellgate",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => Response::json(&jsonrpc_result(id, json!({}))),
        "tools/list" => Response::json(&jsonrpc_result(id, json!({ "tools": tool_definitions() }))),
        "tools/call" => {
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return Response::json(&jsonrpc_error(
                    id,
                    -32602,
                    "Invalid params: tools/call requires name",
                ));
            };
            let arguments = params
                .get("arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let result = call_tool(name, arguments, state).await;
            Response::json(&jsonrpc_result(id, result))
        }
        _ => Response::json(&jsonrpc_error(
            id,
            -32601,
            &format!("Method not found: {method}"),
        )),
    }
}

fn jsonrpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn jsonrpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message,
        }
    })
}

fn tool_ok(value: &Value) -> Value {
    let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
    json!({
        "content": [{ "type": "text", "text": text }],
        "isError": false
    })
}

fn tool_err(message: &str) -> Value {
    json!({
        "content": [{ "type": "text", "text": message }],
        "isError": true
    })
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "exec_command",
            "description": "Execute a command on the host where bridge-shellgate is running and return stdout, stderr, and exit_code.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "program": { "type": "string", "description": "Executable name/path, or shell command string when shell=true." },
                    "args": { "type": "array", "items": { "type": "string" }, "description": "Command arguments." },
                    "shell": { "type": "boolean", "description": "Run via OS shell (sh -c on Unix, cmd.exe /C on Windows). Requires --allow-shell on server." },
                    "cwd": { "type": "string", "description": "Working directory." },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Additional environment variables." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "Timeout in seconds (clamped to server limit)." }
                },
                "required": ["program"]
            }
        },
        {
            "name": "dns_resolve",
            "description": "Resolve a hostname from the network perspective of the bridge-shellgate host.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "host": { "type": "string", "description": "Hostname to resolve." },
                    "port": { "type": "integer", "minimum": 1, "maximum": 65535, "description": "Port number (default: 80)." }
                },
                "required": ["host"]
            }
        },
        {
            "name": "server_info",
            "description": "Return OS, architecture, enabled proxies, and command execution limits of the bridge-shellgate host.",
            "inputSchema": {
                "type": "object",
                "properties": {}
            }
        },
        {
            "name": "proxy_http_request",
            "description": "Send an HTTP/HTTPS request from the bridge-shellgate host to an internal web service (subject to server DNS and egress ACL).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": { "type": "string", "description": "Absolute http:// or https:// URL reachable from the server." },
                    "method": { "type": "string", "description": "HTTP method (default: GET)." },
                    "headers": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional HTTP headers." },
                    "body": { "type": "string", "description": "Optional request body." },
                    "timeout_secs": { "type": "integer", "minimum": 1, "description": "Request timeout in seconds (clamped to server limit)." },
                    "insecure_tls": { "type": "boolean", "description": "Skip TLS certificate verification for self-signed internal HTTPS services (default: false)." }
                },
                "required": ["url"]
            }
        }
    ])
}

#[derive(Debug, Deserialize)]
struct DnsResolveArgs {
    host: String,
    #[serde(default = "default_dns_port")]
    port: u16,
}

fn default_dns_port() -> u16 {
    80
}

#[derive(Debug, Deserialize)]
struct ProxyHttpArgs {
    url: String,
    #[serde(default = "default_http_method")]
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

fn default_http_method() -> String {
    "GET".to_string()
}

async fn call_tool(name: &str, arguments: Value, state: &AppState) -> Value {
    match name {
        "exec_command" => {
            let req: ExecRequest = match serde_json::from_value(arguments) {
                Ok(req) => req,
                Err(err) => return tool_err(&format!("invalid exec_command arguments: {err}")),
            };
            if req.program.is_empty() {
                return tool_err("program is required");
            }
            if req.shell && !state.allow_shell {
                return tool_err("shell execution is disabled on this server");
            }
            let cap = state.exec_timeout_secs;
            let timeout = Duration::from_secs(req.timeout_secs.unwrap_or(cap).min(cap));
            let limits = ExecLimits {
                timeout,
                max_output_bytes: state.max_output_bytes,
                allow_shell: state.allow_shell,
            };
            match veil::tokio::task::spawn_blocking(move || run_sync(req, limits)).await {
                Ok(Ok(resp)) => tool_ok(&json!(resp)),
                Ok(Err(err)) => tool_err(&err),
                Err(_) => tool_err("command task failed"),
            }
        }
        "dns_resolve" => {
            let args: DnsResolveArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(err) => return tool_err(&format!("invalid dns_resolve arguments: {err}")),
            };
            if args.host.is_empty() {
                return tool_err("host is required");
            }
            match veil::tokio::net::lookup_host((args.host.clone(), args.port)).await {
                Ok(addrs) => {
                    let addresses: Vec<String> = addrs.map(|a| a.to_string()).collect();
                    tool_ok(&json!({
                        "host": args.host,
                        "port": args.port,
                        "addresses": addresses,
                    }))
                }
                Err(err) => tool_err(&format!("dns lookup failed: {err}")),
            }
        }
        "server_info" => tool_ok(&json!({
            "name": "bridge-shellgate",
            "version": env!("CARGO_PKG_VERSION"),
            "os": std::env::consts::OS,
            "arch": std::env::consts::ARCH,
            "allow_shell": state.allow_shell,
            "exec_timeout_secs": state.exec_timeout_secs,
            "max_output_bytes": state.max_output_bytes,
            "proxies": {
                "socks5": state.enable_socks5,
                "http_proxy": state.enable_http_proxy,
                "unified_proxy": state.unified_proxy_listen.is_some(),
            }
        })),
        "proxy_http_request" => {
            let args: ProxyHttpArgs = match serde_json::from_value(arguments) {
                Ok(args) => args,
                Err(err) => {
                    return tool_err(&format!("invalid proxy_http_request arguments: {err}"))
                }
            };
            let cap = state.exec_timeout_secs.max(1);
            let total_timeout = Duration::from_secs(args.timeout_secs.unwrap_or(cap).min(cap));
            let req = ProxyHttpRequest {
                url: args.url,
                method: args.method,
                headers: args.headers,
                body: args.body,
                acl: state.acl.clone(),
                connect_timeout: state.proxy_connect_timeout,
                total_timeout,
                max_body_bytes: state.max_output_bytes,
                insecure_tls: args.insecure_tls,
            };
            match veil::tokio::task::spawn_blocking(move || send_proxy_http_request_blocking(req))
                .await
            {
                Ok(Ok(resp)) => tool_ok(&json!(resp)),
                Ok(Err(err)) => tool_err(&err),
                Err(_) => tool_err("http request task failed"),
            }
        }
        _ => tool_err(&format!("unknown tool: {name}")),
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
    fn mcp_endpoint_handles_protocol_and_all_tools() {
        // TestClient はプロセス単位の App::state OnceLock を共有するため、
        // 単一テスト関数内で全 MCP フローをまとめて検証する。
        let argv = vec!["bridge-shellgate", "--auth-token", "secret"];
        let state = AppState::from_cli(CliArgs::try_parse_from(argv).unwrap()).unwrap();
        let api: TestClient = veil::api::App::new()
            .state(state)
            .route_from_macros()
            .into_test_client()
            .expect("test client");

        // 1. 未認証は 401
        let unauth = api.call(Request::new(
            "POST",
            "/mcp",
            vec![],
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
        ));
        assert_eq!(unauth.status, 401);

        // 2. initialize
        let init = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
        ));
        assert_eq!(init.status, 200, "{}", init.text());
        let init_json: Value = serde_json::from_slice(&init.body).unwrap();
        assert_eq!(init_json["result"]["serverInfo"]["name"], "bridge-shellgate");

        // 3. notifications/initialized -> 202
        let notif = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        ));
        assert_eq!(notif.status, 202);

        // 4. tools/list
        let list = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        ));
        assert_eq!(list.status, 200);
        let list_json: Value = serde_json::from_slice(&list.body).unwrap();
        let tools = list_json["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 4);

        // 5. server_info
        let info = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"server_info","arguments":{}}}"#,
        ));
        assert_eq!(info.status, 200);
        let info_json: Value = serde_json::from_slice(&info.body).unwrap();
        assert_eq!(info_json["result"]["isError"], false);
        let info_text = info_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(info_text.contains(std::env::consts::OS), "{info_text}");

        // 6. dns_resolve
        let dns = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"dns_resolve","arguments":{"host":"localhost","port":80}}}"#,
        ));
        assert_eq!(dns.status, 200);
        let dns_json: Value = serde_json::from_slice(&dns.body).unwrap();
        assert_eq!(dns_json["result"]["isError"], false);

        // 7. exec_command（shell: true は拒否、直接実行は成功）
        let shell_denied = api.call(Request::new(
            "POST",
            "/mcp",
            bearer("secret"),
            r#"{"jsonrpc":"2.0","id":5,"method":"tools/call","params":{"name":"exec_command","arguments":{"program":"echo hi","shell":true}}}"#,
        ));
        assert_eq!(shell_denied.status, 200);
        let shell_json: Value = serde_json::from_slice(&shell_denied.body).unwrap();
        assert_eq!(shell_json["result"]["isError"], true);

        #[cfg(unix)]
        let exec_payload = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"exec_command","arguments":{"program":"echo","args":["mcp-ok"]}}}"#;
        #[cfg(windows)]
        let exec_payload = r#"{"jsonrpc":"2.0","id":6,"method":"tools/call","params":{"name":"exec_command","arguments":{"program":"cmd.exe","args":["/C","echo","mcp-ok"]}}}"#;

        let exec_ok = api.call(Request::new("POST", "/mcp", bearer("secret"), exec_payload));
        assert_eq!(exec_ok.status, 200);
        let exec_json: Value = serde_json::from_slice(&exec_ok.body).unwrap();
        assert_eq!(exec_json["result"]["isError"], false);
        assert!(exec_json["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("mcp-ok"));

        // 8. proxy_http_request（ローカルモック HTTP サーバへの疎通）
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mock = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf);
            let body = "internal-ok";
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes());
        });
        let http_payload = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "tools/call",
            "params": {
                "name": "proxy_http_request",
                "arguments": {
                    "url": format!("http://{addr}/hello")
                }
            }
        })
        .to_string();
        let http_res = api.call(Request::new("POST", "/mcp", bearer("secret"), http_payload));
        mock.join().unwrap();
        assert_eq!(http_res.status, 200);
        let http_json: Value = serde_json::from_slice(&http_res.body).unwrap();
        assert_eq!(http_json["result"]["isError"], false);
        let http_text = http_json["result"]["content"][0]["text"].as_str().unwrap();
        assert!(http_text.contains("internal-ok"), "{http_text}");
    }
}
