//! 環境變數與設定檔（adapter.json）。

use serde::Deserialize;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

pub const MIN_TOKEN_LEN: usize = 24;
const DEFAULT_IDLE_SECS: u64 = 600;

/// 一個後端的設定。
#[derive(Debug, Clone, PartialEq)]
pub enum ServerSpec {
    Stdio {
        command: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
        env: HashMap<String, String>,
        /// 閒置多久後結束行程；0 為不回收。
        idle_secs: u64,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawServer {
    #[serde(rename = "type")]
    kind: Option<String>,
    command: Option<String>,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    env: HashMap<String, String>,
    idle_secs: Option<u64>,
    url: Option<String>,
    #[serde(default)]
    headers: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawFile {
    servers: BTreeMap<String, RawServer>,
}

/// adapter 自己設定的標頭，不能寫在 http 後端的 `headers` 裡。
const RESERVED_HEADERS: &[&str] = &["accept", "content-type", "mcp-protocol-version", "mcp-method", "mcp-name"];

/// 後端名稱即為 http 路徑，也是 mcp-gateway 的命名空間前綴：`[a-z0-9-]`、1～32 字元。
pub fn valid_name(name: &str) -> bool {
    (1..=32).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// 解析設定檔內容，依名稱排序回傳。
pub fn parse_servers(text: &str) -> Result<Vec<(String, ServerSpec)>, String> {
    let raw: RawFile = serde_json::from_str(text).map_err(|e| format!("設定檔格式錯誤：{e}"))?;
    if raw.servers.is_empty() {
        return Err("設定檔的 servers 是空的".into());
    }
    let mut out = Vec::new();
    for (name, s) in raw.servers {
        if !valid_name(&name) {
            return Err(format!("server 名稱 '{name}' 不合法：只能用 a-z、0-9、-，長度 1～32"));
        }
        out.push((name.clone(), to_spec(&name, s)?));
    }
    Ok(out)
}

fn to_spec(name: &str, s: RawServer) -> Result<ServerSpec, String> {
    let kind = match (s.kind.as_deref(), &s.command, &s.url) {
        (Some("stdio"), _, _) | (None, Some(_), None) => "stdio",
        (Some("http"), _, _) | (None, None, Some(_)) => "http",
        (Some(other), _, _) => return Err(format!("server '{name}'：不支援的 type '{other}'")),
        (None, Some(_), Some(_)) => return Err(format!("server '{name}'：command 與 url 不能同時設定")),
        (None, None, None) => return Err(format!("server '{name}'：需要 command 或 url")),
    };
    if kind == "stdio" {
        let command = s.command.filter(|c| !c.trim().is_empty())
            .ok_or_else(|| format!("server '{name}'：stdio 需要 command"))?;
        if s.url.is_some() || !s.headers.is_empty() {
            return Err(format!("server '{name}'：stdio 不能設定 url 或 headers"));
        }
        return Ok(ServerSpec::Stdio {
            command,
            args: s.args,
            cwd: s.cwd,
            env: s.env,
            idle_secs: s.idle_secs.unwrap_or(DEFAULT_IDLE_SECS),
        });
    }
    let url = s.url.ok_or_else(|| format!("server '{name}'：http 需要 url"))?;
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return Err(format!("server '{name}'：url 必須是 http:// 或 https://"));
    }
    if s.command.is_some() || !s.args.is_empty() || s.cwd.is_some() || !s.env.is_empty() || s.idle_secs.is_some() {
        return Err(format!("server '{name}'：http 不能設定 command、args、cwd、env、idle_secs"));
    }
    if let Some(bad) = s.headers.keys().find(|k| RESERVED_HEADERS.contains(&k.to_ascii_lowercase().as_str()) || k.to_ascii_lowercase().starts_with("mcp-param-")) {
        return Err(format!("server '{name}'：headers 不能包含 '{bad}'，這由 adapter 自己設定"));
    }
    Ok(ServerSpec::Http { url, headers: s.headers.into_iter().collect() })
}

/// 設定檔路徑：`MCP_ADAPTER_CONFIG`，沒設就用執行檔旁的 adapter.json。
pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("MCP_ADAPTER_CONFIG") {
        if !p.trim().is_empty() {
            return PathBuf::from(p);
        }
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_default()
        .join("adapter.json")
}

pub fn load_servers(path: &Path) -> Result<Vec<(String, ServerSpec)>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("讀不到設定檔 {}：{e}", path.display()))?;
    parse_servers(&text)
}

/// http 入口的設定。
#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub bind: String,
    pub port: u16,
    pub token: String,
}

pub fn load_http_config() -> Result<HttpConfig, String> {
    let token = std::env::var("MCP_AUTH_TOKEN").unwrap_or_default().trim().to_string();
    if token.len() < MIN_TOKEN_LEN {
        return Err(format!("MCP_AUTH_TOKEN 未設定或太短（至少 {MIN_TOKEN_LEN} 字元）"));
    }
    let bind = std::env::var("MCP_BIND").ok().filter(|s| !s.trim().is_empty()).unwrap_or_else(|| "127.0.0.1".into());
    let port = match std::env::var("MCP_PORT") {
        Ok(p) if !p.trim().is_empty() => p.trim().parse().map_err(|_| format!("MCP_PORT 不合法：{p}"))?,
        _ => 8765,
    };
    Ok(HttpConfig { bind, port, token })
}

#[cfg(test)]
mod tests;
