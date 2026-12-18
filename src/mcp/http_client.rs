//! MCP の `proxy_http_request` および `mcp-stdio` ブリッジで共有する軽量 HTTP/1.1 クライアント。

use crate::config::EgressAcl;
use crate::proxy::http::parse_absolute_http;
use crate::proxy::outbound::TargetAddr;
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct HttpResponseData {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
    pub truncated: bool,
}

pub struct ProxyHttpRequest {
    pub url: String,
    pub method: String,
    pub headers: HashMap<String, String>,
    pub body: Option<String>,
    pub acl: EgressAcl,
    pub connect_timeout: Duration,
    pub total_timeout: Duration,
    pub max_body_bytes: usize,
}

/// サーバ側から内部 Web サービスへ HTTP/1.1 リクエストを送る（サーバ側 DNS 解決 + `EgressAcl` 適用）。
/// `veil::api` ハンドラからは `spawn_blocking` 内で呼び出す。
pub fn send_proxy_http_request_blocking(req: ProxyHttpRequest) -> Result<HttpResponseData, String> {
    let ProxyHttpRequest {
        url,
        method,
        headers,
        body,
        acl,
        connect_timeout,
        total_timeout,
        max_body_bytes,
    } = req;
    validate_method(&method)?;
    let Some((target, path)) = parse_absolute_http(&url) else {
        return Err("url must be an absolute http:// URL".into());
    };
    let req_bytes = build_http_request(&method, &path, &target, &headers, body.as_deref())?;
    let started = Instant::now();

    let addrs = resolve_target_blocking(&target)?;
    let allowed: Vec<SocketAddr> = addrs
        .into_iter()
        .filter(|addr| acl.check(addr.ip()))
        .collect();
    if allowed.is_empty() {
        return Err("upstream connection failed: forbidden by egress ACL".into());
    }

    let mut stream = connect_any_blocking(&allowed, connect_timeout.min(total_timeout))?;
    let _ = stream.set_nodelay(true);

    let rem = remaining(started, total_timeout)?;
    let _ = stream.set_write_timeout(Some(rem));
    stream
        .write_all(&req_bytes)
        .map_err(|err| format!("failed to write request: {err}"))?;
    let _ = stream.flush();

    let mut raw_head = Vec::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = find_header_end(&raw_head) {
            break pos;
        }
        if raw_head.len() >= MAX_RESPONSE_HEADER_BYTES {
            return Err("response headers too large".into());
        }
        let rem = remaining(started, total_timeout)?;
        let _ = stream.set_read_timeout(Some(rem));
        let n = stream
            .read(&mut tmp)
            .map_err(|err| format!("failed to read response: {err}"))?;
        if n == 0 {
            return Err("upstream closed before sending response headers".into());
        }
        raw_head.extend_from_slice(&tmp[..n]);
    };

    let leftover = raw_head.split_off(header_end);
    let (status, resp_headers) = parse_response_head(&raw_head)?;
    let is_chunked = resp_headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });

    let mut raw_body = leftover;
    let mut truncated = false;
    let read_cap = if is_chunked {
        max_body_bytes.saturating_add(64 * 1024)
    } else {
        max_body_bytes
    };
    if raw_body.len() > read_cap {
        raw_body.truncate(read_cap);
        truncated = true;
    }
    if !truncated {
        loop {
            let rem = remaining(started, total_timeout)?;
            let _ = stream.set_read_timeout(Some(rem));
            match stream.read(&mut tmp) {
                Ok(0) => break,
                Ok(n) => {
                    let room = read_cap.saturating_sub(raw_body.len());
                    if n > room {
                        raw_body.extend_from_slice(&tmp[..room]);
                        truncated = true;
                        break;
                    }
                    raw_body.extend_from_slice(&tmp[..n]);
                }
                Err(err) => return Err(format!("failed to read response body: {err}")),
            }
        }
    }

    let decoded = if is_chunked {
        decode_chunked(&raw_body, max_body_bytes, &mut truncated)
    } else {
        raw_body
    };
    Ok(HttpResponseData {
        status,
        headers: resp_headers,
        body: String::from_utf8_lossy(&decoded).into_owned(),
        truncated,
    })
}

/// `mcp-stdio` ブリッジ用の同期 HTTP/1.1 POST クライアント。
pub fn sync_http_post(
    url: &str,
    token: &str,
    body: &str,
    total_timeout: Duration,
) -> Result<(u16, String), String> {
    let Some((target, path)) = parse_absolute_http(url) else {
        return Err("url must be an absolute http:// URL".into());
    };
    let addrs = resolve_target_blocking(&target)?;
    let mut stream = connect_any_blocking(&addrs, total_timeout)?;
    let _ = stream.set_read_timeout(Some(total_timeout));
    let _ = stream.set_write_timeout(Some(total_timeout));
    let _ = stream.set_nodelay(true);

    let mut headers = HashMap::new();
    headers.insert("Authorization".into(), format!("Bearer {token}"));
    headers.insert("Content-Type".into(), "application/json".into());
    headers.insert("Accept".into(), "application/json".into());
    let req_bytes = build_http_request("POST", &path, &target, &headers, Some(body))?;
    stream
        .write_all(&req_bytes)
        .map_err(|err| format!("failed to send request: {err}"))?;
    stream
        .flush()
        .map_err(|err| format!("failed to flush request: {err}"))?;

    let mut raw = Vec::with_capacity(1024);
    let mut tmp = [0u8; 4096];
    loop {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&tmp[..n]),
            Err(err) => return Err(format!("failed to read response: {err}")),
        }
    }
    let Some(header_end) = find_header_end(&raw) else {
        return Err("invalid http response: missing header terminator".into());
    };
    let (status, resp_headers) = parse_response_head(&raw[..header_end])?;
    let raw_body = &raw[header_end..];
    let is_chunked = resp_headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    let mut truncated = false;
    let decoded = if is_chunked {
        decode_chunked(raw_body, usize::MAX, &mut truncated)
    } else {
        raw_body.to_vec()
    };
    Ok((status, String::from_utf8_lossy(&decoded).into_owned()))
}

fn resolve_target_blocking(target: &TargetAddr) -> Result<Vec<SocketAddr>, String> {
    match target {
        TargetAddr::Ip(addr) => Ok(vec![*addr]),
        TargetAddr::Domain(host, port) => {
            let addrs: Vec<_> = (host.as_str(), *port)
                .to_socket_addrs()
                .map_err(|err| format!("dns failed for {host}:{port}: {err}"))?
                .collect();
            if addrs.is_empty() {
                return Err(format!("dns resolved to no addresses for {host}:{port}"));
            }
            Ok(addrs)
        }
    }
}

fn connect_any_blocking(addrs: &[SocketAddr], timeout: Duration) -> Result<StdTcpStream, String> {
    let mut last_err = None;
    for addr in addrs {
        match StdTcpStream::connect_timeout(addr, timeout) {
            Ok(stream) => return Ok(stream),
            Err(err) => last_err = Some(err),
        }
    }
    Err(format!(
        "upstream connection failed: {}",
        last_err
            .map(|e| e.to_string())
            .unwrap_or_else(|| "no addresses".into())
    ))
}

fn validate_method(method: &str) -> Result<(), String> {
    if method.is_empty()
        || !method
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("invalid HTTP method".into());
    }
    Ok(())
}

fn remaining(started: Instant, total: Duration) -> Result<Duration, String> {
    total
        .checked_sub(started.elapsed())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "http request timed out".to_string())
}

fn build_http_request(
    method: &str,
    path: &str,
    target: &TargetAddr,
    headers: &HashMap<String, String>,
    body: Option<&str>,
) -> Result<Vec<u8>, String> {
    if path.contains('\r') || path.contains('\n') {
        return Err("invalid request path".into());
    }
    let mut out = format!("{method} {path} HTTP/1.1\r\n").into_bytes();
    let mut has_host = false;
    for (name, value) in headers {
        if name.contains('\r')
            || name.contains('\n')
            || name.contains(':')
            || value.contains('\r')
            || value.contains('\n')
        {
            return Err(format!("invalid header: {name}"));
        }
        if name.eq_ignore_ascii_case("connection") || name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        if name.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if !has_host {
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(target.authority().as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if let Some(body) = body {
        out.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    if let Some(body) = body {
        out.extend_from_slice(body.as_bytes());
    }
    Ok(out)
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

fn parse_response_head(head: &[u8]) -> Result<(u16, HashMap<String, String>), String> {
    let text = std::str::from_utf8(head).map_err(|_| "invalid utf-8 in response headers")?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    let code = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(format!("invalid status line: {status_line}"));
    }
    let status = code
        .parse::<u16>()
        .map_err(|_| format!("invalid status code: {code}"))?;
    let mut headers = HashMap::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }
    Ok((status, headers))
}

pub(crate) fn decode_chunked(raw: &[u8], max_bytes: usize, truncated: &mut bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        let Some(rel_end) = raw[pos..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size_line = &raw[pos..pos + rel_end];
        let size_str = std::str::from_utf8(size_line)
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim();
        let Ok(size) = usize::from_str_radix(size_str, 16) else {
            break;
        };
        pos += rel_end + 2;
        if size == 0 {
            break;
        }
        let available = raw.len().saturating_sub(pos);
        let chunk_len = size.min(available);
        let room = max_bytes.saturating_sub(out.len());
        if chunk_len > room {
            out.extend_from_slice(&raw[pos..pos + room]);
            *truncated = true;
            break;
        }
        out.extend_from_slice(&raw[pos..pos + chunk_len]);
        pos += chunk_len;
        if raw.get(pos..pos + 2) == Some(b"\r\n") {
            pos += 2;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_chunked_body_and_respects_cap() {
        let raw = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        let mut truncated = false;
        let decoded = decode_chunked(raw, 1024, &mut truncated);
        assert_eq!(decoded, b"hello world");
        assert!(!truncated);

        let mut truncated = false;
        let capped = decode_chunked(raw, 7, &mut truncated);
        assert_eq!(capped, b"hello w");
        assert!(truncated);
    }

    #[test]
    fn proxy_http_request_enforces_egress_acl() {
        let acl = EgressAcl::parse(&[], &["127.0.0.0/8".into()]).unwrap();
        let err = send_proxy_http_request_blocking(ProxyHttpRequest {
            url: "http://127.0.0.1:80/".into(),
            method: "GET".into(),
            headers: HashMap::new(),
            body: None,
            acl,
            connect_timeout: Duration::from_secs(2),
            total_timeout: Duration::from_secs(5),
            max_body_bytes: 1024,
        })
        .unwrap_err();
        assert!(err.contains("forbidden"), "{err}");
    }
}
