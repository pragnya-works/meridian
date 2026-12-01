use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, ProviderRequestKind, Run,
    RunStatus, RuntimeMode, RuntimeRequest, Thread, ThreadState,
};
use meridian_core::ids::{ProjectId, RunId, RuntimeRequestId, ThreadId};
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ReasoningEffortOption,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap()
}

fn project() -> Project {
    Project {
        id: ProjectId::new(),
        title: "Meridian".to_owned(),
        workspace_root: "/tmp/meridian".to_owned(),
        created_at: now(),
        updated_at: now(),
        archived_at: None,
    }
}

fn thread(project_id: &ProjectId, title: &str, provider: &str) -> Thread {
    Thread {
        id: ThreadId::new(),
        project_id: project_id.clone(),
        title: title.to_owned(),
        model_selection: ModelSelection {
            provider_instance_id: provider.to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: RuntimeMode::Auto,
        interaction_mode: InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        created_at: now(),
        updated_at: now(),
        archived_at: None,
        settled_at: None,
    }
}

fn provider(instance_id: &str, display_name: &str) -> ProviderDescriptor {
    ProviderDescriptor {
        instance_id: instance_id.to_owned(),
        display_name: display_name.to_owned(),
        driver: format!("{instance_id}-driver"),
        capabilities: ProviderCapabilities {
            model_selection: true,
            reasoning_effort: instance_id == "codex",
            ..ProviderCapabilities::default()
        },
    }
}

fn shell_with_thread(thread_title: &str) -> (Shell, Project, Thread) {
    let project = project();
    let thread = thread(&project.id, thread_title, "replay");
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project.clone()]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    shell.apply(ClientUpdate::Providers(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
    ]));
    shell.model.select_thread(thread.id.clone());
    let state = ThreadState {
        thread: Some(thread.clone()),
        ..ThreadState::default()
    };
    shell.apply(ClientUpdate::ThreadState {
        thread_id: thread.id.clone(),
        state: Box::new(state),
    });
    shell.take_commands();
    (shell, project, thread)
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_state(|ctx, shell| shell.ui(ctx), shell)
}

fn steps(harness: &mut Harness<'_, Shell>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

#[test]
fn clicking_send_dispatches_the_composer_message() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);

    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("fix the failing test");
    steps(&mut harness, 5);
    harness.get_by_label("Send").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SendMessage { thread_id, text, .. }
                if *thread_id == thread.id && text == "fix the failing test"
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn clicking_allow_resolves_the_pending_approval() {
    let (mut shell, _, thread) = shell_with_thread("Approval thread");
    let run_id = RunId::new();
    let request_id = RuntimeRequestId::new();
    let mut state = shell.model.thread.clone().unwrap();
    state.runs.push(Run {
        id: run_id.clone(),
        thread_id: thread.id.clone(),
        ordinal: 1,
        status: RunStatus::Waiting,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    });
    state.runtime_requests.push(RuntimeRequest {
        id: request_id.clone(),
        thread_id: thread.id.clone(),
        run_id: Some(run_id),
        kind: ProviderRequestKind::Command,
        prompt: "cargo test".to_owned(),
        payload: None,
        created_at: now(),
        resolved_at: None,
        decision: None,
    });
    shell.model.thread = Some(state);
    let mut harness = harness(shell);

    harness.get_by_label("Allow").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::ResolvePermission { thread_id: tid, request_id: rid, decision: PermissionDecision::Accept }
                if *tid == thread.id && *rid == request_id
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn switching_the_provider_updates_the_thread() {
    let (shell, _, thread) = shell_with_thread("Agent thread");
    let mut harness = harness(shell);

    harness.get_by_label("Replay (offline)").click();
    steps(&mut harness, 5);
    harness.get_by_label("Codex").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::UpdateThread(input)
                if input.thread_id == thread.id
                    && input.model_selection.as_ref().is_some_and(|selection| selection.provider_instance_id == "codex")
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn the_thread_menu_archives_the_thread() {
    let (shell, _, thread) = shell_with_thread("Archive me");
    let mut harness = harness(shell);

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Archive thread").click();
    steps(&mut harness, 5);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SetArchived { thread_id, archived: true } if *thread_id == thread.id
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn renaming_from_the_thread_menu_updates_the_title() {
    let (shell, _, thread) = shell_with_thread("Old name");
    let mut harness = harness(shell);

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Rename thread").click();
    steps(&mut harness, 5);
    let input = harness.get_by_role(Role::TextInput);
    input.click();
    harness.key_combination_modifiers(egui::Modifiers::COMMAND, &[egui::Key::A]);
    input.type_text("New name");
    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 8);

    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::UpdateThread(input)
                if input.thread_id == thread.id && input.title.as_deref() == Some("New name")
        )),
        "unexpected commands: {commands:?}"
    );
}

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

    harness.get_by_label("Reasoning").click();
    steps(&mut harness, 5);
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
fn model_menu_keeps_long_labels_inside_the_popup_and_searches_the_full_catalog() {
    let (mut shell, _, thread) = shell_with_thread("Model picker");
    let long_name = format!(
        "cloudflare-workers-ai/{}",
        "Extra long model name ".repeat(10)
    );
    let mut models = vec![ModelOption {
        id: "long-model".to_owned(),
        name: long_name.clone(),
        ..Default::default()
    }];
    models.extend((0..1000).map(|i| ModelOption {
        id: format!("provider/model-{i}"),
        name: format!("Catalog model {i}"),
        ..Default::default()
    }));
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok(models),
    });
    let mut harness = Harness::builder()
        .with_size(egui::vec2(860.0, 560.0))
        .build_state(|ctx, shell| shell.ui(ctx), shell);
    harness.get_by_label("Default model").click();
    harness.run();

    let (clip, text) = harness
        .output()
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            (text.galley.job.text == long_name).then_some((shape.clip_rect, text))
        })
        .expect("the long model name was drawn");
    assert!(text.galley.elided);
    assert!(text.visual_bounding_rect().right() <= clip.right());
    assert!(harness.query_by_label("Catalog model 999").is_none());

    let search = harness.get_by_role(Role::TextInput);
    search.click();
    search.type_text("PROVIDER/MODEL-999");
    harness.run();
    harness.get_by_label("Catalog model 999").click();
    harness.run();
    assert!(harness.query_by_role(Role::TextInput).is_none());
    assert!(harness.state_mut().take_commands().iter().any(|command| matches!(
        command,
        ClientCommand::UpdateThread(input)
            if input.thread_id == thread.id
                && input.model_selection.as_ref().and_then(|selection| selection.model.as_deref()) == Some("provider/model-999")
    )));

    let selection = ModelSelection {
        model: Some("long-model".to_owned()),
        ..thread.model_selection.clone()
    };
    let shell = harness.state_mut();
    shell.model.threads[0].model_selection = selection.clone();
    shell
        .model
        .thread
        .as_mut()
        .unwrap()
        .thread
        .as_mut()
        .unwrap()
        .model_selection = selection;
    harness.run();
    let button_text = harness
        .output()
        .shapes
        .iter()
        .find_map(|shape| {
            let egui::Shape::Text(text) = &shape.shape else {
                return None;
            };
            (text.galley.job.text == long_name).then_some(text)
        })
        .expect("selected model label was drawn");
    assert!(button_text.galley.elided);
    assert!(button_text.galley.size().x <= 133.0);
    assert!(
        harness
            .get_by_label("Send")
            .accesskit_node()
            .bounding_box()
            .unwrap()
            .x1
            <= 860.0
    );
}
