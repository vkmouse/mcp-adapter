use super::*;

#[test]
fn sse_blocks_join_data_lines_and_skip_comments() {
    assert_eq!(parse_sse_block(": keep-alive\n\n"), None);
    let v = parse_sse_block("event: message\ndata: {\"jsonrpc\":\"2.0\",\ndata: \"id\":1,\"result\":{}}\n\n").unwrap();
    assert_eq!(v["id"], 1);
}

#[test]
fn display_url_hides_query_string() {
    let b = HttpBackend::new("https://example.com/mcp?key=secret".into(), vec![]);
    assert_eq!(b.display_url(), "https://example.com/mcp");
}

#[test]
fn only_a_complete_first_page_is_remembered() {
    let b = HttpBackend::new("https://example.com/mcp".into(), vec![]);
    let list = json!({ "method": "tools/list", "params": {} });
    b.remember_tools(&list, &json!({ "result": { "tools": [{ "name": "a" }], "nextCursor": "2" } }));
    assert!(b.tools.lock().unwrap().is_none());
    b.remember_tools(&list, &json!({ "result": { "tools": [{ "name": "a" }] } }));
    assert_eq!(b.tools.lock().unwrap().as_ref().unwrap().len(), 1);
}
