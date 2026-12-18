//! Bearer トークンとプロキシ認証。比較は定数時間で行う。

use base64::Engine;
use subtle::ConstantTimeEq;
use veil::api::{Request, Response};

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
}
