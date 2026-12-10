//! 每個 http 請求結束後往 stderr 印一行 JSON（沿用舊版 mcp-hub 的格式）。

use axum::extract::Request;
use axum::http::HeaderValue;
use axum::middleware::Next;
use axum::response::Response;
use serde_json::json;
use std::time::Instant;

/// 沿用 client 帶的 `X-Request-Id`（可見 ASCII、128 字元內），否則自動產生。
pub fn request_id(given: Option<&str>) -> String {
    match given {
        Some(v) if !v.is_empty() && v.len() <= 128 && v.bytes().all(|b| (0x21..=0x7e).contains(&b)) => v.to_string(),
        _ => uuid::Uuid::new_v4().simple().to_string()[..12].to_string(),
    }
}

pub async fn log(req: Request, next: Next) -> Response {
    let started = Instant::now();
    let h = req.headers();
    let get = |name: &str| h.get(name).and_then(|v| v.to_str().ok()).map(str::to_string);
    let rid = request_id(get("x-request-id").as_deref());
    let client_ip = get("x-forwarded-for").and_then(|v| v.split(',').next().map(|s| s.trim().to_string())).unwrap_or_default();
    let host = get("host").unwrap_or_default();
    let method = req.method().to_string();
    let path = req.uri().path().to_string();
    let query = req.uri().query().unwrap_or("").to_string();

    let mut resp = next.run(req).await;
    if let Ok(v) = HeaderValue::from_str(&rid) {
        resp.headers_mut().insert("x-request-id", v);
    }
    let line = json!({
        "client_ip": client_ip,
        "duration_ms": started.elapsed().as_millis() as u64,
        "host": host,
        "method": method,
        "path": path,
        "query": query,
        "request_id": rid,
        "status": resp.status().as_u16(),
        "ts": chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, false),
    });
    eprintln!("{line}");
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_valid_request_id_is_kept_and_a_bad_one_is_replaced() {
        assert_eq!(request_id(Some("abc-123")), "abc-123");
        assert_ne!(request_id(Some("has space")), "has space");
        assert_eq!(request_id(None).len(), 12);
    }
}
