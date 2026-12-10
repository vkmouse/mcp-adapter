//! stdio 入口：`mcp-adapter stdio <name>`，把 stdin/stdout 上的訊息轉給單一後端。
//!
//! 每個請求各自一個 task，回應與進度通知寫回 stdout（一行一個）。
//! 收到 `notifications/cancelled` 就中止對應的 task，後端那邊隨之取消。
//! stdin 關閉時結束（規格建議的正常結束方式）。

use crate::domain::protocol::{
    body_version, rpc_error, unsupported_version, ERR_INVALID_REQUEST, ERR_METHOD_NOT_FOUND, ERR_PARSE,
    UNSUPPORTED_METHODS, VERSION,
};
use crate::service::backend::Backend;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::AbortHandle;

/// 檢查一個 stdio 請求；回 `Some(錯誤回應)` 表示不轉送。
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

    let inflight: Arc<Mutex<HashMap<String, AbortHandle>>> = Arc::default();
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        if line.trim().is_empty() {
            continue;
        }
        let msg: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(_) => {
                let _ = out_tx.send(rpc_error(&Value::Null, ERR_PARSE, "Parse error"));
                continue;
            }
        };
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            continue; // client 不應送回應；忽略。
        };
        let Some(id) = msg.get("id").cloned() else {
            if method == "notifications/cancelled" {
                let key = msg["params"]["requestId"].to_string();
                if let Some(h) = inflight.lock().unwrap().remove(&key) {
                    h.abort();
                }
            } else {
                let b = backend.clone();
                tokio::spawn(async move { b.notify(msg).await });
            }
            continue;
        };
        if let Some(err) = precheck(&msg) {
            let _ = out_tx.send(err);
            continue;
        }

        let key = id.to_string();
        let b = backend.clone();
        let out = out_tx.clone();
        let registry = inflight.clone();
        let done_key = key.clone();
        let task = tokio::spawn(async move {
            let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<Value>();
            let call = b.request(msg, ev_tx);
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
            registry.lock().unwrap().remove(&done_key);
        });
        inflight.lock().unwrap().insert(key, task.abort_handle());
    }

    for (_, h) in inflight.lock().unwrap().drain() {
        h.abort();
    }
    drop(out_tx);
    let _ = writer.await;
    backend.shutdown().await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::protocol::{ERR_UNSUPPORTED_VERSION, META_PROTOCOL_VERSION};
    use serde_json::json;

    #[test]
    fn requests_need_the_current_version_in_meta() {
        let ok = json!({ "id": 1, "method": "tools/list", "params": { "_meta": { META_PROTOCOL_VERSION: VERSION } } });
        assert!(precheck(&ok).is_none());
        let old = json!({ "id": 1, "method": "tools/list", "params": { "_meta": { META_PROTOCOL_VERSION: "2025-06-18" } } });
        assert_eq!(precheck(&old).unwrap()["error"]["code"], ERR_UNSUPPORTED_VERSION);
        let none = json!({ "id": 1, "method": "initialize", "params": {} });
        assert_eq!(precheck(&none).unwrap()["error"]["code"], ERR_INVALID_REQUEST);
    }

    #[test]
    fn subscriptions_are_not_supported() {
        let m = json!({ "id": 1, "method": "subscriptions/listen", "params": { "_meta": { META_PROTOCOL_VERSION: VERSION } } });
        assert_eq!(precheck(&m).unwrap()["error"]["code"], ERR_METHOD_NOT_FOUND);
    }
}
