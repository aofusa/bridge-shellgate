//! `bridge-shellgate mcp-stdio` サブコマンド。
//! 標準入力の JSON-RPC 2.0 行をリモート `/mcp` へ HTTP POST 中継し、応答を標準出力へ返す。

use crate::config::McpStdioArgs;
use crate::mcp::http_client::{sync_http_post, TlsOptions};
use std::io::{self, BufRead, Write};
use std::time::Duration;

pub fn run(args: McpStdioArgs) -> Result<(), String> {
    if args.url.trim().is_empty() {
        return Err("--url (または APP_MCP_URL) は必須です".into());
    }
    if args.token.is_empty() {
        return Err("--token (または APP_AUTH_TOKEN) は必須です".into());
    }
    let tls = TlsOptions {
        ca_cert_path: args.ca_cert,
        insecure: args.insecure,
    };
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_bridge(
        stdin.lock(),
        stdout.lock(),
        &args.url,
        &args.token,
        Duration::from_secs(args.timeout_secs.max(1)),
        &tls,
    )
}

pub(crate) fn run_bridge<R: BufRead, W: Write>(
    reader: R,
    mut writer: W,
    url: &str,
    token: &str,
    timeout: Duration,
    tls: &TlsOptions,
) -> Result<(), String> {
    for line in reader.lines() {
        let line = line.map_err(|err| format!("failed to read stdin: {err}"))?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let req_id = serde_json::from_str::<serde_json::Value>(trimmed)
            .ok()
            .and_then(|v| v.get("id").cloned());

        match sync_http_post(url, token, trimmed, timeout, tls) {
            Ok((202, _)) => {
                // 通知（notifications/* 等）に対する 202 Accepted は stdout へ出さない。
            }
            Ok((status, body)) if (200..300).contains(&status) => {
                let body = body.trim();
                if !body.is_empty() {
                    let single_line = body.replace(['\r', '\n'], " ");
                    writeln!(writer, "{single_line}")
                        .map_err(|err| format!("failed to write stdout: {err}"))?;
                    writer
                        .flush()
                        .map_err(|err| format!("failed to flush stdout: {err}"))?;
                }
            }
            Ok((status, body)) => {
                let msg = format!("remote MCP returned HTTP {status}: {}", body.trim());
                eprintln!("mcp-stdio error: {msg}");
                if let Some(id) = req_id {
                    let err_json = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": msg }
                    });
                    writeln!(writer, "{err_json}")
                        .map_err(|err| format!("failed to write stdout: {err}"))?;
                    let _ = writer.flush();
                }
            }
            Err(err) => {
                eprintln!("mcp-stdio error: {err}");
                if let Some(id) = req_id {
                    let err_json = serde_json::json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32000, "message": err }
                    });
                    writeln!(writer, "{err_json}")
                        .map_err(|err| format!("failed to write stdout: {err}"))?;
                    let _ = writer.flush();
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Read};
    use std::net::TcpListener;

    #[test]
    fn bridges_jsonrpc_lines_over_http_and_skips_202() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for i in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                assert!(req.contains("Authorization: Bearer tok123"), "{req}");
                if i == 0 {
                    let body = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    stream.write_all(resp.as_bytes()).unwrap();
                } else {
                    let resp = "HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    stream.write_all(resp.as_bytes()).unwrap();
                }
            }
        });

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n"
        );
        let mut out = Vec::new();
        run_bridge(
            Cursor::new(input),
            &mut out,
            &format!("http://{addr}/mcp"),
            "tok123",
            Duration::from_secs(5),
            &TlsOptions::default(),
        )
        .unwrap();
        server.join().unwrap();

        let text = String::from_utf8(out).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len(), 1);
        let parsed: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
        assert_eq!(parsed["id"], 1);
        assert_eq!(parsed["result"]["ok"], true);
    }
}
