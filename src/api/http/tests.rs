use super::*;
use crate::domain::protocol::{ERR_UNSUPPORTED_VERSION, META_PROTOCOL_VERSION};

fn headers(pairs: &[(&'static str, &str)]) -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in pairs {
        h.insert(*k, v.parse().unwrap());
    }
    h
}

fn call(name: &str, version: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": {}, "_meta": { META_PROTOCOL_VERSION: version } } })
}

#[test]
fn matching_headers_pass_including_base64_names() {
    let h = headers(&[("mcp-protocol-version", VERSION), ("mcp-method", "tools/call"), ("mcp-name", "=?base64?5aSp5rCj?=")]);
    assert!(validate_headers(&h, &call("天氣", VERSION)).is_ok());
}

#[test]
fn missing_or_mismatched_headers_are_400_header_mismatch() {
    let msg = call("echo", VERSION);
    for h in [
        headers(&[("mcp-method", "tools/call"), ("mcp-name", "echo")]),
        headers(&[("mcp-protocol-version", VERSION), ("mcp-name", "echo")]),
        headers(&[("mcp-protocol-version", VERSION), ("mcp-method", "tools/list"), ("mcp-name", "echo")]),
        headers(&[("mcp-protocol-version", VERSION), ("mcp-method", "tools/call")]),
        headers(&[("mcp-protocol-version", VERSION), ("mcp-method", "tools/call"), ("mcp-name", "other")]),
    ] {
        let (status, err) = validate_headers(&h, &msg).unwrap_err();
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert_eq!(err["error"]["code"], ERR_HEADER_MISMATCH);
    }
}

#[test]
fn other_versions_are_unsupported_and_body_must_agree() {
    let h = headers(&[("mcp-protocol-version", "2025-06-18"), ("mcp-method", "tools/call"), ("mcp-name", "echo")]);
    let (_, err) = validate_headers(&h, &call("echo", "2025-06-18")).unwrap_err();
    assert_eq!(err["error"]["code"], ERR_UNSUPPORTED_VERSION);

    let h = headers(&[("mcp-protocol-version", VERSION), ("mcp-method", "tools/call"), ("mcp-name", "echo")]);
    let (_, err) = validate_headers(&h, &call("echo", "2025-06-18")).unwrap_err();
    assert_eq!(err["error"]["code"], ERR_HEADER_MISMATCH);
}
