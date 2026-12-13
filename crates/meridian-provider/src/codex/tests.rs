use super::*;

#[test]
fn decisions_map_to_each_codex_reply_family() {
    let params = json!({});
    let cases = [
        (
            Reply::Decision,
            PermissionDecision::AcceptAlways,
            json!({"decision":"acceptForSession"}),
        ),
        (
            Reply::Decision,
            PermissionDecision::Cancel,
            json!({"decision":"cancel"}),
        ),
        (
            Reply::Review,
            PermissionDecision::Accept,
            json!({"decision":"approved"}),
        ),
        (
            Reply::Review,
            PermissionDecision::Decline,
            json!({"decision":"denied"}),
        ),
    ];
    for (reply, decision, expected) in cases {
        assert_eq!(reply.response(&decision, &params), expected);
    }
}

#[test]
fn permission_grants_echo_the_request_and_declines_grant_nothing() {
    let params = json!({"permissions":{"network":{"enabled":true}}});
    assert_eq!(
        Reply::Permissions.response(&PermissionDecision::AcceptForSession, &params),
        json!({"permissions":{"network":{"enabled":true}},"scope":"session"})
    );
    assert_eq!(
        Reply::Permissions.response(&PermissionDecision::Decline, &params),
        json!({"permissions":{}})
    );
}

#[test]
fn elicitations_accept_only_with_complete_defaults() {
    let filled = json!({"mode":"form","requestedSchema":{
        "type":"object","required":["confirm"],
        "properties":{"confirm":{"type":"boolean","default":true}}
    }});
    assert_eq!(
        Reply::Elicitation.response(&PermissionDecision::Accept, &filled),
        json!({"action":"accept","content":{"confirm":true}})
    );
    let needs_input = json!({"mode":"form","requestedSchema":{
        "type":"object","required":["name"],"properties":{"name":{"type":"string"}}
    }});
    assert_eq!(
        Reply::Elicitation.response(&PermissionDecision::Accept, &needs_input),
        json!({"action":"decline"})
    );
}

#[test]
fn output_truncation_respects_char_boundaries() {
    let text = "é".repeat(10);
    assert!(tail(&text, 5).ends_with("éé"));
    assert!(head(&text, 5).starts_with("éé"));
    assert_eq!(title_case("imageGeneration"), "Image generation");
}
