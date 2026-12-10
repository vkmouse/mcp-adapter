//! http 入口：`POST /mcp/<name>` 轉送到名為 `<name>` 的後端。
//!
//! 只做閘門與傳輸：Origin、Bearer token、標頭與 body 一致性檢查，之後原樣轉送。
//! client 的 `Accept` 有 `text/event-stream` 時以 SSE 回應（進度通知 + 最後回應 + 心跳），
//! 否則回單一 JSON。client 斷線會丟棄請求，後端那邊隨之取消。

use crate::api::{access_log, auth};
use crate::domain::protocol::{
    body_version, decode_header_value, name_field, rpc_error, unsupported_version, ERR_HEADER_MISMATCH,
    ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE, UNSUPPORTED_METHODS, VERSION,
};
use crate::service::registry::Registry;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;

const MAX_BODY: usize = 8 * 1024 * 1024;
/// SSE 心跳間隔，要小於途中代理的閒置逾時（Cloudflare 是 100 秒）。
const KEEPALIVE: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub struct AppState {
    pub registry: Arc<Registry>,
    pub token: Arc<String>,
}

pub fn router(state: AppState) -> Router {
    let mcp = Router::new()
        .route("/mcp/:name", post(handle).get(not_allowed).delete(not_allowed))
        .layer(middleware::from_fn_with_state(state.clone(), gate))
        .with_state(state);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .merge(mcp)
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn(access_log::log))
}

pub fn json_response(status: StatusCode, body: &Value) -> Response {
    (status, [(header::CONTENT_TYPE, "application/json")], body.to_string()).into_response()
}

/// 沒有 id 的 JSON-RPC 錯誤（用在還沒解析到 id 的拒絕）。
fn bare_error(status: StatusCode, code: i64, message: &str) -> Response {
    json_response(status, &json!({ "jsonrpc": "2.0", "error": { "code": code, "message": message } }))
}

async fn not_allowed() -> Response {
    StatusCode::METHOD_NOT_ALLOWED.into_response()
}

/// adapter 不服務瀏覽器：帶了 `Origin` 一律 403（防 DNS rebinding）；其餘要有正確的 Bearer token。
async fn gate(State(st): State<AppState>, req: Request, next: Next) -> Response {
    if req.headers().contains_key(header::ORIGIN) {
        return bare_error(StatusCode::FORBIDDEN, ERR_INVALID_REQUEST, "Origin not allowed");
    }
    if !auth::bearer_ok(req.headers(), &st.token) {
        return json_response(StatusCode::UNAUTHORIZED, &json!({ "error": "unauthorized" }));
    }
    next.run(req).await
}

/// 依 Streamable HTTP 規格檢查標頭與 body 一致；不一致回 `(狀態碼, JSON-RPC 錯誤)`。
pub fn validate_headers(headers: &HeaderMap, msg: &Value) -> Result<(), (StatusCode, Value)> {
    let id = &msg["id"];
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let mismatch = |detail: String| (StatusCode::BAD_REQUEST, rpc_error(id, ERR_HEADER_MISMATCH, &format!("Header mismatch: {detail}")));

    let version = get("mcp-protocol-version").ok_or_else(|| mismatch("MCP-Protocol-Version header is missing".into()))?;
    if version != VERSION {
        return Err((StatusCode::BAD_REQUEST, unsupported_version(id, version)));
    }
    if body_version(msg) != Some(version) {
        return Err(mismatch(format!("MCP-Protocol-Version header '{version}' does not match _meta protocolVersion")));
    }
    let method = msg["method"].as_str().unwrap_or("");
    match get("mcp-method") {
        None => return Err(mismatch("Mcp-Method header is missing".into())),
        Some(m) if m != method => return Err(mismatch(format!("Mcp-Method header '{m}' does not match body method"))),
        Some(_) => {}
    }
    if let Some(field) = name_field(method) {
        let raw = get("mcp-name").ok_or_else(|| mismatch("Mcp-Name header is missing".into()))?;
        let decoded = decode_header_value(raw).ok_or_else(|| mismatch("Mcp-Name header is not valid Base64".into()))?;
        if msg["params"][field].as_str() != Some(decoded.as_str()) {
            return Err(mismatch(format!("Mcp-Name header '{decoded}' does not match body {field}")));
        }
    }
    Ok(())
}

async fn handle(State(st): State<AppState>, Path(name): Path<String>, headers: HeaderMap, body: Bytes) -> Response {
    let Some(backend) = st.registry.get(&name).cloned() else {
        return bare_error(StatusCode::NOT_FOUND, ERR_INVALID_REQUEST, &format!("Unknown server: {name}"));
    };
    let msg: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => return bare_error(StatusCode::BAD_REQUEST, ERR_PARSE, "Parse error"),
    };
    if !msg.is_object() || msg["jsonrpc"] != "2.0" || !msg["method"].is_string() {
        return bare_error(StatusCode::BAD_REQUEST, ERR_INVALID_REQUEST, "Invalid Request");
    }
    let Some(id) = msg.get("id").cloned() else {
        // 通知：原樣轉給後端。
        tokio::spawn(async move { backend.notify(msg).await });
        return StatusCode::ACCEPTED.into_response();
    };
    if id.is_null() {
        return bare_error(StatusCode::BAD_REQUEST, ERR_INVALID_REQUEST, "Invalid Request: id must not be null");
    }
    if let Err((status, err)) = validate_headers(&headers, &msg) {
        return json_response(status, &err);
    }
    let method = msg["method"].as_str().unwrap_or("");
    if UNSUPPORTED_METHODS.contains(&method) {
        return json_response(StatusCode::NOT_FOUND, &rpc_error(&id, ERR_METHOD_NOT_FOUND, &format!("Method not found: {method}")));
    }

    let wants_sse = headers
        .get(header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|a| a.contains("text/event-stream"));
    if !wants_sse {
        let (tx, _rx) = mpsc::unbounded_channel();
        return json_response(StatusCode::OK, &backend.request(msg, tx).await);
    }

    let (out_tx, out_rx) = mpsc::channel::<Result<Event, Infallible>>(32);
    tokio::spawn(async move {
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Value>();
        let call = backend.request(msg, ev_tx);
        tokio::pin!(call);
        loop {
            tokio::select! {
                resp = &mut call => {
                    // 先把已到的通知送完，再送最後的回應。
                    while let Ok(note) = ev_rx.try_recv() {
                        let _ = out_tx.send(Ok(message(&note))).await;
                    }
                    let _ = out_tx.send(Ok(message(&resp))).await;
                    return;
                }
                Some(note) = ev_rx.recv() => {
                    if out_tx.send(Ok(message(&note))).await.is_err() {
                        return; // client 斷線：丟棄 call 即取消。
                    }
                }
                _ = out_tx.closed() => return,
            }
        }
    });
    let mut resp = Sse::new(ReceiverStream::new(out_rx)).keep_alive(KeepAlive::new().interval(KEEPALIVE)).into_response();
    resp.headers_mut().insert("x-accel-buffering", HeaderValue::from_static("no"));
    resp
}

fn message(v: &Value) -> Event {
    Event::default().event("message").data(v.to_string())
}

#[cfg(test)]
mod tests;
