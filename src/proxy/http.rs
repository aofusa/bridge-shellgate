//! HTTP プロキシ。CONNECT トンネルと、絶対 URI の平文転送。

use crate::auth::proxy_basic_ok;
use crate::config::AppState;
use crate::proxy::outbound::{
    relay_bidirectional, resolve_and_connect, write_all_timeout, TargetAddr,
};
use std::io;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use veil::tokio::io::{AsyncReadExt, AsyncWriteExt};
use veil::tokio::net::TcpStream;
use veil::tokio::time::timeout;

const MAX_HEADER_BYTES: usize = 16 * 1024;
const PROXY_AUTH_REQUIRED: &[u8] = b"\
HTTP/1.1 407 Proxy Authentication Required\r\n\
Proxy-Authenticate: Basic realm=\"bridge-shellgate\"\r\n\
Content-Length: 0\r\n\
Connection: close\r\n\
\r\n";

pub async fn handle(client: TcpStream, state: Arc<AppState>) {
    if let Err(err) = session(client, &state).await {
        let _ = err;
    }
}

async fn session(mut client: TcpStream, state: &AppState) -> io::Result<()> {
    let idle = state.proxy_idle_timeout;
    let (head, leftover) = match read_headers(&mut client, idle).await {
        Ok(parts) => parts,
        Err(ReadError::TooLarge) => {
            let _ = write_simple(
                &mut client,
                b"HTTP/1.1 431 Request Header Fields Too Large\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await;
            return Ok(());
        }
        Err(ReadError::Io(err)) => return Err(err),
    };
    let head = match std::str::from_utf8(&head) {
        Ok(text) => text,
        Err(_) => {
            let _ = write_http_error(&mut client, 400, "Bad Request").await;
            return Ok(());
        }
    };
    let parsed = match parse_head(head) {
        Ok(parsed) => parsed,
        Err(status) => {
            let _ = write_http_error(&mut client, status, reason(status)).await;
            return Ok(());
        }
    };
    if let (Some(user), Some(pass)) = (&state.proxy_user, &state.proxy_pass) {
        let ok = parsed
            .header("proxy-authorization")
            .is_some_and(|value| proxy_basic_ok(value, user, pass));
        if !ok {
            let _ = client.write_all(PROXY_AUTH_REQUIRED).await;
            return Ok(());
        }
    }

    if parsed.method.eq_ignore_ascii_case("CONNECT") {
        connect_tunnel(client, state, &parsed, leftover).await
    } else {
        forward_http(client, state, &parsed, leftover).await
    }
}

async fn connect_tunnel(
    mut client: TcpStream,
    state: &AppState,
    parsed: &ParsedRequest,
    leftover: Vec<u8>,
) -> io::Result<()> {
    let target = match parse_host_port(&parsed.target, 443) {
        Some(target) => target,
        None => {
            let _ = write_http_error(&mut client, 400, "Bad Request").await;
            return Ok(());
        }
    };
    match resolve_and_connect(target, &state.acl, state.proxy_connect_timeout).await {
        Ok((mut upstream, _)) => {
            client
                .write_all(b"HTTP/1.1 200 Connection Established\r\n\r\n")
                .await?;
            if let Err(err) =
                write_all_timeout(&mut upstream, &leftover, state.proxy_idle_timeout).await
            {
                let _ = err;
                return Ok(());
            }
            let _ = relay_bidirectional(client, upstream, state.proxy_idle_timeout).await;
            Ok(())
        }
        Err(err) => {
            let (status, text) = err.http_status();
            let _ = write_http_error(&mut client, status, text).await;
            Ok(())
        }
    }
}

async fn forward_http(
    mut client: TcpStream,
    state: &AppState,
    parsed: &ParsedRequest,
    leftover: Vec<u8>,
) -> io::Result<()> {
    let Some((target, path)) = parse_absolute_http(&parsed.target) else {
        let _ = write_http_error(&mut client, 400, "Bad Request").await;
        return Ok(());
    };
    match resolve_and_connect(target.clone(), &state.acl, state.proxy_connect_timeout).await {
        Ok((mut upstream, _)) => {
            let origin = rewrite_origin(&parsed.method, &path, &parsed.headers, &target);
            if let Err(err) =
                write_all_timeout(&mut upstream, &origin, state.proxy_idle_timeout).await
            {
                let _ = err;
                return Ok(());
            }
            if let Err(err) =
                write_all_timeout(&mut upstream, &leftover, state.proxy_idle_timeout).await
            {
                let _ = err;
                return Ok(());
            }
            let _ = relay_bidirectional(client, upstream, state.proxy_idle_timeout).await;
            Ok(())
        }
        Err(err) => {
            let (status, text) = err.http_status();
            let _ = write_http_error(&mut client, status, text).await;
            Ok(())
        }
    }
}

#[derive(Debug)]
struct ParsedRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl ParsedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

fn parse_head(head: &str) -> Result<ParsedRequest, u16> {
    let mut lines = head.split("\r\n");
    let request = lines.next().unwrap_or("");
    if request.is_empty() {
        return Err(400);
    }
    let mut parts = request.splitn(3, ' ');
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("");
    let version = parts.next().unwrap_or("");
    if method.is_empty() || target.is_empty() || !version.starts_with("HTTP/") {
        return Err(400);
    }
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(400);
        };
        headers.push((name.trim().to_string(), value.trim().to_string()));
    }
    Ok(ParsedRequest {
        method: method.to_string(),
        target: target.to_string(),
        headers,
    })
}

pub(crate) fn parse_host_port(target: &str, default_port: u16) -> Option<TargetAddr> {
    if target.is_empty() || target.contains('/') || target.contains(' ') {
        return None;
    }
    if let Some(rest) = target.strip_prefix('[') {
        let end = rest.find(']')?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            default_port
        } else {
            after.strip_prefix(':')?.parse().ok()?
        };
        return Some(host_to_target(host, port));
    }
    if let Some((host, port)) = target.rsplit_once(':') {
        if !host.is_empty() && !host.contains(':') {
            if let Ok(port) = port.parse::<u16>() {
                return Some(host_to_target(host, port));
            }
        }
    }
    Some(host_to_target(target, default_port))
}

fn host_to_target(host: &str, port: u16) -> TargetAddr {
    if let Ok(ip) = host.parse::<IpAddr>() {
        TargetAddr::Ip(std::net::SocketAddr::new(ip, port))
    } else {
        TargetAddr::Domain(host.to_string(), port)
    }
}

pub(crate) fn parse_absolute_http(target: &str) -> Option<(TargetAddr, String)> {
    let rest = target.strip_prefix("http://")?;
    if rest.is_empty() {
        return None;
    }
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], rest[index..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return None;
    }
    let addr = parse_host_port(authority, 80)?;
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };
    Some((addr, path))
}

pub(crate) fn rewrite_origin(
    method: &str,
    path: &str,
    headers: &[(String, String)],
    target: &TargetAddr,
) -> Vec<u8> {
    let mut out = format!("{method} {path} HTTP/1.1\r\n").into_bytes();
    let mut saw_host = false;
    for (name, value) in headers {
        if name.eq_ignore_ascii_case("proxy-authorization")
            || name.eq_ignore_ascii_case("proxy-connection")
            || name.eq_ignore_ascii_case("connection")
        {
            continue;
        }
        if name.eq_ignore_ascii_case("host") {
            saw_host = true;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if !saw_host {
        let host = target.authority();
        out.extend_from_slice(b"Host: ");
        out.extend_from_slice(host.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"Connection: close\r\n\r\n");
    out
}

enum ReadError {
    TooLarge,
    Io(io::Error),
}

async fn read_headers(
    stream: &mut TcpStream,
    idle: Duration,
) -> Result<(Vec<u8>, Vec<u8>), ReadError> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    loop {
        if let Some(end) = find_header_end(&buf) {
            if end > MAX_HEADER_BYTES {
                return Err(ReadError::TooLarge);
            }
            let leftover = buf.split_off(end);
            return Ok((buf, leftover));
        }
        if buf.len() >= MAX_HEADER_BYTES {
            return Err(ReadError::TooLarge);
        }
        let read = if idle.is_zero() {
            stream.read(&mut tmp).await.map_err(ReadError::Io)?
        } else {
            match timeout(idle, stream.read(&mut tmp)).await {
                Ok(Ok(n)) => n,
                Ok(Err(err)) => return Err(ReadError::Io(err)),
                Err(_) => {
                    return Err(ReadError::Io(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "header idle timeout",
                    )))
                }
            }
        };
        if read == 0 {
            return Err(ReadError::Io(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "client closed before the end of the headers",
            )));
        }
        let room = MAX_HEADER_BYTES + 1 - buf.len();
        let take = read.min(room);
        buf.extend_from_slice(&tmp[..take]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|index| index + 4)
}

async fn write_http_error(stream: &mut TcpStream, status: u16, reason: &str) -> io::Result<()> {
    let body = format!("{status} {reason}\n");
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(resp.as_bytes()).await
}

async fn write_simple(stream: &mut TcpStream, bytes: &[u8]) -> io::Result<()> {
    stream.write_all(bytes).await
}

fn reason(status: u16) -> &'static str {
    match status {
        400 => "Bad Request",
        403 => "Forbidden",
        407 => "Proxy Authentication Required",
        431 => "Request Header Fields Too Large",
        502 => "Bad Gateway",
        504 => "Gateway Timeout",
        _ => "Error",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[test]
    fn parses_connect_and_absolute_uri() {
        let connect = parse_head(
            "CONNECT internal.corp.local:443 HTTP/1.1\r\nHost: internal.corp.local:443\r\n\r\n",
        )
        .unwrap();
        assert_eq!(
            parse_host_port(&connect.target, 443).unwrap(),
            TargetAddr::Domain("internal.corp.local".into(), 443)
        );
        assert_eq!(
            parse_host_port("[::1]:8443", 443).unwrap(),
            TargetAddr::Ip(std::net::SocketAddr::new(
                IpAddr::V6(Ipv6Addr::LOCALHOST),
                8443
            ))
        );
        let (addr, path) = parse_absolute_http("http://internal.local/a/b?x=1").unwrap();
        assert_eq!(addr, TargetAddr::Domain("internal.local".into(), 80));
        assert_eq!(path, "/a/b?x=1");
        assert_eq!(
            parse_host_port("10.1.2.3:9", 80).unwrap(),
            TargetAddr::Ip(std::net::SocketAddr::new(
                IpAddr::V4(Ipv4Addr::new(10, 1, 2, 3)),
                9
            ))
        );
    }

    #[test]
    fn rewrite_strips_proxy_headers_and_adds_connection_close() {
        let headers = vec![
            ("Host".into(), "internal.local".into()),
            ("Proxy-Authorization".into(), "Basic abc".into()),
            ("Proxy-Connection".into(), "keep-alive".into()),
            ("Connection".into(), "keep-alive".into()),
            ("Accept".into(), "*/*".into()),
        ];
        let raw = rewrite_origin(
            "GET",
            "/a?x=1",
            &headers,
            &TargetAddr::Domain("internal.local".into(), 80),
        );
        let text = String::from_utf8(raw).unwrap();
        assert!(text.starts_with("GET /a?x=1 HTTP/1.1\r\n"));
        assert!(!text.to_ascii_lowercase().contains("proxy-authorization"));
        assert!(!text.to_ascii_lowercase().contains("proxy-connection"));
        assert!(text.contains("Connection: close\r\n"));
        assert!(text.contains("Accept: */*\r\n"));
        assert!(text.contains("Host: internal.local\r\n"));
    }
}
