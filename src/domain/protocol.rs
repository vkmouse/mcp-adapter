//! MCP `2026-07-28`（無狀態）協定的常數與小工具。
//!
//! 這一版沒有 `initialize` 與 session：每個請求在 `params._meta` 自帶協定版本，
//! Streamable HTTP 另外把部分 body 欄位鏡射到標頭（`MCP-Protocol-Version`、`Mcp-Method`、
//! `Mcp-Name`、`Mcp-Param-*`），讓中間的代理不用解析 body 就能路由。

use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use serde_json::{json, Value};

pub const VERSION: &str = "2026-07-28";
pub const META_PROTOCOL_VERSION: &str = "io.modelcontextprotocol/protocolVersion";

pub const ERR_PARSE: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_HEADER_MISMATCH: i64 = -32020;
pub const ERR_UNSUPPORTED_VERSION: i64 = -32022;

/// adapter 自己產生的「後端出問題」錯誤（-32000 ~ -32099 中 MCP 未配置的區段）。
pub const ERR_BACKEND: i64 = -32001;

/// 長連線方法：adapter 只處理「一個請求、一個回應」，這些不支援。
pub const UNSUPPORTED_METHODS: &[&str] = &["subscriptions/listen"];

pub fn rpc_error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub fn unsupported_version(id: &Value, requested: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": ERR_UNSUPPORTED_VERSION,
            "message": "Unsupported protocol version",
            "data": { "supported": [VERSION], "requested": requested }
        }
    })
}

/// 請求 body 的 `_meta` 協定版本。
pub fn body_version(msg: &Value) -> Option<&str> {
    msg["params"]["_meta"][META_PROTOCOL_VERSION].as_str()
}

/// 需要 `Mcp-Name` 的方法，以及它對應 `params` 的哪個欄位。
pub fn name_field(method: &str) -> Option<&'static str> {
    match method {
        "tools/call" | "prompts/get" => Some("name"),
        "resources/read" => Some("uri"),
        _ => None,
    }
}

/// 是否為 JSON-RPC 回應（有 id 且有 result 或 error）。
pub fn is_response(msg: &Value) -> bool {
    msg.get("id").is_some() && (msg.get("result").is_some() || msg.get("error").is_some())
}

const SENTINEL_PREFIX: &str = "=?base64?";
const SENTINEL_SUFFIX: &str = "?=";

/// 標頭值解碼：`=?base64?<b64>?=` 解成 UTF-8，其餘原樣。Base64 或 UTF-8 不合法回 `None`。
pub fn decode_header_value(raw: &str) -> Option<String> {
    match raw
        .strip_prefix(SENTINEL_PREFIX)
        .and_then(|rest| rest.strip_suffix(SENTINEL_SUFFIX))
    {
        Some(b64) => String::from_utf8(STANDARD.decode(b64).ok()?).ok(),
        None => Some(raw.to_string()),
    }
}

/// 標頭值編碼：可安全放進標頭的 ASCII 原樣；含非 ASCII、控制字元、前後空白，
/// 或本身長得像哨兵格式的值，一律用 Base64 哨兵格式。
pub fn encode_header_value(value: &str) -> String {
    let safe = !value.is_empty()
        && value.bytes().all(|b| (0x20..=0x7e).contains(&b))
        && !value.starts_with(' ')
        && !value.ends_with(' ')
        && !(value.starts_with(SENTINEL_PREFIX) && value.ends_with(SENTINEL_SUFFIX));
    if safe {
        value.to_string()
    } else {
        format!("{SENTINEL_PREFIX}{}{SENTINEL_SUFFIX}", STANDARD.encode(value))
    }
}

/// 依工具的 `inputSchema` 中的 `x-mcp-header` 標註，從呼叫參數取出要鏡射的標頭，
/// 回傳 `(Mcp-Param-<name>, 編碼後的值)`。只沿著 `properties` 走；值不存在或為 null 就略過；
/// 只接受 string、integer、boolean（規格不允許 number）。
pub fn param_headers(schema: &Value, arguments: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    collect_params(schema, arguments, &mut out);
    out
}

fn collect_params(schema: &Value, value: &Value, out: &mut Vec<(String, String)>) {
    let Some(props) = schema.get("properties").and_then(Value::as_object) else {
        return;
    };
    for (key, sub) in props {
        let v = value.get(key).unwrap_or(&Value::Null);
        if let Some(name) = sub.get("x-mcp-header").and_then(Value::as_str) {
            let text = match v {
                Value::String(s) => Some(s.clone()),
                Value::Bool(b) => Some(b.to_string()),
                Value::Number(n) if n.is_i64() || n.is_u64() => Some(n.to_string()),
                _ => None,
            };
            if let Some(text) = text {
                if valid_token(name) {
                    out.push((format!("Mcp-Param-{name}"), encode_header_value(&text)));
                }
            }
        }
        if v.is_object() {
            collect_params(sub, v, out);
        }
    }
}

/// RFC 9110 的 token（`1*tchar`）。
fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b))
}

#[cfg(test)]
mod tests;
