//! mcp-adapter：本地 MCP 協定轉換與託管。
//!
//! - `mcp-adapter http`：http 入口，`POST /mcp/<name>` 轉送到各後端（需要 `MCP_AUTH_TOKEN`）
//! - `mcp-adapter stdio <name>`：stdio 入口，只對應一個後端（安全邊界是「誰能在本機啟動它」）
//!
//! 不聚合、不改名，訊息原樣轉送；協定只講 MCP `2026-07-28`。

mod api;
mod domain;
mod infra;
mod service;

use infra::config;
use service::registry::Registry;
use std::sync::Arc;

const USAGE: &str = "用法：
  mcp-adapter http           啟動 http 入口（POST /mcp/<name>）
  mcp-adapter stdio <name>   啟動只對應一個後端的 stdio 入口

環境變數：MCP_ADAPTER_CONFIG、MCP_AUTH_TOKEN（http 必填）、MCP_BIND、MCP_PORT";

fn fatal(msg: impl std::fmt::Display) -> ! {
    eprintln!("mcp-adapter: {msg}");
    std::process::exit(1);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mode = match args.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["http"] => Mode::Http,
        ["stdio", name] => Mode::Stdio(name.to_string()),
        ["-h"] | ["--help"] => {
            println!("{USAGE}");
            return;
        }
        _ => fatal(format!("參數不正確\n\n{USAGE}")),
    };

    let path = config::config_path();
    let servers = config::load_servers(&path).unwrap_or_else(|e| fatal(e));
    let rt = tokio::runtime::Runtime::new().unwrap_or_else(|e| fatal(e));
    rt.block_on(async move {
        match mode {
            Mode::Http => serve_http(servers).await,
            Mode::Stdio(name) => {
                let Some(spec) = servers.into_iter().find(|(n, _)| *n == name).map(|(_, s)| s) else {
                    fatal(format!("設定檔 {} 裡沒有名為 '{name}' 的 server", path.display()));
                };
                api::stdio::run(service::backend::Backend::from_spec(&name, spec)).await;
            }
        }
    });
}

enum Mode {
    Http,
    Stdio(String),
}

async fn serve_http(servers: Vec<(String, config::ServerSpec)>) {
    let cfg = config::load_http_config().unwrap_or_else(|e| fatal(e));
    let registry = Arc::new(Registry::new(servers));
    let addr = format!("{}:{}", cfg.bind, cfg.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap_or_else(|e| fatal(format!("無法監聽 {addr}：{e}")));
    eprintln!("mcp-adapter 監聽 http://{addr}/mcp/<name>，後端：{}", registry.names().join(", "));
    let app = api::http::router(api::http::AppState { registry: registry.clone(), token: Arc::new(cfg.token) });
    if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown_signal()).await {
        eprintln!("mcp-adapter: {e}");
    }
    registry.shutdown().await;
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let term = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let term = std::future::pending::<()>();
    tokio::select! { _ = ctrl_c => {}, _ = term => {} }
}
