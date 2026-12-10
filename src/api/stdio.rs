//! stdio 入口：`mcp-adapter stdio <name>`，把 stdin/stdout 上的訊息轉給單一後端。
//!
//! 每個請求各自一個 task，回應與進度通知寫回 stdout（一行一個）。
//! 收到 `notifications/cancelled` 就中止對應的 task，後端那邊隨之取消。
//! stdin 關閉時不再接新請求，等處理中的請求都回應完才結束。
//!
//! 舊版 client 相容：Claude Desktop 等 stdio client 仍從 `initialize` 握手開始，
//! 而且之後的請求不帶 `_meta` 協定版本。這一層只在 stdio 入口：`initialize`、`ping`
//! 由 adapter 自己回應，之後的請求補上 `2026-07-28` 的 `_meta` 再轉送，
//! 所以後端與 http 入口仍然只講新版。

use crate::domain::protocol::{
    body_version, rpc_error, unsupported_version, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE,
    META_PROTOCOL_VERSION, UNSUPPORTED_METHODS, VERSION,
};
use crate::service::backend::Backend;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};

/// 舊版 client 的 `initialize` 可以協商的版本；不認得的就回最後一個（client 可再自行決定）。
const LEGACY_VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26"];
const LEGACY_FALLBACK: &str = "2025-06-18";
const META_CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const META_CLIENT_CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";

/// 檢查一個新版 stdio 請求；回 `Some(錯誤回應)` 表示不轉送。
pub fn precheck(msg: &Value) -> Option<Value> {
    let id = &msg["id"];
    match body_version(msg) {
        Some(VERSION) => {}
        Some(other) => return Some(unsupported_version(id, other)),
        None => return Some(rpc_error(id, ERR_INVALID_REQUEST, "Missing _meta io.modelcontextprotocol/protocolVersion")),
    }
    let method = msg["method"].as_str().unwrap_or("");
    if UNSUPPORTED_METHODS.contains(&method) {
        return Some(rpc_error(id, ERR_METHOD_NOT_FOUND, &format!("Method not found: {method}")));
    }
    None
}

/// 舊版 `initialize` 的回應：只宣告 tools。
pub fn initialize_result(msg: &Value) -> Value {
    let requested = msg["params"]["protocolVersion"].as_str().unwrap_or("");
    let version = if LEGACY_VERSIONS.contains(&requested) { requested } else { LEGACY_FALLBACK };
    json!({
        "jsonrpc": "2.0",
        "id": msg["id"],
        "result": {
            "protocolVersion": version,
            "capabilities": { "tools": { "listChanged": false } },
            "serverInfo": { "name": "mcp-adapter", "version": env!("CARGO_PKG_VERSION") }
        }
    })
}

/// 舊版 client 的請求補上新版需要的 `_meta`（保留原本 `_meta` 裡的 progressToken 等欄位）。
pub fn upgrade_request(mut msg: Value, client_info: &Value) -> Value {
    if !msg["params"].is_object() {
        msg["params"] = json!({});
    }
    if !msg["params"]["_meta"].is_object() {
        msg["params"]["_meta"] = json!({});
    }
    let meta = &mut msg["params"]["_meta"];
    meta[META_PROTOCOL_VERSION] = json!(VERSION);
    if !client_info.is_null() {
        meta[META_CLIENT_INFO] = client_info.clone();
    }
    meta[META_CLIENT_CAPABILITIES] = json!({});
    msg
}

/// 一個 stdio 連線的狀態。
struct Session {
    backend: Backend,
    out: mpsc::UnboundedSender<Value>,
    inflight: Arc<Mutex<HashMap<String, AbortHandle>>>,
    /// 收到舊版 `initialize` 後為 `Some(clientInfo)`，之後的請求都要補 `_meta`。
    legacy: Option<Value>,
}

impl Session {
    fn handle(&mut self, line: &str, tasks: &mut JoinSet<()>) {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => {
                let _ = self.out.send(rpc_error(&Value::Null, ERR_PARSE, "Parse error"));
                return;
            }
        };
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            return; // client 不應送回應；忽略。
        };
        let Some(id) = msg.get("id").cloned() else {
            self.notification(&method, msg);
            return;
        };

        // 舊版握手：自己回應，不轉送。
        if method == "initialize" && body_version(&msg).is_none() {
            self.legacy = Some(msg["params"]["clientInfo"].clone());
            let _ = self.out.send(initialize_result(&msg));
            return;
        }
        let msg = match &self.legacy {
            Some(client_info) if body_version(&msg).is_none() => {
                if method == "ping" {
                    let _ = self.out.send(json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                    return;
                }
                upgrade_request(msg, client_info)
            }
            _ => msg,
        };
        if let Some(err) = precheck(&msg) {
            let _ = self.out.send(err);
            return;
        }

        let key = id.to_string();
        let backend = self.backend.clone();
        let out = self.out.clone();
        let inflight = self.inflight.clone();
        let done_key = key.clone();
        let handle = tasks.spawn(async move {
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Value>();
            let call = backend.request(msg, ev_tx);
            tokio::pin!(call);
            let resp = loop {
                tokio::select! {
                    resp = &mut call => break resp,
                    Some(note) = ev_rx.recv() => { let _ = out.send(note); }
                }
            };
            while let Ok(note) = ev_rx.try_recv() {
                let _ = out.send(note);
            }
            let _ = out.send(resp);
            inflight.lock().unwrap().remove(&done_key);
        });
        self.inflight.lock().unwrap().insert(key, handle);
    }

    fn notification(&self, method: &str, msg: Value) {
        if method == "notifications/cancelled" {
            let key = msg["params"]["requestId"].to_string();
            if let Some(h) = self.inflight.lock().unwrap().remove(&key) {
                h.abort();
            }
            return;
        }
        // 舊版 client 的通知（notifications/initialized 等）屬於舊版握手，不轉給只講新版的後端。
        if self.legacy.is_some() {
            return;
        }
        let backend = self.backend.clone();
        tokio::spawn(async move { backend.notify(msg).await });
    }
}

/// 從 `input` 讀訊息、把要寫出的訊息送到 `out`；`input` 結束後等處理中的請求完成才回傳。
pub async fn serve<R: AsyncBufRead + Unpin>(backend: Backend, input: R, out: mpsc::UnboundedSender<Value>) {
    let mut session = Session { backend, out, inflight: Arc::default(), legacy: None };
    let mut tasks = JoinSet::new();
    let mut lines = input.lines();
    loop {
        tokio::select! {
            line = lines.next_line() => match line {
                Ok(Some(line)) if line.trim().is_empty() => {}
                Ok(Some(line)) => session.handle(&line, &mut tasks),
                _ => break,
            },
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
        }
    }
    while tasks.join_next().await.is_some() {}
}

pub async fn run(backend: Backend) {
    // 所有輸出經由一個 task 寫出，確保一行一個訊息不會交錯。
    let (out_tx, mut out_rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(msg) = out_rx.recv().await {
            let line = format!("{msg}\n");
            if stdout.write_all(line.as_bytes()).await.is_err() || stdout.flush().await.is_err() {
                break;
            }
        }
    });

    serve(backend.clone(), BufReader::new(tokio::io::stdin()), out_tx).await;
    let _ = writer.await;
    backend.shutdown().await;
}

#[cfg(test)]
mod tests;
