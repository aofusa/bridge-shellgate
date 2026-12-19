//! MCP の `proxy_http_request`、Web ダッシュボードの HTTP クライアント、
//! および `mcp-stdio` ブリッジで共有する軽量 HTTP/HTTPS クライアント。

use crate::config::EgressAcl;
use crate::proxy::http::parse_host_port;
use crate::proxy::outbound::TargetAddr;
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, ServerName, UnixTime};
use rustls::{ClientConfig, ClientConnection, DigitallySignedStruct, RootCertStore, SignatureScheme, StreamOwned};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream as StdTcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::time::{Duration, Instant};

const MAX_RESPONSE_HEADER_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Default)]
pub struct TlsOptions {
    pub ca_cert_path: Option<String>,
    pub insecure: bool,
}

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
    pub insecure_tls: bool,
}

/// サーバ側から内部 Web サービスへ HTTP/HTTPS リクエストを送る（サーバ側 DNS 解決 + `EgressAcl` 適用）。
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
        insecure_tls,
    } = req;
    validate_method(&method)?;
    let Some((is_https, target, host_for_sni, path)) = parse_http_or_https(&url) else {
        return Err("url must be an absolute http:// or https:// URL".into());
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

    let tcp = connect_any_blocking(&allowed, connect_timeout.min(total_timeout))?;
    let _ = tcp.set_nodelay(true);
    let _ = tcp.set_read_timeout(Some(total_timeout));
    let _ = tcp.set_write_timeout(Some(total_timeout));

    if is_https {
        let tls_cfg = build_tls_config(&TlsOptions {
            ca_cert_path: None,
            insecure: insecure_tls,
        })?;
        let server_name = ServerName::try_from(host_for_sni)
            .map_err(|_| "invalid TLS server name".to_string())?;
        let conn = ClientConnection::new(tls_cfg, server_name)
            .map_err(|err| format!("tls init failed: {err}"))?;
        let mut tls_stream = StreamOwned::new(conn, tcp);
        exchange_http(&mut tls_stream, &req_bytes, started, total_timeout, max_body_bytes)
    } else {
        let mut tcp = tcp;
        exchange_http(&mut tcp, &req_bytes, started, total_timeout, max_body_bytes)
    }
}

/// `mcp-stdio` ブリッジ用の同期 HTTP/HTTPS POST クライアント。
pub fn sync_http_post(
    url: &str,
    token: &str,
    body: &str,
    total_timeout: Duration,
    tls: &TlsOptions,
) -> Result<(u16, String), String> {
    let Some((is_https, target, host_for_sni, path)) = parse_http_or_https(url) else {
        return Err("url must be an absolute http:// or https:// URL".into());
    };
    let addrs = resolve_target_blocking(&target)?;
    let tcp = connect_any_blocking(&addrs, total_timeout)?;
    let _ = tcp.set_read_timeout(Some(total_timeout));
    let _ = tcp.set_write_timeout(Some(total_timeout));
    let _ = tcp.set_nodelay(true);

    let mut headers = HashMap::new();
    headers.insert("Authorization".into(), format!("Bearer {token}"));
    headers.insert("Content-Type".into(), "application/json".into());
    headers.insert("Accept".into(), "application/json".into());
    let req_bytes = build_http_request("POST", &path, &target, &headers, Some(body))?;
    let started = Instant::now();

    let resp = if is_https {
        let tls_cfg = build_tls_config(tls)?;
        let server_name = ServerName::try_from(host_for_sni)
            .map_err(|_| "invalid TLS server name".to_string())?;
        let conn = ClientConnection::new(tls_cfg, server_name)
            .map_err(|err| format!("tls init failed: {err}"))?;
        let mut tls_stream = StreamOwned::new(conn, tcp);
        exchange_http(&mut tls_stream, &req_bytes, started, total_timeout, usize::MAX / 2)?
    } else {
        let mut tcp = tcp;
        exchange_http(&mut tcp, &req_bytes, started, total_timeout, usize::MAX / 2)?
    };
    Ok((resp.status, resp.body))
}

fn exchange_http<S: Read + Write>(
    stream: &mut S,
    req_bytes: &[u8],
    started: Instant,
    total_timeout: Duration,
    max_body_bytes: usize,
) -> Result<HttpResponseData, String> {
    let _ = remaining(started, total_timeout)?;
    stream
        .write_all(req_bytes)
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
        let _ = remaining(started, total_timeout)?;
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
            let _ = remaining(started, total_timeout)?;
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
                Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => {
                    // TLS サーバによっては close_notify なしで TCP EOF を返すことがある。
                    break;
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

pub(crate) fn parse_http_or_https(url: &str) -> Option<(bool, TargetAddr, String, String)> {
    let (is_https, rest, default_port) = if let Some(rest) = url.strip_prefix("https://") {
        (true, rest, 443u16)
    } else {
        let rest = url.strip_prefix("http://")?;
        (false, rest, 80u16)
    };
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
    let target = parse_host_port(authority, default_port)?;
    let host_for_sni = match &target {
        TargetAddr::Ip(addr) => addr.ip().to_string(),
        TargetAddr::Domain(host, _) => host.clone(),
    };
    let path = if path.is_empty() {
        "/".to_string()
    } else {
        path
    };
    Some((is_https, target, host_for_sni, path))
}

pub(crate) fn build_tls_config(opts: &TlsOptions) -> Result<Arc<ClientConfig>, String> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|err| format!("tls protocol config failed: {err}"))?;

    if opts.insecure {
        let cfg = builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(NoCertificateVerification))
            .with_no_client_auth();
        return Ok(Arc::new(cfg));
    }

    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(path) = &opts.ca_cert_path {
        let iter = CertificateDer::pem_file_iter(path)
            .map_err(|err| format!("failed to read CA cert `{path}`: {err}"))?;
        let mut added = 0usize;
        for item in iter {
            let cert = item.map_err(|err| format!("invalid PEM in `{path}`: {err}"))?;
            roots
                .add(cert)
                .map_err(|err| format!("failed to add CA cert from `{path}`: {err}"))?;
            added += 1;
        }
        if added == 0 {
            return Err(format!("no certificates found in `{path}`"));
        }
    }
    let cfg = builder.with_root_certificates(roots).with_no_client_auth();
    Ok(Arc::new(cfg))
}

#[derive(Debug)]
struct NoCertificateVerification;

impl ServerCertVerifier for NoCertificateVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        Ok(HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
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
        let room = max_body_bytes_cap(max_bytes, out.len());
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

fn max_body_bytes_cap(max_bytes: usize, current: usize) -> usize {
    max_bytes.saturating_sub(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_http_and_https_urls() {
        let (https, target, sni, path) =
            parse_http_or_https("https://internal.local/api?x=1").unwrap();
        assert!(https);
        assert_eq!(target, TargetAddr::Domain("internal.local".into(), 443));
        assert_eq!(sni, "internal.local");
        assert_eq!(path, "/api?x=1");

        let (https, target, sni, path) = parse_http_or_https("http://127.0.0.1:8080").unwrap();
        assert!(!https);
        assert_eq!(target.authority(), "127.0.0.1:8080");
        assert_eq!(sni, "127.0.0.1");
        assert_eq!(path, "/");

        assert!(parse_http_or_https("ftp://example.com/a").is_none());
    }

    #[test]
    fn builds_tls_config_for_default_and_insecure() {
        assert!(build_tls_config(&TlsOptions::default()).is_ok());
        assert!(build_tls_config(&TlsOptions {
            ca_cert_path: None,
            insecure: true
        })
        .is_ok());
        assert!(build_tls_config(&TlsOptions {
            ca_cert_path: Some("/nonexistent/ca.pem".into()),
            insecure: false
        })
        .is_err());
    }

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
    fn proxy_http_request_enforces_egress_acl_for_http_and_https() {
        let acl = EgressAcl::parse(&[], &["127.0.0.0/8".into()]).unwrap();
        for url in ["http://127.0.0.1:80/", "https://127.0.0.1:443/"] {
            let err = send_proxy_http_request_blocking(ProxyHttpRequest {
                url: url.into(),
                method: "GET".into(),
                headers: HashMap::new(),
                body: None,
                acl: acl.clone(),
                connect_timeout: Duration::from_secs(2),
                total_timeout: Duration::from_secs(5),
                max_body_bytes: 1024,
                insecure_tls: false,
            })
            .unwrap_err();
            assert!(err.contains("forbidden"), "{url}: {err}");
        }
    }
}
