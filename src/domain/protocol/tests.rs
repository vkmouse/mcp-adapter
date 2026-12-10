use super::*;

#[test]
fn plain_ascii_is_left_as_is_and_round_trips() {
    assert_eq!(encode_header_value("get_weather"), "get_weather");
    assert_eq!(decode_header_value("get_weather").unwrap(), "get_weather");
}

#[test]
fn non_ascii_padding_and_sentinel_lookalikes_are_base64_encoded() {
    assert_eq!(encode_header_value("Hello, 世界"), "=?base64?SGVsbG8sIOS4lueVjA==?=");
    assert_eq!(encode_header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
    assert_eq!(encode_header_value("=?base64?literal?="), "=?base64?PT9iYXNlNjQ/bGl0ZXJhbD89?=");
    assert_eq!(decode_header_value("=?base64?SGVsbG8sIOS4lueVjA==?=").unwrap(), "Hello, 世界");
}

#[test]
fn invalid_base64_does_not_decode() {
    assert!(decode_header_value("=?base64?***?=").is_none());
}

#[test]
fn param_headers_follow_properties_and_skip_missing_or_number_values() {
    let schema = json!({
        "type": "object",
        "properties": {
            "region": { "type": "string", "x-mcp-header": "Region" },
            "limit": { "type": "integer", "x-mcp-header": "Limit" },
            "ratio": { "type": "number", "x-mcp-header": "Ratio" },
            "opts": { "type": "object", "properties": {
                "dry": { "type": "boolean", "x-mcp-header": "Dry" }
            }},
            "absent": { "type": "string", "x-mcp-header": "Absent" }
        }
    });
    let args = json!({ "region": "us-west1", "limit": 5, "ratio": 0.5, "opts": { "dry": true } });
    let mut got = param_headers(&schema, &args);
    got.sort();
    assert_eq!(
        got,
        vec![
            ("Mcp-Param-Dry".to_string(), "true".to_string()),
            ("Mcp-Param-Limit".to_string(), "5".to_string()),
            ("Mcp-Param-Region".to_string(), "us-west1".to_string()),
        ]
    );
}

#[test]
fn responses_are_told_apart_from_requests_and_notifications() {
    assert!(is_response(&json!({ "jsonrpc": "2.0", "id": 1, "result": {} })));
    assert!(!is_response(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" })));
    assert!(!is_response(&json!({ "jsonrpc": "2.0", "method": "notifications/progress" })));
}
