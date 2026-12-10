use super::*;

fn python() -> Option<String> {
    ["python3", "python"].iter().find(|p| std::process::Command::new(p).arg("--version").output().is_ok()).map(|s| s.to_string())
}

fn mock(idle_secs: u64) -> Option<StdioBackend> {
    let py = python()?;
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/mock_server.py");
    Some(StdioBackend::new("mock".into(), py, vec![script.into()], None, HashMap::new(), idle_secs))
}

fn call(id: Value, args: Value, token: Option<&str>) -> Value {
    let mut meta = json!({ META_PROTOCOL_VERSION: VERSION });
    if let Some(t) = token {
        meta["progressToken"] = json!(t);
    }
    json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": "echo", "arguments": args, "_meta": meta } })
}

#[tokio::test]
async fn same_ids_from_different_clients_get_their_own_answers() {
    let Some(b) = mock(0) else { return };
    let (tx, _rx) = mpsc::unbounded_channel();
    let (r1, r2) = tokio::join!(b.request(call(json!(1), json!({"n": 1}), None), tx.clone()), b.request(call(json!(1), json!({"n": 2}), None), tx));
    assert_eq!(r1["id"], 1);
    assert_eq!(r2["id"], 1);
    assert_eq!(r1["result"]["echo"]["n"], 1);
    assert_eq!(r2["result"]["echo"]["n"], 2);
    assert_ne!(r1["result"]["seenId"], r2["result"]["seenId"], "ids are rewritten before reaching the process");
    b.shutdown().await;
}

#[tokio::test]
async fn progress_is_routed_to_its_request_with_the_original_token() {
    let Some(b) = mock(0) else { return };
    let (tx, mut rx) = mpsc::unbounded_channel();
    let resp = b.request(call(json!("x"), json!({}), Some("tok-1")), tx).await;
    assert_eq!(resp["id"], "x");
    let note = rx.recv().await.unwrap();
    assert_eq!(note["params"]["progressToken"], "tok-1");
    b.shutdown().await;
}

#[tokio::test]
async fn a_crashed_process_fails_its_request_and_restarts_on_the_next() {
    let Some(b) = mock(0) else { return };
    let (tx, _rx) = mpsc::unbounded_channel();
    let mut crash = call(json!(7), json!({}), None);
    crash["params"]["name"] = json!("exit");
    let resp = b.request(crash, tx.clone()).await;
    assert_eq!(resp["id"], 7);
    assert_eq!(resp["error"]["code"], ERR_BACKEND);
    let ok = b.request(call(json!(8), json!({"again": true}), None), tx).await;
    assert_eq!(ok["result"]["echo"]["again"], true);
    b.shutdown().await;
}

#[tokio::test]
async fn dropping_a_request_sends_cancelled_with_the_internal_id() {
    let Some(b) = mock(0) else { return };
    let (tx, _rx) = mpsc::unbounded_channel();
    // 先跑一次，確定行程已啟動。
    b.request(call(json!(0), json!({}), None), tx.clone()).await;
    {
        let proc = b.ensure_proc().await.unwrap();
        let _guard = CancelGuard { proc, key: "a999".into(), armed: true };
    }
    let resp = b.request(call(json!(1), json!({}), None), tx).await;
    assert_eq!(resp["result"]["cancelled"], json!(["a999"]));
    b.shutdown().await;
}

#[tokio::test]
async fn a_missing_command_is_reported_as_a_backend_error() {
    let b = StdioBackend::new("nope".into(), "/definitely/not/here".into(), vec![], None, HashMap::new(), 0);
    let (tx, _rx) = mpsc::unbounded_channel();
    let resp = b.request(call(json!(1), json!({}), None), tx).await;
    assert_eq!(resp["error"]["code"], ERR_BACKEND);
}
