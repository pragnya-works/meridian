use super::permissions::{Asking, grant_key, inside};
use super::*;
use meridian_core::domain::{ProviderRequestKind, RuntimeMode};
use std::os::unix::fs::symlink;

fn grok() -> Grok {
    Grok::detect(&json!({ "_meta": { "grokShell": true } })).expect("Grok is detected")
}

fn chunk(prompt: &str, text: &str) -> AcpClientEvent {
    AcpClientEvent::Notification {
        method: "session/update".to_owned(),
        params: json!({
            "sessionId": "parent",
            "_meta": { "promptId": prompt },
            "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } },
        }),
        received_at: std::time::Instant::now(),
        seq: 1,
    }
}

fn call(input: Value) -> Value {
    json!({ "toolCall": { "title": "write", "rawInput": input } })
}

#[test]
fn only_grok_build_is_detected() {
    assert!(Grok::detect(&json!({})).is_none());
    assert!(Grok::detect(&json!({ "_meta": { "grokShell": false } })).is_none());
    assert!(Grok::detect(&json!({ "_meta": { "grokShell": "true" } })).is_none());
    assert!(!grok().closes_sessions);
    let closes = json!({
        "_meta": { "grokShell": true },
        "agentCapabilities": { "sessionCapabilities": { "close": {} } },
    });
    assert!(Grok::detect(&closes).expect("detected").closes_sessions);
}

#[test]
fn only_the_preset_launch_demands_grok_build() {
    let preset: Vec<String> = PRESET_ARGS.map(str::to_owned).to_vec();
    assert!(is_preset_launch("/opt/homebrew/bin/grok", &preset));
    assert!(!is_preset_launch("/opt/homebrew/bin/grok-wrapper", &preset));
    assert!(!is_preset_launch("/opt/homebrew/bin/grok", &preset[..2]));
    assert!(!is_preset_launch(
        "/opt/homebrew/bin/grok",
        &["acp".to_owned()]
    ));
}

#[test]
fn every_session_is_opened_with_approvals_on_and_its_own_files() {
    for base in [
        Value::Null,
        json!({ "claudeCode": { "emitRawSDKMessages": [] } }),
    ] {
        let meta = session_meta(base.clone());
        for key in ["yoloMode", "autoMode", "clientFsRead", "clientFsWrite"] {
            assert_eq!(meta[key], false, "{key}");
        }
        assert_eq!(meta["claudeCode"], base["claudeCode"]);
    }
}

#[test]
fn an_opened_session_gains_plan_mode_and_context_windows() {
    let grok = grok();
    let mut result = json!({ "sessionId": "s", "models": { "availableModels": [
        { "modelId": "big", "_meta": { "totalContextTokens": 500000 } },
        { "modelId": "bare" },
    ] } });
    grok.session_opened(&mut result);
    assert_eq!(result["modes"]["currentModeId"], "default");
    assert_eq!(result["modes"]["availableModes"][1]["id"], "plan");
    assert_eq!(grok.window(Some("big")), Some(500000));
    assert_eq!(grok.window(Some("bare")), None);
    assert_eq!(grok.window(None), None);
    let mut reported = json!({ "modes": { "currentModeId": "ask" } });
    grok.session_opened(&mut reported);
    assert_eq!(reported["modes"]["currentModeId"], "ask");
}

#[test]
fn session_grants_are_bounded() {
    let grok = grok();
    for index in 0..MAX_GRANTS + 10 {
        grok.grant(format!("command:{index}"));
    }
    assert!(!grok.granted("command:0"));
    assert!(!grok.granted("command:9"));
    assert!(grok.granted("command:10"));
    assert!(grok.granted(&format!("command:{}", MAX_GRANTS + 9)));
}

#[test]
fn late_replies_are_kept_only_from_wake_turns_and_stay_bounded() {
    let grok = grok();
    grok.keep_late(&chunk("task-completed-1", "before listening"));
    grok.listen();
    grok.keep_late(&chunk("user-prompt", "ordinary reply"));
    assert_eq!(grok.take_late(), None);
    grok.keep_late(&chunk("task-completed-1", "done "));
    grok.keep_late(&chunk("subagent-completed-2", "and done"));
    assert_eq!(grok.take_late().as_deref(), Some("done and done"));
    assert_eq!(grok.take_late(), None);
    for _ in 0..3 {
        grok.keep_late(&chunk(
            "monitor-completed-3",
            &"é".repeat(MAX_LATE_BYTES / 2),
        ));
    }
    let late = grok.take_late().expect("kept");
    assert!(late.len() <= MAX_LATE_BYTES, "{}", late.len());
    assert!(late.chars().all(|character| character == 'é'));
}

#[test]
fn grants_name_the_exact_command_or_tool_input_and_never_edits() {
    let command = call(json!({ "command": "rm -rf build" }));
    assert_eq!(
        grant_key(&ProviderRequestKind::Command, &command).as_deref(),
        Some("command:rm -rf build")
    );
    assert_eq!(grant_key(&ProviderRequestKind::FileChange, &command), None);
    let tool = call(json!({ "id": 1 }));
    assert_eq!(
        grant_key(&ProviderRequestKind::Permission, &tool).as_deref(),
        Some("tool:write:{\"id\":1}")
    );
}

#[tokio::test]
async fn the_workspace_boundary_resolves_links_and_parents() {
    let root = tempfile::tempdir().expect("tempdir");
    let workspace = root.path().join("work space é");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(workspace.join("src")).expect("workspace");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(workspace.join("src/a.rs"), "a").expect("file");
    symlink(&outside, workspace.join("escape")).expect("link");
    symlink(outside.join("missing"), workspace.join("dangling")).expect("link");
    let existing = workspace.join("src/a.rs");
    let existing = existing.to_str().expect("utf-8");
    assert!(inside(&workspace, &[existing]).await);
    assert!(inside(&workspace, &["src/new/file.rs"]).await);
    for path in [
        "escape/stolen",
        "dangling",
        "dangling/child",
        "../outside/x",
        "new/../../outside/x",
        "/etc/hosts",
    ] {
        assert!(!inside(&workspace, &[path]).await, "{path}");
    }
    assert!(!inside(&workspace, &[existing, "/etc/hosts"]).await);
    assert!(!inside(&workspace, &[]).await);
}

#[tokio::test]
async fn approvals_follow_the_access_mode_plan_mode_and_grants() {
    let grok = grok();
    let root = tempfile::tempdir().expect("tempdir");
    let inside_edit = call(json!({ "file_path": root.path().join("a").to_str() }));
    let outside_edit = call(json!({ "file_path": "/etc/hosts" }));
    let command = call(json!({ "command": "echo x > y" }));
    let ask =
        async |mode: RuntimeMode, planning: bool, kind: ProviderRequestKind, params: &Value| {
            grok.approves(Asking {
                mode: &mode,
                planning,
                kind: &kind,
                params,
                workspace: root.path(),
            })
            .await
        };
    use ProviderRequestKind::{Command, FileChange, FileRead};
    use RuntimeMode::{ApprovalRequired, Auto, AutoAcceptEdits, FullAccess};
    assert!(!ask(ApprovalRequired, false, Command, &command).await);
    assert!(!ask(ApprovalRequired, false, FileChange, &inside_edit).await);
    assert!(ask(ApprovalRequired, false, FileRead, &inside_edit).await);
    assert!(ask(AutoAcceptEdits, false, FileChange, &inside_edit).await);
    assert!(!ask(AutoAcceptEdits, false, FileChange, &outside_edit).await);
    assert!(!ask(AutoAcceptEdits, false, Command, &command).await);
    assert!(ask(FullAccess, false, FileChange, &outside_edit).await);
    assert!(ask(Auto, false, Command, &command).await);
    assert!(!ask(FullAccess, true, Command, &command).await);
    assert!(!ask(FullAccess, true, FileChange, &inside_edit).await);
    assert!(ask(FullAccess, true, FileRead, &inside_edit).await);
    grok.grant("command:echo x > y".to_owned());
    assert!(ask(ApprovalRequired, false, Command, &command).await);
    assert!(!ask(ApprovalRequired, true, Command, &command).await);
}
