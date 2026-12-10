"""測試用的 2026-07-28 stdio MCP server。

- tools/list：回一個帶 x-mcp-header 的工具
- tools/call：先送一個 notifications/progress（若請求有 progressToken），再回 echo 結果
- tools/call 名稱為 "exit"：直接結束行程（模擬後端當掉）
- 收到 notifications/cancelled：把 requestId 記在下一個回應的 cancelled 欄位
"""
import json
import sys

cancelled = []
for line in sys.stdin:
    msg = json.loads(line)
    method = msg.get("method")
    if "id" not in msg:
        if method == "notifications/cancelled":
            cancelled.append(msg["params"]["requestId"])
        continue
    params = msg.get("params", {})
    if method == "tools/list":
        result = {"tools": [{"name": "echo", "inputSchema": {"type": "object", "properties": {
            "region": {"type": "string", "x-mcp-header": "Region"}}}}]}
    elif method == "tools/call" and params.get("name") == "exit":
        sys.exit(0)
    else:
        token = params.get("_meta", {}).get("progressToken")
        if token is not None:
            note = {"jsonrpc": "2.0", "method": "notifications/progress",
                    "params": {"progressToken": token, "progress": 1}}
            sys.stdout.write(json.dumps(note) + "\n")
        result = {"echo": params.get("arguments"), "seenId": msg["id"], "cancelled": cancelled}
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": msg["id"], "result": result}) + "\n")
    sys.stdout.flush()
