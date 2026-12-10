# mcp-adapter

本機的 MCP 協定轉換與託管工具：讓 stdio MCP server 可以用 http 呼叫，反過來也可以。

- 每個後端各自獨立，不合併工具清單、不改名（聚合在 mcp-gateway 做）
- 後端與 http 入口只支援 MCP `2026-07-28`；stdio 入口另外接受舊版的 `initialize` 握手，讓 Claude Desktop 可以直接使用
- 後端在第一次被呼叫時才啟動；某個後端失敗不影響其他後端

## 建置

```bash
cargo build --release   # target/release/mcp-adapter
```

在 Windows 上也可以執行 `build.bat`（用 `wslc` 容器交叉編譯出 `.exe`）。

## 設定

在執行檔旁放 `adapter.json`，或用 `MCP_ADAPTER_CONFIG` 指定路徑。內容可能含 token，不要進版控。

```json
{
  "servers": {
    "github": { "command": "/usr/local/bin/github-mcp", "args": ["stdio"] },
    "docs": { "type": "http", "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer xxx" } }
  }
}
```

| 類型 | 欄位 |
|---|---|
| stdio | `command`（必填）、`args`、`cwd`、`env`、`idle_secs`（閒置幾秒後結束行程，預設 600，`0` 不回收） |
| http | `url`（必填）、`headers` |

`type` 可省略；有未知欄位會報錯。server 名稱限 `a-z 0-9 -`、1～32 字元。改設定要重啟。

## 使用

### http 入口

```bash
MCP_AUTH_TOKEN=<至少 24 字元> mcp-adapter http
```

| 環境變數 | 預設 | 說明 |
|---|---|---|
| `MCP_AUTH_TOKEN` | 必填 | Bearer token |
| `MCP_BIND` | `127.0.0.1` | 監聽位址 |
| `MCP_PORT` | `8765` | 監聽埠 |

- 每個後端一個路徑：`POST /mcp/<name>`，帶 `Authorization: Bearer <token>`
- `GET /healthz` 只代表 adapter 程序活著
- 帶 `Origin` 標頭的請求一律回 403（不服務瀏覽器）

### stdio 入口

```bash
mcp-adapter stdio <name>
```

只對應一個後端，不需要 token。安全邊界是「誰能在本機啟動這個程序」。

client 可以用新版（每個請求帶 `_meta` 協定版本），也可以用舊版：先送 `initialize`，之後的請求不帶 `_meta`。
舊版時 `initialize` 與 `ping` 由 adapter 自己回應，其餘請求補上 `2026-07-28` 的 `_meta` 再轉給後端，所以後端仍然只需要支援新版。

#### 在 Claude Desktop 使用

`adapter.json`：

```json
{
  "servers": {
    "remote": { "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer replace-me" } }
  }
}
```

`claude_desktop_config.json`：

```json
{
  "mcpServers": {
    "remote": {
      "command": "C:\\tools\\mcp-adapter.exe",
      "args": ["stdio", "remote"],
      "env": { "MCP_ADAPTER_CONFIG": "C:\\tools\\adapter.json" }
    }
  }
}
```

`args` 的第二個值要和 `adapter.json` 裡的 server 名稱一致。改完設定要完全結束 Claude Desktop 再重開。

從舊版 mcp-hub 改過來時要注意：

- 不再用 `MCP_MODE=stdio`，改用參數 `stdio <name>`；沒帶參數會直接結束
- 設定檔是 `adapter.json` / `MCP_ADAPTER_CONFIG`，不再讀 `hub.json` / `MCP_HUB_CONFIG`
- 沒有 `pool` 欄位了，留著會因為未知欄位而無法啟動
- 遠端（http 後端）必須支援 `2026-07-28`

### 接到 mcp-gateway

gateway 在雲端，連不到本機的 `127.0.0.1`，要自行用 Cloudflare Tunnel 之類的方式對外。
之後在 gateway 管理介面新增後端：網址填 `https://<你的網域>/mcp/<name>`，Token 填 `MCP_AUTH_TOKEN`。

## 限制

- 不支援 `subscriptions/listen`
- 通知只轉送 `notifications/progress`
- http 後端不跟隨重新導向，也不處理 OAuth

## 開發

```bash
cargo test
cargo clippy --all-targets
```

設計決策見 [docs/design.md](docs/design.md)。
