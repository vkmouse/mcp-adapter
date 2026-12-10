use super::*;

#[test]
fn type_is_inferred_from_command_or_url() {
    let got = parse_servers(r#"{"servers":{
        "b-http":{"url":"https://example.com/mcp","headers":{"Authorization":"Bearer x"}},
        "a-cli":{"command":"server","args":["--x"]}
    }}"#).unwrap();
    assert_eq!(got[0].0, "a-cli");
    assert!(matches!(&got[0].1, ServerSpec::Stdio { idle_secs: 600, .. }));
    assert!(matches!(&got[1].1, ServerSpec::Http { .. }));
}

#[test]
fn names_must_be_lowercase_path_safe() {
    for bad in ["GitHub", "a_b", "a__b", "", "a.b"] {
        let text = format!(r#"{{"servers":{{"{bad}":{{"command":"x"}}}}}}"#);
        assert!(parse_servers(&text).is_err(), "{bad} should be rejected");
    }
    assert!(valid_name("github-2"));
    assert!(!valid_name(&"a".repeat(33)));
}

#[test]
fn unknown_and_mixed_fields_are_rejected() {
    assert!(parse_servers(r#"{"servers":{"a":{"command":"x","pool":{}}}}"#).is_err());
    assert!(parse_servers(r#"{"servers":{"a":{"command":"x","url":"https://e"}}}"#).is_err());
    assert!(parse_servers(r#"{"servers":{"a":{"url":"https://e","idle_secs":1}}}"#).is_err());
    assert!(parse_servers(r#"{"servers":{"a":{"type":"sse","url":"https://e"}}}"#).is_err());
}

#[test]
fn reserved_headers_are_rejected() {
    assert!(parse_servers(r#"{"servers":{"a":{"url":"https://e","headers":{"Mcp-Method":"x"}}}}"#).is_err());
    assert!(parse_servers(r#"{"servers":{"a":{"url":"https://e","headers":{"mcp-param-x":"x"}}}}"#).is_err());
}

#[test]
fn empty_server_list_is_an_error() {
    assert!(parse_servers(r#"{"servers":{}}"#).is_err());
}
