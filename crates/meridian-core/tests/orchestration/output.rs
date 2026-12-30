use super::{apply, now, started_thread};
use meridian_core::domain::{ThreadState, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::{CommandId, RunId, ThreadId, TurnItemId};
use meridian_core::orchestration::{OrchestrationCommand, Orchestrator};
use serde_json::{Value, json};

const SHORTEST_DROPPED: usize = 1024;

fn record(text: Option<&str>, payload: Value) -> TurnItem {
    let (mut state, thread_id, run_id) = started_thread();
    let item_id = TurnItemId::new();
    update(&mut state, &thread_id, &run_id, &item_id, text, payload);
    state
        .turn_items
        .into_iter()
        .find(|item| item.id == item_id)
        .unwrap()
}

fn update(
    state: &mut ThreadState,
    thread_id: &ThreadId,
    run_id: &RunId,
    item_id: &TurnItemId,
    text: Option<&str>,
    payload: Value,
) {
    let command = OrchestrationCommand::ProviderTurnItemUpdate {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
        item_id: item_id.clone(),
        parent_item_id: None,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Completed,
        title: Some("Read files".to_owned()),
        text: text.map(str::to_owned),
        payload: Some(payload),
        append_text: false,
    };
    let decision = Orchestrator::decide(state, &command, now()).unwrap();
    apply(state, &decision);
}

fn text_block(text: &str) -> Value {
    json!({"type": "content", "content": {"type": "text", "text": text}})
}

#[test]
fn a_tool_call_keeps_one_copy_of_its_output() {
    let body = format!("    first line\n{}", "é".repeat(4_000));
    let text = format!("Output:\n{body}");
    let command = format!("cat {}", "a".repeat(2_000));
    let elsewhere = "b".repeat(2_000);
    let item = record(
        Some(&text),
        json!({
            "kind": "execute",
            "rawInput": {"command": command},
            "content": [
                text_block(&text),
                {"type": "diff", "path": "a.rs", "oldText": body, "newText": body},
                text_block(&elsewhere),
            ],
            "rawOutput": {"message": text, "output": body, "exitCode": 0},
        }),
    );

    assert_eq!(item.text.as_deref(), Some(text.as_str()));
    let payload = item.payload.unwrap();
    assert_eq!(payload["rawOutput"]["message"], Value::Null);
    assert_eq!(payload["rawOutput"]["output"], Value::Null);
    assert_eq!(payload["rawOutput"]["exitCode"], 0);
    assert_eq!(payload["content"][0]["content"]["text"], Value::Null);
    assert_eq!(payload["content"][0]["content"]["type"], "text");
    assert_eq!(payload["content"][1]["oldText"], body.as_str());
    assert_eq!(payload["content"][1]["newText"], body.as_str());
    assert_eq!(payload["content"][2]["content"]["text"], elsewhere.as_str());
    assert_eq!(payload["rawInput"]["command"], command.as_str());
    assert_eq!(payload["kind"], "execute");
}

#[test]
fn only_output_of_a_kilobyte_or_more_is_dropped() {
    for (length, dropped) in [
        (SHORTEST_DROPPED - 1, false),
        (SHORTEST_DROPPED, true),
        (SHORTEST_DROPPED + 1, true),
    ] {
        let text = "x".repeat(length);
        let item = record(Some(&text), json!({"rawOutput": text}));
        let kept = item.payload.unwrap()["rawOutput"] != Value::Null;
        assert_eq!(kept, !dropped, "{length} bytes");
    }
}

#[test]
fn output_is_kept_when_the_item_has_no_text_of_its_own() {
    let output = "x".repeat(4_000);
    let payload = json!({"rawOutput": {"output": output}, "content": [text_block(&output)]});
    assert_eq!(record(None, payload.clone()).payload, Some(payload.clone()));
    let unrelated = record(Some("Terminal output"), payload.clone());
    assert_eq!(unrelated.payload, Some(payload));
}

#[test]
fn a_later_update_is_trimmed_against_the_text_the_item_already_has() {
    let (mut state, thread_id, run_id) = started_thread();
    let item_id = TurnItemId::new();
    let text = "x".repeat(4_000);
    update(
        &mut state,
        &thread_id,
        &run_id,
        &item_id,
        Some(&text),
        json!({"status": "in_progress"}),
    );
    update(
        &mut state,
        &thread_id,
        &run_id,
        &item_id,
        None,
        json!({"status": "completed", "rawOutput": text}),
    );
    let item = state.turn_items.iter().find(|item| item.id == item_id);
    let item = item.unwrap();
    assert_eq!(item.text.as_deref(), Some(text.as_str()));
    assert_eq!(
        item.payload,
        Some(json!({"status": "completed", "rawOutput": null}))
    );
}

#[test]
fn trimming_an_already_trimmed_item_changes_nothing() {
    let text = "x".repeat(4_000);
    let mut item = record(
        Some(&text),
        json!({"rawOutput": {"log": text, "output": text}}),
    );
    assert_eq!(item.payload.as_ref().unwrap()["rawOutput"]["log"], text);
    assert_eq!(
        item.payload.as_ref().unwrap()["rawOutput"]["output"],
        Value::Null
    );
    let once = item.clone();
    item.shed_repeated_output();
    assert_eq!(item, once);
}

#[test]
fn streaming_and_non_tool_items_keep_their_payloads() {
    let text = "body".repeat(512);
    let payload = json!({"rawOutput": text, "content": [text_block(&text)]});
    let mut item = record(Some(&text), Value::Null);
    item.payload = Some(payload.clone());
    for (kind, status) in [
        (TurnItemKind::ToolCall, TurnItemStatus::Streaming),
        (TurnItemKind::ToolCall, TurnItemStatus::Pending),
        (TurnItemKind::PermissionRequest, TurnItemStatus::Completed),
    ] {
        item.kind = kind;
        item.status = status;
        item.shed_repeated_output();
        assert_eq!(item.payload.as_ref(), Some(&payload));
    }
}

#[test]
fn consecutive_output_blocks_are_matched_in_order_without_reusing_text() {
    let first = "a".repeat(1024);
    let next = "b".repeat(1024);
    let mut item = record(
        Some(&format!("{first}\n{next}")),
        json!({
            "content": [text_block(&first), text_block(&next), text_block(&first)]
        }),
    );
    let once = item.clone();
    item.shed_repeated_output();
    assert_eq!(item, once);
    let blocks = &item.payload.unwrap()["content"];
    assert_eq!(blocks[0]["content"]["text"], Value::Null);
    assert_eq!(blocks[1]["content"]["text"], Value::Null);
    assert_eq!(blocks[2], text_block(&first));
}
