//! stdio 後端：一個後端一個子行程，多個請求以 JSON-RPC `id` 多工。
//!
//! 多個 client 可能用相同的 `id`，所以送進行程前把 `id`（以及 `_meta.progressToken`）
//! 改寫成內部唯一值，回應時還原。行程在第一次請求時才啟動；結束了就在下一次請求重新啟動；
//! 閒置超過 `idle_secs` 會先關 stdin 讓它自行結束，等不到再強制結束。

use crate::domain::protocol::{is_response, rpc_error, ERR_BACKEND, META_PROTOCOL_VERSION, VERSION};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{mpsc, oneshot};

/// 單一請求等待上限。
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(900);
/// 關掉 stdin 後，等行程自行結束的時間。
const EXIT_GRACE: Duration = Duration::from_secs(5);

enum Out {
    Line(String),
    Close,
}

struct Pending {
    events: mpsc::UnboundedSender<Value>,
    done: oneshot::Sender<Value>,
    orig_token: Option<Value>,
}

struct Proc {
    tx: mpsc::UnboundedSender<Out>,
    pending: Mutex<HashMap<String, Pending>>,
    last_used: Mutex<Instant>,
    alive: AtomicBool,
    child: tokio::sync::Mutex<Child>,
}

impl Proc {
    fn touch(&self) {
        *self.last_used.lock().unwrap() = Instant::now();
    }

    fn send(&self, msg: &Value) -> bool {
        self.tx.send(Out::Line(msg.to_string())).is_ok()
    }

    /// 先關 stdin（規格建議的正常結束方式），等不到再強制結束。
    async fn stop(&self) {
        self.alive.store(false, Ordering::SeqCst);
        let _ = self.tx.send(Out::Close);
        let mut child = self.child.lock().await;
        if tokio::time::timeout(EXIT_GRACE, child.wait()).await.is_err() {
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
    }
}

pub struct StdioBackend {
    name: String,
    command: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    env: HashMap<String, String>,
    idle_secs: u64,
    proc: tokio::sync::Mutex<Option<Arc<Proc>>>,
    next_id: AtomicU64,
}

/// 請求進行中被丟棄（client 斷線或取消）時，通知行程取消這個請求。
struct CancelGuard {
    proc: Arc<Proc>,
    key: String,
    armed: bool,
}

impl Drop for CancelGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.proc.pending.lock().unwrap().remove(&self.key);
        self.proc.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": { "requestId": self.key, "_meta": { META_PROTOCOL_VERSION: VERSION } }
        }));
    }
}

impl StdioBackend {
    pub fn new(
        name: String,
        command: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        env: HashMap<String, String>,
        idle_secs: u64,
    ) -> Self {
        Self { name, command, args, cwd, env, idle_secs, proc: tokio::sync::Mutex::new(None), next_id: AtomicU64::new(1) }
    }

    async fn ensure_proc(&self) -> Result<Arc<Proc>, String> {
        let mut slot = self.proc.lock().await;
        if let Some(p) = slot.as_ref() {
            if p.alive.load(Ordering::SeqCst) {
                return Ok(p.clone());
            }
        }
        let mut cmd = Command::new(&self.command);
        cmd.args(&self.args)
            .envs(&self.env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        if let Some(cwd) = &self.cwd {
            cmd.current_dir(cwd);
        }
        let mut child = cmd.spawn().map_err(|e| format!("無法啟動後端 '{}'：{e}", self.name))?;
        let mut stdin = child.stdin.take().ok_or("無法取得後端 stdin")?;
        let stdout = child.stdout.take().ok_or("無法取得後端 stdout")?;
        let (tx, mut rx) = mpsc::unbounded_channel::<Out>();
        let proc = Arc::new(Proc {
            tx,
            pending: Mutex::new(HashMap::new()),
            last_used: Mutex::new(Instant::now()),
            alive: AtomicBool::new(true),
            child: tokio::sync::Mutex::new(child),
        });

        // 寫入：一行一個訊息。
        tokio::spawn(async move {
            while let Some(out) = rx.recv().await {
                match out {
                    Out::Line(line) => {
                        if stdin.write_all(line.as_bytes()).await.is_err()
                            || stdin.write_all(b"\n").await.is_err()
                            || stdin.flush().await.is_err()
                        {
                            break;
                        }
                    }
                    Out::Close => break,
                }
            }
        });

        // 讀取：回應交給對應的請求，進度通知轉給請求的 client。
        let reader_proc = proc.clone();
        let name = self.name.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    eprintln!("[{name}] 忽略不是 JSON 的輸出");
                    continue;
                };
                route_message(&reader_proc, msg);
            }
            // 行程結束：丟掉所有等待中的請求（它們會收到「後端已結束」）。
            reader_proc.alive.store(false, Ordering::SeqCst);
            reader_proc.pending.lock().unwrap().clear();
        });

        if self.idle_secs > 0 {
            let idle = Duration::from_secs(self.idle_secs);
            let weak = Arc::downgrade(&proc);
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(idle.min(Duration::from_secs(30))).await;
                    let Some(p) = weak.upgrade() else { return };
                    if !p.alive.load(Ordering::SeqCst) {
                        return;
                    }
                    let quiet = p.pending.lock().unwrap().is_empty() && p.last_used.lock().unwrap().elapsed() >= idle;
                    if quiet {
                        p.stop().await;
                        return;
                    }
                }
            });
        }

        *slot = Some(proc.clone());
        Ok(proc)
    }

    pub async fn request(&self, mut msg: Value, events: mpsc::UnboundedSender<Value>) -> Value {
        let orig_id = msg["id"].clone();
        let proc = match self.ensure_proc().await {
            Ok(p) => p,
            Err(e) => return rpc_error(&orig_id, ERR_BACKEND, &e),
        };
        let key = format!("a{}", self.next_id.fetch_add(1, Ordering::Relaxed));
        msg["id"] = json!(key);
        let orig_token = match msg.pointer_mut("/params/_meta/progressToken") {
            Some(t) => Some(std::mem::replace(t, json!(key))),
            None => None,
        };
        let (done_tx, done_rx) = oneshot::channel();
        proc.pending.lock().unwrap().insert(key.clone(), Pending { events, done: done_tx, orig_token });
        proc.touch();
        let mut guard = CancelGuard { proc: proc.clone(), key, armed: true };
        if !proc.send(&msg) {
            guard.armed = false;
            return rpc_error(&orig_id, ERR_BACKEND, "後端行程已結束");
        }
        let result = tokio::time::timeout(REQUEST_TIMEOUT, done_rx).await;
        proc.touch();
        match result {
            Ok(Ok(mut resp)) => {
                guard.armed = false;
                resp["id"] = orig_id;
                resp
            }
            Ok(Err(_)) => {
                guard.armed = false;
                rpc_error(&orig_id, ERR_BACKEND, "後端行程在回應前結束了")
            }
            Err(_) => rpc_error(&orig_id, ERR_BACKEND, "後端沒有在時限內回應"),
        }
    }

    pub async fn notify(&self, msg: Value) {
        if let Ok(proc) = self.ensure_proc().await {
            proc.touch();
            proc.send(&msg);
        }
    }

    pub async fn shutdown(&self) {
        let proc = self.proc.lock().await.take();
        if let Some(p) = proc {
            p.stop().await;
        }
    }
}

fn route_message(proc: &Proc, msg: Value) {
    if is_response(&msg) {
        let Some(key) = msg["id"].as_str() else { return };
        if let Some(p) = proc.pending.lock().unwrap().remove(key) {
            let _ = p.done.send(msg);
        }
        return;
    }
    if msg["method"] == "notifications/progress" {
        let Some(token) = msg["params"]["progressToken"].as_str() else { return };
        let pending = proc.pending.lock().unwrap();
        if let Some(p) = pending.get(token) {
            let mut note = msg.clone();
            if let Some(orig) = &p.orig_token {
                note["params"]["progressToken"] = orig.clone();
            }
            let _ = p.events.send(note);
        }
    }
}

#[cfg(test)]
mod tests;
