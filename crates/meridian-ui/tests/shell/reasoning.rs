use super::support::shell_with_thread;
use super::transcript::markdown_item;
use super::{harness, steps};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::ThreadState;
use meridian_provider::{ModelOption, ReasoningEffortOption};
use meridian_ui::client::{ClientCommand, ClientUpdate};

#[test]
fn choosing_advertised_reasoning_applies_the_opaque_effort_id() {
    let (mut shell, _, thread) = shell_with_thread("Effort thread");
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok(vec![ModelOption {
            id: "test-model".to_owned(),
            name: "Test model".to_owned(),
            reasoning_efforts: vec![ReasoningEffortOption {
                name: Some("Deep thinking".to_owned()),
                id: "deep".to_owned(),
                description: "Agent-supplied reasoning choice".to_owned(),
            }],
            is_default: true,
            ..Default::default()
        }]),
    });
    let mut harness = harness(shell);

    harness.get_by_label("Default model").click();
    steps(&mut harness, 8);
    harness.get_by_label("Effort").click();
    steps(&mut harness, 8);
    harness.get_by_label("Deep thinking").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::UpdateThread(input)
                if input.thread_id == thread.id
                    && input.model_selection.as_ref().is_some_and(|selection| {
                        selection.options.get("effort").and_then(|value| value.as_str()) == Some("deep")
                    })
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn compact_thread_keeps_tool_details_and_composer_controls_inside_the_window() {
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};

    let (mut shell, _, mut thread) = shell_with_thread("Narrow tool timeline");
    let provider = "Provider name ".repeat(10);
    let model_name = "Long model name ".repeat(10);
    let effort = "Extended reasoning effort ".repeat(10);
    shell.model.providers[0].display_name = provider.clone();
    thread.model_selection.model = Some("model".to_owned());
    thread
        .model_selection
        .options
        .insert("effort".to_owned(), serde_json::json!("high"));
    shell.model.threads[0] = thread.clone();
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: "replay".to_owned(),
        result: Ok(vec![ModelOption {
            id: "model".to_owned(),
            name: model_name.clone(),
            reasoning_efforts: vec![ReasoningEffortOption {
                id: "high".to_owned(),
                name: Some(effort.clone()),
                ..Default::default()
            }],
            ..Default::default()
        }]),
    });

    let command = format!("cargo test -- {}", "long-argument-".repeat(30));
    let tool = TurnItem {
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Failed,
        title: Some(command.clone()),
        payload: Some(serde_json::json!({"kind": "execute", "exitCode": 101, "durationMs": 1200})),
        ..markdown_item(&thread, 1, "Test executable returned an error")
    };
    shell.model.clear_thread_selection();
    shell.model.select_thread(thread.id.clone());
    shell.apply(ClientUpdate::ThreadState {
        load_id: 2,
        thread_id: thread.id.clone(),
        state: Box::new(ThreadState {
            thread: Some(thread),
            turn_items: vec![tool],
            ..Default::default()
        }),
    });
    let mut harness = Harness::builder()
        .with_size(egui::vec2(860.0, 560.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    let tool_label = format!("Command: {command}");

    let in_window = |node: egui_kittest::Node<'_>| {
        let rect = node.accesskit_node().bounding_box().unwrap();
        assert!(
            rect.x0 >= 268.0 && rect.x1 <= 860.0 && rect.y0 >= 0.0 && rect.y1 <= 560.0,
            "{rect:?}"
        );
    };
    let button = harness.get_by_role_and_label(Role::Button, &model_name);
    assert_eq!(
        button.accesskit_node().value(),
        Some(format!("{provider} · {effort}"))
    );
    for label in [
        &model_name,
        &"Auto".to_owned(),
        &"Send".to_owned(),
        &tool_label,
    ] {
        in_window(harness.get_by_role_and_label(Role::Button, label));
    }
    let (text, clip) = harness
        .output()
        .shapes
        .iter()
        .find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.job.text == command => {
                Some((text, shape.clip_rect))
            }
            _ => None,
        })
        .expect("the collapsed card draws the command");
    assert!(text.galley.elided);
    assert!(
        clip.contains_rect(text.visual_bounding_rect()),
        "the summary glyphs must be fully visible"
    );
    harness.get_by_label("Exit 101");
    assert!(
        harness
            .query_by_label("Test executable returned an error")
            .is_none()
    );
    harness
        .get_by_role_and_label(Role::Button, &tool_label)
        .click();
    harness.run();
    let header = harness
        .get_by_role_and_label(Role::Button, &tool_label)
        .accesskit_node()
        .bounding_box()
        .unwrap();
    let details = harness
        .get_by_label("Test executable returned an error")
        .accesskit_node()
        .bounding_box()
        .unwrap();
    assert!(
        details.y0 >= header.y1 + 4.0,
        "details overlap the tool header"
    );
    in_window(harness.get_by_role_and_label(Role::Button, "Send"));

    harness
        .get_by_role_and_label(Role::Button, &tool_label)
        .click();
    harness.run();
    assert!(
        harness
            .query_by_label("Test executable returned an error")
            .is_none()
    );
}
