# mcp-adapter 設計文件

> 狀態：決策完成、已驗證，進入實作。取代舊版 `mcp-hub`，以「翻寫」方式重新實作，不沿用舊程式碼直接修改。

## 1. 定位

本地的 MCP 協定轉換與託管工具。**不負責聚合**，每個後端 MCP server 維持獨立；聚合只在 mcp-gateway 進行。

## 2. 職責

| # | 職責 | 說明 |
|---|---|---|
| 1 | 入口 | 提供 stdio MCP 與 http MCP 入口 |
| 2 | 驗證 | http 入口僅支援 token（`Authorization: Bearer`） |
| 3 | 後端 | 支援 stdio MCP 與 http MCP 後端 |
| 4 | 協定轉換 | stdio 後端可經 http 入口存取；http 後端可經 stdio 入口存取 |
| 5 | 多後端託管 | 一個程序託管多個後端，各自獨立、不合併工具清單 |
| 6 | 運行環境 | 本地機器，隨時啟動與關閉 |

不在職責內：聚合、工具改名／命名空間、OAuth、雲端如何連到本機（Tunnel 等）。

## 3. 與舊版 mcp-hub 的差異

| 項目 | mcp-hub（舊） | mcp-adapter（新） |
|---|---|---|
| 聚合 | 所有 server 工具串接成一份清單，名稱衝突就拒絕啟動 | 不聚合，每個後端獨立，訊息原樣轉送 |
| http 入口 | 單一 `POST /mcp` | 每個後端一個路徑：`POST /mcp/<name>` |
| stdio 入口 | 聚合所有 server | `mcp-adapter stdio <name>`，只對應一個後端 |
| 模式切換 | `MCP_MODE=http|stdio` | 子命令 `http` / `stdio <name>` |
| 協定 | http 入口 `2026-07-28`；stdio 側與 http 上游走 `2025-06-18` 握手 | 全面只講 `2026-07-28`，不實作 initialize 與 session |
| stdio 後端 | 行程池（`pool` 六個欄位） | 每個後端一個行程，以 JSON-RPC `id` 多工；只保留 `idle_secs` |
| 某個 server 啟動失敗 | 整個 hub 不啟動 | 只影響該後端，該路徑回錯誤 |
| 預設監聽位址 | `0.0.0.0` | `127.0.0.1` |

## 4. 已決策

1. **協定只保留 `2026-07-28`**：client 與後端皆已支援。收到其他版本回 `-32022`（UnsupportedProtocolVersion），不提供舊版相容層。
2. **入口用子命令**：`mcp-adapter http` 啟動 http 入口並託管所有後端；`mcp-adapter stdio <name>` 啟動只對應一個後端的 stdio 入口。
3. **後端失敗隔離**：後端在第一次被呼叫時才啟動；啟動失敗或行程結束只讓該後端的請求回錯誤，下一次請求重新啟動。
4. **stdio 後端每個一個行程**：規格允許同一個 stdio 行程同時處理多個請求（以 `id` 對應），所以不需要行程池。設定只保留 `idle_secs`（預設 600，`0` 為不回收）。
5. **`/healthz` 只回報程序存活**：各後端是否可用，由 mcp-gateway 對每個路徑探測（`tools/list`）。
6. **改設定需要重啟**。
7. **只支援「一個請求、一個回應」的方法**：`server/discover`、`tools/list`、`tools/call` 等原樣轉送；長連線的 `subscriptions/listen` 不支援，回 `-32601`。

## 5. 驗證紀錄

對照 MCP `2026-07-28` 規格（transports、stdio、Streamable HTTP）檢查上述決策，結果與調整如下：

| 檢查項目 | 結論 |
|---|---|
| stdio 是否需要初始化 | 不需要。規格無握手，協定版本放在每個請求的 `_meta`，行程啟動即可用。 |
| 一個 stdio 行程能否同時處理多個請求 | 可以，以 `id` 對應回應。據此把舊版行程池簡化為每個後端一個行程（決策 4）。 |
| 多個 http client 共用一個 stdio 行程時 `id` 會撞號 | 會。adapter 轉送前把 `id` 與 `_meta.progressToken` 改寫成內部唯一值，回應時還原。 |
| 取消 | stdio 用 `notifications/cancelled`；http 以關閉回應串流表示取消。http 入口的 client 斷線時，adapter 對 stdio 後端送 `notifications/cancelled`；stdio 入口收到取消時，對 http 後端直接中斷該請求。 |
| server 主動送 request | 規格已禁止（改用 MRTR 的 `InputRequiredResult`），adapter 不需要處理反向請求，結果原樣轉送即可。 |
| http 入口的標頭驗證 | 必須檢查 `MCP-Protocol-Version`（且與 `_meta` 一致）、`Mcp-Method`、`Mcp-Name`（含 Base64 哨兵格式），不一致回 400 + `-32020`。 |
| `Mcp-Param-*`（`x-mcp-header`） | stdio 入口轉成 http 後端時，adapter 是 HTTP client，必須依工具的 `inputSchema` 補上 `Mcp-Param-*`。adapter 會記住該後端最近一次的 `tools/list` 結果，沒有時先自行抓一次。http 入口轉 stdio 後端時，stdio 沒有標頭層，不需處理。 |
| `Origin` 驗證 | 規格要求驗證，帶了不合法的 `Origin` 必須回 403。adapter 不服務瀏覽器，**有帶 `Origin` 一律回 403**。 |
| 監聽位址 | 規格建議本機只綁 `127.0.0.1`，據此把預設從 `0.0.0.0` 改為 `127.0.0.1`。 |
| SSE 回應 | client 的 `Accept` 含 `text/event-stream` 時以 SSE 回應：先轉送與該請求相關的 `notifications/progress`，最後送回應並關閉；每 15 秒送註解行當心跳，並加 `X-Accel-Buffering: no`，避免 Cloudflare 等代理因閒置而切斷。 |
| GET / DELETE | 回 405。 |

驗證後沒有需要推翻的決策。

## 6. 技術選型（沿用舊版）

- Rust 2021，單一 binary
- tokio、axum 0.7、serde／serde_json、reqwest 0.12（rustls-tls、stream）、base64、subtle、chrono、futures-util、tokio-stream
- release profile：`opt-level = "s"`、`strip = true`
- 測試：`cargo test`、`cargo clippy --all-targets`；測試放在各模組的 `<module>/tests.rs`

## 7. 程式結構

```
src/
  main.rs              進入點：解析子命令、讀設定、啟動入口
  api/
    http.rs            axum router：POST /mcp/<name>、/healthz；Origin、驗證、標頭檢查、JSON/SSE 回應
    stdio.rs           stdio 入口（stdin/stdout，換行分隔 JSON）
    auth.rs            Bearer token 常數時間比對
    access_log.rs      每請求一行 JSON log（沿用舊格式）
  service/
    backend.rs         統一的後端介面（request / notify）
    registry.rs        後端名稱 → 後端
  domain/
    protocol.rs        協定常數、錯誤碼、標頭編解碼、x-mcp-header 取值
  infra/
    config.rs          環境變數與設定檔
    stdio_backend.rs   stdio 子行程：id 改寫、多工、取消、閒置回收、自動重啟
    http_backend.rs    http 後端：標頭組裝、JSON/SSE 解析
```

## 8. 設定

設定檔 `adapter.json`（路徑由 `MCP_ADAPTER_CONFIG` 指定，預設為執行檔旁的 `adapter.json`）：

```json
{
  "servers": {
    "github": { "command": "/usr/local/bin/github-mcp", "args": ["stdio"], "idle_secs": 600 },
    "docs":   { "type": "http", "url": "https://example.com/mcp", "headers": { "Authorization": "Bearer xxx" } }
  }
}
```

- stdio 後端：`command`（必填）、`args`、`cwd`、`env`、`idle_secs`
- http 後端：`type: "http"`、`url`（必填）、`headers`
- `type` 可省略：有 `command` 就是 stdio，只有 `url` 就是 http；未知欄位會報錯
- server 名稱即為 http 路徑，限制為 `[a-z0-9-]`、1～32 字元，與 mcp-gateway 的後端名稱規則一致

| 環境變數 | 預設 | 說明 |
|---|---|---|
| `MCP_ADAPTER_CONFIG` | 執行檔旁的 `adapter.json` | 設定檔路徑 |
| `MCP_AUTH_TOKEN` | http 入口必填 | Bearer token，至少 24 字元；與 mcp-gateway 後端設定的 token 相同 |
| `MCP_BIND` / `MCP_PORT` | `127.0.0.1` / `8765` | http 入口監聽位址與埠 |

## 9. 已知限制

- 不支援 `subscriptions/listen`。
- 與請求相關的通知只轉送 `notifications/progress`；`notifications/message` 等其他通知不轉送。
- http 入口不驗證 `Mcp-Param-*` 標頭（後端為 stdio 時不會用到這些標頭）。
- http 後端不跟隨重新導向，也不處理需要 OAuth 的遠端；固定的 token 放在 `headers`。
