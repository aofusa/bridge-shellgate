//! SOCKS5（RFC 1928 / RFC 1929）の CONNECT。

use crate::auth::socks_userpass_ok;
use crate::config::AppState;
use crate::proxy::outbound::{relay_bidirectional, resolve_and_connect, TargetAddr};
use std::io;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use veil::tokio::io::{AsyncReadExt, AsyncWriteExt};
use veil::tokio::net::TcpStream;
use veil::tokio::time::timeout;

pub async fn handle(client: TcpStream, state: Arc<AppState>) {
    if let Err(err) = session(client, &state).await {
        let _ = err;
    }
}

async fn session(mut client: TcpStream, state: &AppState) -> io::Result<()> {
    let idle = state.proxy_idle_timeout;
    let mut header = [0u8; 2];
    read_exact_idle(&mut client, &mut header, idle).await?;
    if header[0] != 0x05 {
        return Ok(());
    }
    let nmethods = header[1] as usize;
    let mut methods = vec![0u8; nmethods];
    if nmethods > 0 {
        read_exact_idle(&mut client, &mut methods, idle).await?;
    }
    let auth_required = state.proxy_user.is_some();
    let chosen = choose_method(&methods, auth_required);
    client.write_all(&[0x05, chosen]).await?;
    if chosen == 0xFF {
        return Ok(());
    }
    if chosen == 0x02 && !userpass(&mut client, state, idle).await? {
        return Ok(());
    }

    let target = match read_request(&mut client, idle).await {
        Ok(target) => target,
        Err(rep) => {
            let _ = client.write_all(&reply(rep, None)).await;
            return Ok(());
        }
    };
    match resolve_and_connect(target, &state.acl, state.proxy_connect_timeout).await {
        Ok((upstream, _)) => {
            let local = upstream.local_addr().ok();
            client.write_all(&reply(0x00, local)).await?;
            let _ = relay_bidirectional(client, upstream, idle).await;
            Ok(())
        }
        Err(err) => {
            let _ = client.write_all(&reply(err.socks_rep(), None)).await;
            Ok(())
        }
    }
}

pub(crate) fn choose_method(methods: &[u8], auth_required: bool) -> u8 {
    if auth_required {
        if methods.contains(&0x02) {
            0x02
        } else {
            0xFF
        }
    } else if methods.contains(&0x00) {
        0x00
    } else {
        0xFF
    }
}

async fn userpass(client: &mut TcpStream, state: &AppState, idle: Duration) -> io::Result<bool> {
    let (Some(expect_user), Some(expect_pass)) = (&state.proxy_user, &state.proxy_pass) else {
        let _ = client.write_all(&[0x01, 0x01]).await;
        return Ok(false);
    };
    let mut ver = [0u8; 1];
    read_exact_idle(client, &mut ver, idle).await?;
    if ver[0] != 0x01 {
        let _ = client.write_all(&[0x01, 0x01]).await;
        return Ok(false);
    }
    let mut ulen = [0u8; 1];
    read_exact_idle(client, &mut ulen, idle).await?;
    let mut user = vec![0u8; ulen[0] as usize];
    if !user.is_empty() {
        read_exact_idle(client, &mut user, idle).await?;
    }
    let mut plen = [0u8; 1];
    read_exact_idle(client, &mut plen, idle).await?;
    let mut pass = vec![0u8; plen[0] as usize];
    if !pass.is_empty() {
        read_exact_idle(client, &mut pass, idle).await?;
    }
    if socks_userpass_ok(&user, &pass, expect_user, expect_pass) {
        client.write_all(&[0x01, 0x00]).await?;
        Ok(true)
    } else {
        client.write_all(&[0x01, 0x01]).await?;
        Ok(false)
    }
}

async fn read_request(client: &mut TcpStream, idle: Duration) -> Result<TargetAddr, u8> {
    let mut head = [0u8; 4];
    read_exact_idle(client, &mut head, idle)
        .await
        .map_err(|_| 0x01u8)?;
    let mut raw = head.to_vec();
    match head[3] {
        0x01 => {
            let mut rest = [0u8; 6];
            read_exact_idle(client, &mut rest, idle)
                .await
                .map_err(|_| 0x01u8)?;
            raw.extend_from_slice(&rest);
        }
        0x04 => {
            let mut rest = [0u8; 18];
            read_exact_idle(client, &mut rest, idle)
                .await
                .map_err(|_| 0x01u8)?;
            raw.extend_from_slice(&rest);
        }
        0x03 => {
            let mut len = [0u8; 1];
            read_exact_idle(client, &mut len, idle)
                .await
                .map_err(|_| 0x01u8)?;
            raw.extend_from_slice(&len);
            let mut rest = vec![0u8; len[0] as usize + 2];
            read_exact_idle(client, &mut rest, idle)
                .await
                .map_err(|_| 0x01u8)?;
            raw.extend_from_slice(&rest);
        }
        _ => return Err(0x08),
    }
    parse_request_bytes(&raw)
}

pub(crate) fn parse_request_bytes(bytes: &[u8]) -> Result<TargetAddr, u8> {
    if bytes.len() < 4 || bytes[0] != 0x05 {
        return Err(0x01);
    }
    if bytes[1] != 0x01 {
        return Err(0x07);
    }
    if bytes[2] != 0x00 {
        return Err(0x01);
    }
    match bytes[3] {
        0x01 => {
            if bytes.len() != 10 {
                return Err(0x01);
            }
            let ip = Ipv4Addr::new(bytes[4], bytes[5], bytes[6], bytes[7]);
            let port = u16::from_be_bytes([bytes[8], bytes[9]]);
            Ok(TargetAddr::Ip(SocketAddr::from((ip, port))))
        }
        0x04 => {
            if bytes.len() != 22 {
                return Err(0x01);
            }
            let mut octets = [0u8; 16];
            octets.copy_from_slice(&bytes[4..20]);
            let port = u16::from_be_bytes([bytes[20], bytes[21]]);
            Ok(TargetAddr::Ip(SocketAddr::from((
                Ipv6Addr::from(octets),
                port,
            ))))
        }
        0x03 => {
            if bytes.len() < 5 {
                return Err(0x01);
            }
            let len = bytes[4] as usize;
            if bytes.len() != 5 + len + 2 || len == 0 {
                return Err(0x01);
            }
            let host = std::str::from_utf8(&bytes[5..5 + len]).map_err(|_| 0x01u8)?;
            let port = u16::from_be_bytes([bytes[5 + len], bytes[6 + len]]);
            Ok(TargetAddr::Domain(host.to_string(), port))
        }
        _ => Err(0x08),
    }
}

pub(crate) fn reply(rep: u8, local: Option<SocketAddr>) -> Vec<u8> {
    match local {
        Some(SocketAddr::V4(addr)) => {
            let mut out = vec![0x05, rep, 0x00, 0x01];
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_be_bytes());
            out
        }
        Some(SocketAddr::V6(addr)) => {
            let mut out = vec![0x05, rep, 0x00, 0x04];
            out.extend_from_slice(&addr.ip().octets());
            out.extend_from_slice(&addr.port().to_be_bytes());
            out
        }
        None => vec![0x05, rep, 0x00, 0x01, 0, 0, 0, 0, 0, 0],
    }
}

async fn read_exact_idle(stream: &mut TcpStream, buf: &mut [u8], idle: Duration) -> io::Result<()> {
    if buf.is_empty() {
        return Ok(());
    }
    if idle.is_zero() {
        stream.read_exact(buf).await?;
        return Ok(());
    }
    match timeout(idle, stream.read_exact(buf)).await {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(err),
        Err(_) => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "socks idle timeout",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proxy::outbound::ProxyError;

    #[test]
    fn method_selection_follows_auth() {
        assert_eq!(choose_method(&[0x00, 0x02], false), 0x00);
        assert_eq!(choose_method(&[0x02], false), 0xFF);
        assert_eq!(choose_method(&[0x00, 0x02], true), 0x02);
        assert_eq!(choose_method(&[0x00], true), 0xFF);
    }

    #[test]
    fn parses_ipv4_domain_and_rejects_bind() {
        let ipv4 = parse_request_bytes(&[0x05, 0x01, 0x00, 0x01, 10, 0, 0, 1, 0x01, 0xBB]).unwrap();
        assert_eq!(
            ipv4,
            TargetAddr::Ip(SocketAddr::from((Ipv4Addr::new(10, 0, 0, 1), 443)))
        );
        let mut domain = vec![0x05, 0x01, 0x00, 0x03, 5];
        domain.extend_from_slice(b"local");
        domain.extend_from_slice(&80u16.to_be_bytes());
        assert_eq!(
            parse_request_bytes(&domain).unwrap(),
            TargetAddr::Domain("local".into(), 80)
        );
        assert_eq!(
            parse_request_bytes(&[0x05, 0x02, 0x00, 0x01, 0, 0, 0, 0, 0, 0]).unwrap_err(),
            0x07
        );
        assert_eq!(
            parse_request_bytes(&[0x05, 0x01, 0x00, 0x02]).unwrap_err(),
            0x08
        );
    }

    #[test]
    fn maps_acl_and_dns_errors_to_reply_codes() {
        assert_eq!(ProxyError::Forbidden.socks_rep(), 0x02);
        assert_eq!(
            ProxyError::DnsFailed(io::Error::other("nx")).socks_rep(),
            0x04
        );
        assert_eq!(ProxyError::TimedOut.socks_rep(), 0x04);
        assert_eq!(
            ProxyError::ConnectionRefused(io::Error::from(io::ErrorKind::ConnectionRefused))
                .socks_rep(),
            0x05
        );
    }
}
