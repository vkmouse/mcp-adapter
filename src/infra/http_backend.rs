//! http 後端（Streamable HTTP，`2026-07-28`）。
//!
//! 每個請求一個 POST，標頭由 body 推導：`MCP-Protocol-Version`、`Mcp-Method`、`Mcp-Name`，
//! 以及依工具 `inputSchema` 的 `x-mcp-header` 取得的 `Mcp-Param-*`。回應可能是 JSON 或 SSE；
//! SSE 中的通知轉給 client，最後的回應當作結果。丟棄請求（client 取消）就會關閉連線，
//! 這正是規格定義的取消方式。

use crate::domain::protocol::{
    body_version, encode_header_value, is_response, name_field, param_headers, rpc_error, ERR_BACKEND,
    META_PROTOCOL_VERSION, VERSION,
};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Mutex;
use std::time::Duration;
use tokio::sync::mpsc;

pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(900);
/// 抓工具清單（為了組 `Mcp-Param-*`）時最多翻幾頁。
const MAX_TOOL_PAGES: usize = 20;
const MAX_JSON_BODY: usize = 8 * 1024 * 1024;

pub struct HttpBackend {
    url: String,
    headers: Vec<(String, String)>,
    client: reqwest::Client,
    /// 最近一次完整的工具清單，用來找 `x-mcp-header`。
    tools: Mutex<Option<Vec<Value>>>,
}

impl HttpBackend {
    pub fn new(url: String, headers: Vec<(String, String)>) -> Self {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .expect("建立 HTTP client 失敗");
        Self { url, headers, client, tools: Mutex::new(None) }
    }

    /// log 與錯誤訊息只顯示不含查詢字串的網址。
    fn display_url(&self) -> &str {
        self.url.split('?').next().unwrap_or(&self.url)
    }

    fn post(&self, msg: &Value, extra: &[(String, String)]) -> reqwest::RequestBuilder {
        let version = body_version(msg).unwrap_or(VERSION);
        let method = msg["method"].as_str().unwrap_or("");
        let mut req = self
            .client
            .post(&self.url)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .header("MCP-Protocol-Version", version)
            .header("Mcp-Method", method);
        if let Some(field) = name_field(method) {
            if let Some(v) = msg["params"][field].as_str() {
                req = req.header("Mcp-Name", encode_header_value(v));
            }
        }
        for (k, v) in self.headers.iter().chain(extra) {
            req = req.header(k, v);
        }
        req.body(msg.to_string())
    }

    pub async fn request(&self, msg: Value, events: mpsc::UnboundedSender<Value>) -> Value {
        let id = msg["id"].clone();
        match tokio::time::timeout(REQUEST_TIMEOUT, self.exchange(&msg, &events)).await {
            Ok(Ok(resp)) => {
                self.remember_tools(&msg, &resp);
                resp
            }
            Ok(Err(e)) => rpc_error(&id, ERR_BACKEND, &e),
            Err(_) => rpc_error(&id, ERR_BACKEND, "後端沒有在時限內回應"),
        }
    }

    async fn exchange(&self, msg: &Value, events: &mpsc::UnboundedSender<Value>) -> Result<Value, String> {
        let extra = if msg["method"] == "tools/call" { self.params_for(msg).await } else { Vec::new() };
        self.send(msg, &extra, events).await
    }

    async fn send(&self, msg: &Value, extra: &[(String, String)], events: &mpsc::UnboundedSender<Value>) -> Result<Value, String> {
        let resp = self
            .post(msg, extra)
            .send()
            .await
            .map_err(|e| format!("連不上後端 {}：{}", self.display_url(), e.without_url()))?;
        let status = resp.status();
        let is_sse = resp
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.starts_with("text/event-stream"));
        if is_sse {
            return read_sse(resp, events).await;
        }
        let bytes = resp.bytes().await.map_err(|e| format!("讀取後端回應失敗：{}", e.without_url()))?;
        if bytes.len() > MAX_JSON_BODY {
            return Err("後端回應太大".into());
        }
        match serde_json::from_slice::<Value>(&bytes) {
            Ok(v) if is_response(&v) => Ok(v),
            _ => Err(format!("後端回應不是 JSON-RPC（HTTP {}）", status.as_u16())),
        }
    }

    /// 第一頁且沒有下一頁的 `tools/list` 結果，就是完整清單，順手記下來。
    fn remember_tools(&self, msg: &Value, resp: &Value) {
        if msg["method"] != "tools/list" || msg["params"].get("cursor").is_some() {
            return;
        }
        let result = &resp["result"];
        if result.get("nextCursor").is_some_and(|c| !c.is_null()) {
            return;
        }
        if let Some(tools) = result["tools"].as_array() {
            *self.tools.lock().unwrap() = Some(tools.clone());
        }
    }

    async fn params_for(&self, msg: &Value) -> Vec<(String, String)> {
        let name = msg["params"]["name"].as_str().unwrap_or("");
        let cached = self.tools.lock().unwrap().clone();
        let tools = match cached {
            Some(t) => t,
            None => match self.fetch_tools().await {
                Some(t) => {
                    *self.tools.lock().unwrap() = Some(t.clone());
                    t
                }
                None => return Vec::new(),
            },
        };
        tools
            .iter()
            .find(|t| t["name"] == name)
            .map(|t| param_headers(&t["inputSchema"], &msg["params"]["arguments"]))
            .unwrap_or_default()
    }

    async fn fetch_tools(&self) -> Option<Vec<Value>> {
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut all = Vec::new();
        let mut cursor: Option<Value> = None;
        for page in 0..MAX_TOOL_PAGES {
            let mut params = json!({ "_meta": { META_PROTOCOL_VERSION: VERSION } });
            if let Some(c) = &cursor {
                params["cursor"] = c.clone();
            }
            let msg = json!({ "jsonrpc": "2.0", "id": format!("adapter-tools-{page}"), "method": "tools/list", "params": params });
            let resp = self.send(&msg, &[], &tx).await.ok()?;
            all.extend(resp["result"]["tools"].as_array()?.iter().cloned());
            match resp["result"].get("nextCursor") {
                Some(c) if !c.is_null() => cursor = Some(c.clone()),
                _ => return Some(all),
            }
        }
        Some(all)
    }

    pub async fn notify(&self, msg: Value) {
        if let Err(e) = self.post(&msg, &[]).send().await {
            eprintln!("通知後端 {} 失敗：{}", self.display_url(), e.without_url());
        }
    }
}

/// 讀 SSE：通知轉給 client，遇到回應就結束。
async fn read_sse(resp: reqwest::Response, events: &mpsc::UnboundedSender<Value>) -> Result<Value, String> {
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| format!("後端串流中斷：{}", e.without_url()))?;
        buf.push_str(&String::from_utf8_lossy(&chunk).replace("\r\n", "\n"));
        while let Some(pos) = buf.find("\n\n") {
            let block: String = buf.drain(..pos + 2).collect();
            if let Some(msg) = parse_sse_block(&block) {
                if is_response(&msg) {
                    return Ok(msg);
                }
                let _ = events.send(msg);
            }
        }
    }
    Err("後端串流在回應前結束".into())
}

/// 一個 SSE 事件區塊：把 `data:` 行接起來解析成 JSON；註解行（`:` 開頭）與其他欄位略過。
pub fn parse_sse_block(block: &str) -> Option<Value> {
    let data: Vec<&str> = block
        .lines()
        .filter_map(|l| l.strip_prefix("data:"))
        .map(|d| d.strip_prefix(' ').unwrap_or(d))
        .collect();
    if data.is_empty() {
        return None;
    }
    serde_json::from_str(&data.join("\n")).ok()
}

#[cfg(test)]
mod tests;
