//! Bearer トークンとプロキシ認証。比較は定数時間で行う。

use base64::Engine;
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use veil::api::{Request, Response};

const WS_TICKET_TTL: Duration = Duration::from_secs(30);
const WS_TICKET_MAX: usize = 256;

fn ticket_store() -> &'static Mutex<HashMap<String, Instant>> {
    static STORE: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    STORE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// ブラウザの WebSocket 接続用・30 秒有効の 1 回使い切りチケットを発行する。
pub fn issue_ws_ticket() -> String {
    let now = Instant::now();
    let mut bytes = [0u8; 24];
    let mut seed = now
        .elapsed()
        .as_nanos()
        .wrapping_mul(6364136223846793005)
        ^ (std::process::id() as u128)
        ^ (&bytes as *const _ as usize as u128);
    if let Ok(dur) = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
        seed ^= dur.as_nanos();
    }
    let mut x = seed as u64 ^ (seed >> 64) as u64 ^ 0x9e3779b97f4a7c15;
    for chunk in bytes.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        chunk.copy_from_slice(&x.to_le_bytes());
    }
    let ticket = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes);
    if let Ok(mut map) = ticket_store().lock() {
        map.retain(|_, exp| *exp > now);
        if map.len() >= WS_TICKET_MAX {
            map.clear();
        }
        map.insert(ticket.clone(), now + WS_TICKET_TTL);
    }
    ticket
}

/// ワンタイムチケットを検証し、有効なら即座に消費する。
pub fn consume_ws_ticket(ticket: &str) -> bool {
    let now = Instant::now();
    let Ok(mut map) = ticket_store().lock() else {
        return false;
    };
    map.retain(|_, exp| *exp > now);
    map.remove(ticket).is_some()
}

/// `Authorization: Bearer` または `?ticket=<one_time>` のどちらかで認証する（WS 用）。
pub fn require_bearer_or_ws_ticket(req: &Request, token: &str) -> Result<(), Response> {
    if bearer_ok(req.header("authorization"), token) {
        return Ok(());
    }
    if let Some(ticket) = req.query_param("ticket") {
        if consume_ws_ticket(&ticket) {
            return Ok(());
        }
    }
    Err(unauthorized())
}

/// 長さが違う場合は不一致。`subtle` の `ct_eq` は長さが違うと panic する。
pub fn ct_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    bool::from(left.ct_eq(right))
}

pub fn bearer_ok(header_value: Option<&str>, token: &str) -> bool {
    let Some(value) = header_value else {
        return false;
    };
    let Some((scheme, rest)) = value.split_once(' ') else {
        return false;
    };
    if !scheme.eq_ignore_ascii_case("bearer") {
        return false;
    }
    ct_eq(rest.as_bytes(), token.as_bytes())
}

pub fn require_bearer(req: &Request, token: &str) -> Result<(), Response> {
    if bearer_ok(req.header("authorization"), token) {
        Ok(())
    } else {
        Err(unauthorized())
    }
}

pub fn unauthorized() -> Response {
    Response::json(&serde_json::json!({ "error": "unauthorized" })).status(401)
}

/// `Proxy-Authorization: Basic ...` をユーザ名とパスワードで検証する。
pub fn proxy_basic_ok(header_value: &str, user: &str, pass: &str) -> bool {
    let Some(token) = basic_token(header_value) else {
        return false;
    };
    let expected = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{pass}"));
    ct_eq(token.as_bytes(), expected.as_bytes())
}

fn basic_token(value: &str) -> Option<&str> {
    let value = value.trim();
    let (scheme, token) = value.split_once(|c: char| c.is_whitespace())?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token)
    }
}

/// RFC 1929 のユーザ名とパスワード。両方を比較してから結果を返す。
pub fn socks_userpass_ok(user: &[u8], pass: &[u8], expect_user: &str, expect_pass: &str) -> bool {
    let user_ok = ct_eq(user, expect_user.as_bytes());
    let pass_ok = ct_eq(pass, expect_pass.as_bytes());
    user_ok & pass_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_rejects_missing_wrong_and_prefix() {
        assert!(bearer_ok(Some("Bearer secret"), "secret"));
        assert!(bearer_ok(Some("bearer secret"), "secret"));
        assert!(!bearer_ok(None, "secret"));
        assert!(!bearer_ok(Some("Basic secret"), "secret"));
        assert!(!bearer_ok(Some("Bearer secret"), "secre"));
        assert!(!bearer_ok(Some("Bearer  secret"), "secret"));
    }

    #[test]
    fn basic_and_socks_compare_both_parts() {
        assert!(proxy_basic_ok("Basic dXNlcjpwYXNz", "user", "pass"));
        assert!(proxy_basic_ok("basic  dXNlcjpwYXNz", "user", "pass"));
        assert!(!proxy_basic_ok("Basic dXNlcjpwYXNz", "user", "nope"));
        assert!(socks_userpass_ok(b"user", b"pass", "user", "pass"));
        assert!(!socks_userpass_ok(b"user", b"pass", "user", "pess"));
        assert!(!socks_userpass_ok(b"user", b"pass", "uset", "pass"));
    }

    #[test]
    fn ws_ticket_is_single_use() {
        let t = issue_ws_ticket();
        assert!(!t.is_empty());
        assert!(consume_ws_ticket(&t));
        assert!(!consume_ws_ticket(&t));
        assert!(!consume_ws_ticket("invalid-ticket"));
    }
}
