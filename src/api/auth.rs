//! http 入口的 Bearer token 驗證（常數時間比對）。

use axum::http::HeaderMap;
use subtle::ConstantTimeEq;

pub fn bearer_ok(headers: &HeaderMap, expected: &str) -> bool {
    let Some(given) = headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    else {
        return false;
    };
    given.len() == expected.len() && bool::from(given.as_bytes().ct_eq(expected.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn headers(v: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert("authorization", v.parse().unwrap());
        h
    }

    #[test]
    fn only_the_exact_bearer_token_passes() {
        let token = "x".repeat(24);
        assert!(bearer_ok(&headers(&format!("Bearer {token}")), &token));
        assert!(!bearer_ok(&headers(&format!("Bearer {token}y")), &token));
        assert!(!bearer_ok(&headers(&format!("Basic {token}")), &token));
        assert!(!bearer_ok(&HeaderMap::new(), &token));
    }
}
