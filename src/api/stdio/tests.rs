use super::*;
use crate::domain::protocol::ERR_UNSUPPORTED_VERSION;
use crate::infra::config::ServerSpec;

#[test]
fn requests_need_the_current_version_in_meta() {
    let ok = json!({ "id": 1, "method": "tools/list", "params": { "_meta": { META_PROTOCOL_VERSION: VERSION } } });
    assert!(precheck(&ok).is_none());
    let old = json!({ "id": 1, "method": "tools/list", "params": { "_meta": { META_PROTOCOL_VERSION: "2025-06-18" } } });
    assert_eq!(precheck(&old).unwrap()["error"]["code"], ERR_UNSUPPORTED_VERSION);
    let none = json!({ "id": 1, "method": "tools/list", "params": {} });
    assert_eq!(precheck(&none).unwrap()["error"]["code"], ERR_INVALID_REQUEST);
}

#[test]
fn subscriptions_are_not_supported() {
    let m = json!({ "id": 1, "method": "subscriptions/listen", "params": { "_meta": { META_PROTOCOL_VERSION: VERSION } } });
    assert_eq!(precheck(&m).unwrap()["error"]["code"], ERR_METHOD_NOT_FOUND);
}

#[test]
fn initialize_echoes_a_known_legacy_version_and_falls_back_otherwise() {
    let known = initialize_result(&json!({ "id": 0, "params": { "protocolVersion": "2025-11-25" } }));
    assert_eq!(known["id"], 0);
    assert_eq!(known["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(known["result"]["capabilities"]["tools"]["listChanged"], false);
    assert_eq!(known["result"]["serverInfo"]["name"], "mcp-adapter");

    let unknown = initialize_result(&json!({ "id": 0, "params": { "protocolVersion": "2099-01-01" } }));
    assert_eq!(unknown["result"]["protocolVersion"], LEGACY_FALLBACK);
}

#[test]
fn legacy_requests_get_modern_meta_and_keep_their_progress_token() {
    let info = json!({ "name": "claude-ai", "version": "1.0" });
    let up = upgrade_request(
        json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "x", "_meta": { "progressToken": 7 } } }),
        &info,
    );
    assert!(precheck(&up).is_none());
    assert_eq!(up["params"]["_meta"]["progressToken"], 7);
    assert_eq!(up["params"]["_meta"][META_CLIENT_INFO], info);

    let bare = upgrade_request(json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/list" }), &Value::Null);
    assert!(precheck(&bare).is_none());
}

fn mock_backend() -> Option<Backend> {
    let py = ["python3", "python"].into_iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok())?;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mock_server.py");
    let spec = ServerSpec::Stdio { command: py.into(), args: vec![script.into()], cwd: None, env: HashMap::new(), idle_secs: 0 };
    Some(Backend::from_spec("mock", spec))
}

/// 把一串 stdin 行餵給 serve，回傳寫出的所有訊息（serve 結束才回傳，所以也驗證了 EOF 時會等處理中的請求）。
async fn exchange(backend: Backend, lines: &[Value]) -> Vec<Value> {
    let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
    let (tx, mut rx) = mpsc::unbounded_channel();
    serve(backend.clone(), BufReader::new(input.as_bytes()), tx).await;
    backend.shutdown().await;
    let mut out = Vec::new();
    while let Ok(m) = rx.try_recv() {
        out.push(m);
    }
    out
}

fn by_id(out: &[Value], id: i64) -> &Value {
    out.iter().find(|m| m["id"] == id).unwrap_or_else(|| panic!("no response for id {id}: {out:?}"))
}

#[tokio::test]
async fn a_claude_desktop_style_session_works_end_to_end() {
    let Some(backend) = mock_backend() else { return };
    let out = exchange(
        backend,
        &[
            json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
                "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "claude-ai", "version": "1.0" } } }),
            json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }),
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": {} }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "echo", "arguments": { "a": 1 }, "_meta": { "progressToken": "p" } } }),
            json!({ "jsonrpc": "2.0", "id": 3, "method": "ping" }),
        ],
    )
    .await;

    assert_eq!(by_id(&out, 0)["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(by_id(&out, 1)["result"]["tools"][0]["name"], "echo");
    assert_eq!(by_id(&out, 2)["result"]["echo"]["a"], 1);
    assert_eq!(by_id(&out, 3)["result"], json!({}));
    assert!(out.iter().any(|m| m["method"] == "notifications/progress" && m["params"]["progressToken"] == "p"));
}

#[tokio::test]
async fn modern_clients_still_pass_through_and_pending_requests_finish_after_eof() {
    let Some(backend) = mock_backend() else { return };
    let meta = json!({ META_PROTOCOL_VERSION: VERSION });
    let out = exchange(
        backend,
        &[
            json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": { "_meta": meta } }),
            json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} }),
        ],
    )
    .await;

    assert_eq!(by_id(&out, 1)["result"]["tools"][0]["name"], "echo");
    assert_eq!(by_id(&out, 2)["error"]["code"], ERR_INVALID_REQUEST, "without initialize, a request still needs _meta");
}
