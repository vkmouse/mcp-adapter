//! 統一的後端介面：入口不需要知道後端是 stdio 還是 http。

use crate::infra::config::ServerSpec;
use crate::infra::http_backend::HttpBackend;
use crate::infra::stdio_backend::StdioBackend;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::mpsc;

#[derive(Clone)]
pub enum Backend {
    Stdio(Arc<StdioBackend>),
    Http(Arc<HttpBackend>),
}

impl Backend {
    pub fn from_spec(name: &str, spec: ServerSpec) -> Self {
        match spec {
            ServerSpec::Stdio { command, args, cwd, env, idle_secs } => {
                Backend::Stdio(Arc::new(StdioBackend::new(name.to_string(), command, args, cwd, env, idle_secs)))
            }
            ServerSpec::Http { url, headers } => Backend::Http(Arc::new(HttpBackend::new(url, headers))),
        }
    }

    /// 送出請求並等最後的回應；與這個請求相關的通知送到 `events`。
    /// 回應的 `id` 與送進來的相同。丟棄這個 future 等於取消請求。
    pub async fn request(&self, msg: Value, events: mpsc::UnboundedSender<Value>) -> Value {
        match self {
            Backend::Stdio(b) => b.request(msg, events).await,
            Backend::Http(b) => b.request(msg, events).await,
        }
    }

    pub async fn notify(&self, msg: Value) {
        match self {
            Backend::Stdio(b) => b.notify(msg).await,
            Backend::Http(b) => b.notify(msg).await,
        }
    }

    pub async fn shutdown(&self) {
        if let Backend::Stdio(b) = self {
            b.shutdown().await;
        }
    }
}
