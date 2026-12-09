use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui::epaint::{Shape, TextShape};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    InteractionMode, ModelSelection, PermissionDecision, Project, ProviderRequestKind, Run,
    RunStatus, RuntimeMode, RuntimeRequest, Thread, ThreadState, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use meridian_core::ids::{ProjectId, RunId, RuntimeRequestId, ThreadId, TurnItemId};
use meridian_provider::{
    ModelOption, ProviderCapabilities, ProviderDescriptor, ReasoningEffortOption,
};
use meridian_server::custom_models::{CustomReasoning, ModelProtocol, SavedCustomModel};
use meridian_ui::appearance::CustomTheme;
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
        title_state: Default::default(),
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
        queue_paused: false,
        settled_at: None,
        context_usage: None,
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
        load_id: 1,
        thread_id: thread.id.clone(),
        state: Box::new(state),
    });
    shell.take_commands();
    (shell, project, thread)
}

fn harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn steps(harness: &mut Harness<'_, Shell>, count: usize) {
    for _ in 0..count {
        harness.step();
    }
}

fn custom_theme(
    id: &str,
    name: &str,
    appearance: &meridian_ui::appearance::Appearance,
) -> CustomTheme {
    let meridian = appearance.theme(meridian_ui::theme::MERIDIAN.id);
    CustomTheme {
        id: id.into(),
        name: name.into(),
        light: meridian.seed(egui::Theme::Light),
        dark: meridian.seed(egui::Theme::Dark),
    }
}

fn markdown_item(thread: &Thread, ordinal: u32, text: impl Into<String>) -> TurnItem {
    TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: None,
        ordinal,
        kind: TurnItemKind::AssistantMessage,
        status: TurnItemStatus::Completed,
        title: None,
        text: Some(text.into()),
        payload: None,
        created_at: now(),
        updated_at: now(),
    }
}

fn painted_text<'a>(
    harness: &'a Harness<'_, Shell>,
) -> impl Iterator<Item = (&'a TextShape, egui::Rect)> + 'a {
    harness.output().shapes.iter().filter_map(|entry| {
        let Shape::Text(text) = &entry.shape else {
            return None;
        };
        Some((text, entry.clip_rect))
    })
}

#[test]
fn settings_theme_cards_use_stable_ids_when_names_repeat() {
    let mut appearance = meridian_ui::appearance::Appearance::default();
    let first = custom_theme("custom-1", "Mine", &appearance);
    appearance.save_custom(first);
    let second = custom_theme("custom-2", "Mine", &appearance);
    appearance.save_custom(second);
    let shell = Shell::default()
        .with_clock(now())
        .with_appearance(appearance);
    let mut harness = harness(shell);
    harness.ctx.options_mut(|opt| opt.warn_on_id_clash = true);

    harness
        .get_by_role_and_label(Role::Button, "Settings")
        .click();
    harness.run();

    let clashes: Vec<_> = painted_text(&harness)
        .map(|(text, _)| text.galley.job.text.as_str())
        .filter(|label| label.contains(" use of ") && label.contains(" ID "))
        .collect();
    assert!(clashes.is_empty(), "egui painted ID clashes: {clashes:?}");
}

#[test]
fn markdown_tables_do_not_share_widget_ids_between_timeline_items() {
    const TABLE: &str = "| Component | Status |\n| --- | --- |\n| Desktop | Ready |";
    let (mut shell, _, thread) = shell_with_thread("Markdown tables");
    let state = shell.model.thread.as_mut().unwrap();
    let first = markdown_item(&thread, 1, format!("## First reply\n\n{TABLE}\n\n{TABLE}"));
    let mut reply = markdown_item(&thread, 2, "");
    reply.status = TurnItemStatus::Streaming;
    state.turn_items = vec![first, reply];

    let mut harness = harness(shell);
    harness.set_size(egui::vec2(1280.0, 1040.0));
    harness.ctx.options_mut(|opt| opt.warn_on_id_clash = true);
    let check_frame = |harness: &Harness<'_, Shell>, expected_tables| {
        let labels = || painted_text(harness).map(|(text, _)| text.galley.job.text.as_str());
        let clashes: Vec<_> = labels()
            .filter(|label| label.contains(" use of ") && label.contains(" ID "))
            .collect();
        assert_eq!(
            labels().filter(|&label| label == "Component").count(),
            expected_tables,
            "every table header should be rendered"
        );
        assert!(clashes.is_empty(), "egui painted ID clashes: {clashes:?}");
    };
    harness.run();
    check_frame(&harness, 2);

    harness
        .state_mut()
        .model
        .thread
        .as_mut()
        .unwrap()
        .turn_items[1]
        .text = Some(format!("## Follow-up\n\n{TABLE}"));
    harness.run();
    check_frame(&harness, 3);

    let state = harness.state_mut().model.thread.as_mut().unwrap();
    let reply = &mut state.turn_items[1];
    reply.status = TurnItemStatus::Completed;
    reply.text = Some(format!("## Follow-up\n\n{TABLE}\n\nDone."));
    state.turn_items.push(TurnItem {
        kind: TurnItemKind::ProposedPlan,
        ..markdown_item(&thread, 3, TABLE)
    });
    harness.run();
    check_frame(&harness, 4);
}

#[test]
fn a_settled_thought_reads_as_thought_while_the_next_one_streams() {
    let (mut shell, _, thread) = shell_with_thread("Chained thoughts");
    let thought = |ordinal, status, seconds| TurnItem {
        kind: TurnItemKind::Reasoning,
        status,
        updated_at: now() + chrono::Duration::seconds(seconds),
        ..markdown_item(&thread, ordinal, "Weighing options")
    };
    shell.model.thread.as_mut().unwrap().turn_items = vec![
        thought(1, TurnItemStatus::Completed, 4),
        markdown_item(&thread, 2, "Here is what I found."),
        thought(3, TurnItemStatus::Streaming, 0),
    ];
    let mut harness = harness(shell);
    steps(&mut harness, 3);
    harness.get_by_role_and_label(Role::Button, "Thought for 4s");
    harness.get_by_role_and_label(Role::Button, "Thinking");
}

#[test]
fn an_opened_thought_renders_its_summary_as_markdown() {
    let (mut shell, _, thread) = shell_with_thread("Formatted thought");
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::Reasoning,
        status: TurnItemStatus::Completed,
        updated_at: now() + chrono::Duration::seconds(4),
        ..markdown_item(
            &thread,
            1,
            "**Refining the description**\n\nI should check `README.md` first.\n\n**Checking project status**",
        )
    }];
    let mut harness = harness(shell);
    steps(&mut harness, 3);
    assert!(harness.query_by_label("Refining the description").is_none());
    harness
        .get_by_role_and_label(Role::Button, "Thought for 4s")
        .click();
    steps(&mut harness, 3);
    harness.get_by_label("Refining the description");
    harness.get_by_label("Checking project status");
    harness.get_by_label("README.md");
    assert!(harness.query_by_label_contains("**").is_none());
    assert!(harness.query_by_label_contains("`").is_none());
}

/// Scroll areas keep scrolling, but no bar is painted or hit-tested.
fn assert_scroll_bars_hidden(harness: &Harness<'_, Shell>) {
    let bars: Vec<_> = harness.query_all_by_role(Role::ScrollBar).collect();
    assert!(!bars.is_empty(), "expected an overflowing scroll area");
    for bar in bars {
        let rect = bar.rect();
        assert!(
            rect.width() == 0.0 || rect.height() == 0.0,
            "scroll bar at {rect:?} takes space"
        );
    }
    let visible_bar = harness
        .output()
        .shapes
        .iter()
        .any(|entry| match &entry.shape {
            Shape::Rect(rect) => rect.fill.a() > 0 && rect.rect.area() == 0.0,
            _ => false,
        });
    assert!(!visible_bar, "a scroll bar was painted");
}

#[test]
fn tool_output_scrolls_without_a_scroll_bar() {
    let (mut shell, _, thread) = shell_with_thread("Narrow output");
    let output: String = (1..=60)
        .map(|line| format!("output line {line}\n"))
        .collect();
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some("git log -1".to_owned()),
        payload: Some(serde_json::json!({"kind": "execute", "exitCode": 0})),
        ..markdown_item(&thread, 1, output)
    }];
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Command: git log -1")
        .click();
    harness.run();
    assert_scroll_bars_hidden(&harness);

    let line_y = |harness: &Harness<'_, Shell>| {
        painted_text(harness)
            .find_map(|(text, _)| {
                let offset = text.galley.job.text.find("output line 1\n")?;
                let row = text.galley.job.text[..offset].matches('\n').count();
                Some(text.pos.y + text.galley.rows[row].min_y())
            })
            .expect("tool output")
    };
    let before = line_y(&harness);
    harness.event(egui::Event::PointerMoved(egui::pos2(640.0, before + 20.0)));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -120.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    harness.run();
    assert!(
        line_y(&harness) < before - 5.0,
        "the tool output did not scroll"
    );
    assert_scroll_bars_hidden(&harness);
}

#[test]
fn inspector_renders_markdown_with_a_raw_view_and_shows_images() {
    use meridian_ui::client::{DecodedImage, LoadedFile};

    let (mut shell, _, thread) = shell_with_thread("Inspect files");
    let read = |ordinal, path: &str| TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some(format!("Read {path}")),
        payload: Some(serde_json::json!({"kind": "read", "locations": [{"path": path}]})),
        ..markdown_item(&thread, ordinal, "")
    };
    shell.model.thread.as_mut().unwrap().turn_items = vec![
        read(1, "docs/RELEASE.md"),
        read(2, "/tmp/meridian-snap/crop-2.png"),
    ];
    let mut harness = harness(shell);
    harness.run();
    let open = |harness: &mut Harness<'_, Shell>, path: &str, file: LoadedFile| {
        harness
            .get_by_role_and_label(Role::Button, &format!("View file: {path}"))
            .click();
        harness.run();
        let commands = harness.state_mut().take_commands();
        assert!(
            commands.iter().any(|command| matches!(command,
                ClientCommand::LoadWorkspaceFile { path: requested, .. } if requested == path)),
            "{commands:?}"
        );
        harness.state_mut().apply(ClientUpdate::WorkspaceFile {
            thread_id: thread.id.clone(),
            path: path.to_owned(),
            result: Ok(file),
        });
        harness.run();
    };

    open(
        &mut harness,
        "docs/RELEASE.md",
        LoadedFile::Text {
            contents: "# Release notes\n\nShipped **today**.\n".into(),
            truncated: false,
        },
    );
    // Markdown opens rendered: the heading text, without its marker.
    harness.get_by_label("Release notes");
    assert!(harness.query_by_label("# Release notes").is_none());
    harness.get_by_role_and_label(Role::Button, "Raw").click();
    harness.run();
    harness.get_by_label("# Release notes");
    harness.get_by_label_contains("4 lines");
    harness
        .get_by_role_and_label(Role::Button, "Preview")
        .click();
    harness.run();
    harness.get_by_label("Release notes");
    harness.get_by_label("Close file viewer").click();
    harness.run();

    open(
        &mut harness,
        "/tmp/meridian-snap/crop-2.png",
        LoadedFile::Image {
            media_type: "image/png".into(),
            size: 2048,
            image: Ok(DecodedImage {
                pixels: std::sync::Arc::new(egui::ColorImage::new(
                    [40, 20],
                    vec![egui::Color32::RED; 800],
                )),
                size: [40, 20],
            }),
        },
    );
    harness.get_by_label_contains("PNG · 40 × 20 · 2.0 KiB");
    let image = harness.get_by_label("crop-2.png").rect();
    assert_eq!(
        image.size(),
        egui::vec2(40.0, 20.0),
        "natural size when it fits"
    );
    assert!(
        harness.query_by_label("Raw").is_none(),
        "only Markdown has a raw view"
    );
}

#[test]
fn markdown_tables_scroll_independently_as_the_timeline_changes() {
    let (mut shell, _, thread) = shell_with_thread("Wide Markdown tables");
    let wide_table = |name| {
        format!(
            "| {name} | {} | {name} end |\n| --- | --- | --- |\n| Row | Value | Done |",
            "A wide column ".repeat(14)
        )
    };
    let state = shell.model.thread.as_mut().unwrap();
    state.turn_items = vec![
        markdown_item(&thread, 1, wide_table("First table")),
        markdown_item(&thread, 2, wide_table("Second table")),
    ];
    state.turn_items[0].status = TurnItemStatus::Streaming;

    let mut harness = Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_max_steps(12)
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    let header_pos = |harness: &Harness<'_, Shell>, name| {
        painted_text(harness)
            .find_map(|(text, _)| (text.galley.job.text == name).then_some(text.pos))
            .unwrap_or_else(|| panic!("table header {name} is missing"))
    };
    let visible = |harness: &Harness<'_, Shell>, name| {
        painted_text(harness).any(|(text, clip)| {
            text.galley.job.text == name
                && clip.expand(1.0).contains_rect(text.visual_bounding_rect())
        })
    };
    let scroll = |harness: &mut Harness<'_, Shell>, pointer, delta| {
        harness.event(egui::Event::PointerMoved(pointer));
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(delta, 0.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: egui::Modifiers::NONE,
        });
        harness.run();
    };
    let first = header_pos(&harness, "First table");
    let second = header_pos(&harness, "Second table");
    assert!(!visible(&harness, "First table end"));
    scroll(&mut harness, first + egui::vec2(30.0, 5.0), -32.0);
    let scrolled = header_pos(&harness, "First table");
    assert!(scrolled.x < first.x - 5.0, "the first table did not scroll");
    assert_scroll_bars_hidden(&harness);
    assert_eq!(header_pos(&harness, "Second table"), second);

    let state = harness.state_mut().model.thread.as_mut().unwrap();
    state.turn_items[0]
        .text
        .as_mut()
        .unwrap()
        .push_str("\n| Another row | More details | Done |");
    state
        .turn_items
        .insert(0, markdown_item(&thread, 0, wide_table("Inserted table")));
    harness.run();
    assert_eq!(header_pos(&harness, "First table").x, scrolled.x);
    assert_eq!(header_pos(&harness, "Second table").x, second.x);
    assert_eq!(header_pos(&harness, "Inserted table").x, first.x);

    let first = header_pos(&harness, "First table");
    scroll(&mut harness, first + egui::vec2(100.0, 5.0), -2_000.0);
    assert!(visible(&harness, "First table end"));
    assert!(!visible(&harness, "Second table end"));
}

#[test]
fn rejected_project_keeps_the_existing_thread_and_the_entered_path() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);
    harness.get_by_label("Add").click();
    harness.run();
    harness
        .get_by_role(Role::TextInput)
        .type_text("/example/workspace");
    harness.run();
    harness.state_mut().take_commands();
    harness.get_by_label("Add project").click();
    harness.run();

    let commands = harness.state_mut().take_commands();
    let [ClientCommand::CreateProject { project_id, .. }] = commands.as_slice() else {
        panic!("expected a single project creation command, got {commands:?}");
    };
    harness.key_press(egui::Key::Enter);
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.state_mut().take_commands().is_empty());
    harness.get_by_label("Adding project…");
    assert_eq!(
        harness.state().model.selected_thread.as_ref(),
        Some(&thread.id)
    );

    harness
        .state_mut()
        .apply(ClientUpdate::ProjectCreationFailed {
            project_id: project_id.clone(),
            message: "Project storage is unavailable.".into(),
        });
    harness.run();
    harness.get_by_label("Couldn’t add project: Project storage is unavailable.");
    let editor = harness.get_by_role(Role::TextInput).accesskit_node();
    assert_eq!(editor.value().as_deref(), Some("/example/workspace"));
    assert!(editor.is_focused());
    harness.get_by_label("Close add project").click();
    harness.run();
    assert!(harness.query_by_role(Role::TextInput).is_none());
    assert_eq!(
        harness.state().model.selected_thread.as_ref(),
        Some(&thread.id)
    );
}

#[test]
fn custom_model_inputs_use_the_model_search_bar_style_and_submit() {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    let mut harness = harness(shell);
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::ListCustomModels]
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(vec![])));
    harness.run();
    harness.get_by_label("Add custom model").click_accesskit();
    harness.run();

    let name = harness.get_by_role_and_label(Role::TextInput, "Display name");
    assert!(name.accesskit_node().is_focused());
    harness.state_mut().take_commands();

    for (index, (label, value)) in [
        ("Display name", "Team Coder"),
        ("Custom ID", "team-coder"),
        ("Endpoint URL", "https://models.example/v1"),
        ("Upstream model ID", "vendor/model"),
    ]
    .into_iter()
    .enumerate()
    {
        if index > 0 {
            harness.key_press(egui::Key::Tab);
            harness.run();
        }
        let input = harness.get_by_role_and_label(Role::TextInput, label);
        assert!(input.accesskit_node().is_focused(), "{label}");
        let bounds = input.accesskit_node().bounding_box().unwrap();
        let input_rect = egui::Rect::from_min_max(
            egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
            egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
        );
        assert!(harness.output().shapes.iter().any(|shape| matches!(
            &shape.shape,
            egui::Shape::Rect(rect) if rect.fill == meridian_ui::theme::code()
                && rect.corner_radius == egui::CornerRadius::same(meridian_ui::theme::RADIUS)
                && rect.rect.contains_rect(input_rect)
                && input_rect.left() - rect.rect.left() >= 9.0
        )));
        input.type_text(value);
        harness.run();
        assert_eq!(
            harness
                .get_by_role_and_label(Role::TextInput, label)
                .accesskit_node()
                .value()
                .as_deref(),
            Some(value)
        );
    }

    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    assert!(matches!(
        harness.state_mut().take_commands().as_slice(),
        [ClientCommand::TestCustomModel(input)] if input.model == "vendor/model"
    ));
    harness.get_by_label("Testing…");
    harness.get_by_label("Save model").click_accesskit();
    harness.run();
    assert!(harness.state_mut().take_commands().is_empty());
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Err(
            "The endpoint rejected the API key.".into(),
        )));
    harness.run();
    harness.get_by_label("The endpoint rejected the API key.");
    harness.get_by_label("Test connection").click_accesskit();
    harness.run();
    harness.state_mut().take_commands();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelTested(Ok(())));
    harness.run();
    let success = "Connection works. The model answered the test request.";
    harness.get_by_label(success);
    harness
        .get_by_label("Anthropic compatible")
        .click_accesskit();
    harness.run();
    assert!(harness.query_by_label(success).is_none());

    harness
        .get_by_label("Reasoning (optional)")
        .click_accesskit();
    harness.run();
    for (label, text) in [
        ("Adaptive effort IDs", "high, max"),
        ("Thinking budgets (tokens)", "2048, 3072"),
    ] {
        harness
            .get_by_role_and_label(Role::TextInput, label)
            .focus();
        harness.run();
        harness
            .get_by_role_and_label(Role::TextInput, label)
            .type_text(text);
        harness.run();
    }

    harness.get_by_label("Save model").click_accesskit();
    harness.run();
    let commands: Vec<_> = harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter(|command| matches!(command, ClientCommand::AddCustomModel(_)))
        .collect();
    assert!(matches!(
        commands.as_slice(),
        [ClientCommand::AddCustomModel(input)]
            if input.name == "Team Coder" && input.id == "team-coder"
                && input.endpoint == "https://models.example/v1" && input.model == "vendor/model"
                && input.context_tokens == 32768 && input.output_tokens == 4096
                && input.api_key.is_empty()
                && input.reasoning.effort == ["high", "max"]
                && input.reasoning.budgets == [2048, 3072]
    ));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelAdded(Ok("team-coder".into())));
    harness.run();
    harness.get_by_label("Team Coder was saved. Select it in the agent picker.");
    harness.get_by_label("Done").click_accesskit();
    harness.run();
    assert!(harness.query_by_label("Add custom model").is_none());
}

#[test]
fn saved_custom_model_reasoning_can_be_edited_and_refreshes_the_composer() {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![project()]));
    shell.apply(ClientUpdate::Providers(vec![provider(
        "team-coder",
        "Team Coder",
    )]));
    shell.apply(ClientUpdate::Models {
        provider_instance_id: "team-coder".into(),
        model: None,
        result: Ok(vec![ModelOption {
            id: "meridian-gateway/model".into(),
            is_default: true,
            ..Default::default()
        }]),
    });
    let mut harness = harness(shell);
    harness.get_by_label("New thread").click();
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.run();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(vec![
            SavedCustomModel {
                id: "team-coder".into(),
                name: "Team Coder".into(),
                protocol: ModelProtocol::OpenAi,
                reasoning: CustomReasoning::default(),
            },
        ])));
    harness.run();
    harness
        .get_by_label("Edit reasoning for Team Coder")
        .click_accesskit();
    harness.run();
    assert!(harness.query_by_label("API key (optional)").is_none());
    assert!(harness.query_by_label("Test connection").is_none());
    harness.state_mut().take_commands();
    let field = "Reasoning effort IDs";
    harness
        .get_by_role_and_label(Role::TextInput, field)
        .type_text("vendor_deep");
    harness.run();
    harness.get_by_label("Save reasoning").click_accesskit();
    harness.run();
    assert!(matches!(harness.state_mut().take_commands().as_slice(),
        [ClientCommand::UpdateCustomReasoning(input)]
            if input.id == "team-coder" && input.reasoning.effort == ["vendor_deep"]));
    harness
        .state_mut()
        .apply(ClientUpdate::CustomReasoningSaved(Ok("team-coder".into())));
    harness.run();
    harness.get_by_label("Done").click_accesskit();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command,
        ClientCommand::LoadModels { provider_instance_id, model: None, .. }
            if provider_instance_id == "team-coder"))
    );
    harness.state_mut().apply(ClientUpdate::Models {
        provider_instance_id: "team-coder".into(),
        model: None,
        result: Ok(vec![ModelOption {
            id: "meridian-gateway/model".into(),
            is_default: true,
            reasoning_efforts: vec![ReasoningEffortOption {
                id: "vendor_deep".into(),
                name: Some("Vendor Deep".into()),
                ..Default::default()
            }],
            ..Default::default()
        }]),
    });
    harness.run();
    harness.get_by_label("Reasoning").click();
    steps(&mut harness, 5);
    harness.get_by_label("Vendor Deep");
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
fn shift_enter_inserts_a_newline_in_the_composer() {
    let (shell, _, thread) = shell_with_thread("Existing thread");
    let mut harness = harness(shell);

    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("first line");
    steps(&mut harness, 5);
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    steps(&mut harness, 5);
    harness
        .get_by_role(Role::MultilineTextInput)
        .type_text("second line");
    steps(&mut harness, 5);

    assert_eq!(
        harness.state().composer_text(),
        Some("first line\nsecond line")
    );
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::SendMessage { .. })),
        "shift+enter must not submit the draft"
    );

    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 5);
    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            ClientCommand::SendMessage { thread_id, text, .. }
                if *thread_id == thread.id && text == "first line\nsecond line"
        )),
        "unexpected commands: {commands:?}"
    );
}

#[test]
fn worktree_toggle_is_independent_of_plan_mode() {
    let (mut shell, _, _) = shell_with_thread("Existing thread");
    let mut codex = provider("codex", "Codex");
    codex.capabilities.plan_mode = true;
    shell.apply(ClientUpdate::Providers(vec![
        provider("claude", "Claude Code"),
        codex,
        provider("opencode", "OpenCode"),
        provider("team-coder", "Team Coder"),
    ]));
    let mut harness = harness(shell);
    harness.set_size(egui::vec2(860.0, 560.0));
    steps(&mut harness, 5);
    harness.get_by_label("New thread").click();
    steps(&mut harness, 5);

    assert!(harness.query_by_label("Plan").is_none());
    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);
    harness.get_by_label("Worktree on").click();
    steps(&mut harness, 5);
    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);

    let mut selected = "Claude Code";
    for next in ["Codex", "OpenCode", "Team Coder"] {
        harness.get_by_label(selected).click();
        steps(&mut harness, 5);
        harness.get_by_label(next).click();
        steps(&mut harness, 5);
        harness.get_by_label("Worktree on");
        assert_eq!(harness.query_by_label("Plan").is_some(), next == "Codex");
        selected = next;
    }

    harness.get_by_label("Worktree on").click();
    steps(&mut harness, 5);
    let composer = harness.get_by_role(Role::MultilineTextInput);
    composer.click();
    composer.type_text("Change a file");
    steps(&mut harness, 5);
    harness.get_by_label("Worktree off").click_accesskit();
    harness.key_press(egui::Key::Enter);
    steps(&mut harness, 5);
    assert!(harness.state_mut().take_commands().iter().any(|command| matches!(
        command,
        ClientCommand::CreateThread(input, _)
            if input.model_selection.provider_instance_id == "team-coder" && input.worktree_isolation
    )));
}

#[test]
fn existing_thread_shows_and_keeps_its_worktree() {
    let (mut shell, _, mut thread) = shell_with_thread("Existing thread");
    thread.model_selection.provider_instance_id = "claude".into();
    shell.apply(ClientUpdate::Providers(vec![provider(
        "claude",
        "Claude Code",
    )]));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    let mut harness = harness(shell);

    harness.get_by_label("Worktree off").click();
    steps(&mut harness, 5);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::UpdateThread(input)
                    if input.thread_id == thread.id && input.worktree_isolation == Some(true)
            ))
    );

    let cwd = "/tmp/meridian-worktree";
    thread.worktree_path = Some(cwd.into());
    // An older stored thread can have a path even when its toggle was turned off.
    thread.model_selection.provider_instance_id = "opencode".into();
    harness.state_mut().apply(ClientUpdate::Providers(vec![
        provider("claude", "Claude Code"),
        provider("opencode", "OpenCode"),
    ]));
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    steps(&mut harness, 5);
    assert!(
        harness
            .get_by_label("Worktree on")
            .accesskit_node()
            .is_disabled()
    );
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::LoadModels { provider_instance_id, cwd: Some(path), .. }
                    if provider_instance_id == "opencode" && path == cwd
            ))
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
        input_status: None,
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
fn provider_picker_renders_bundled_marks_and_selects_factory_droid() {
    let (mut shell, _, thread) = shell_with_thread("Agent thread");
    shell.apply(ClientUpdate::Providers(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
        provider("devin", "Devin"),
        provider("gemini", "Gemini CLI"),
        provider("kiro", "Kiro"),
        provider("factory-droid", "Factory Droid"),
    ]));
    let mut harness = Harness::builder()
        .with_size(egui::vec2(860.0, 560.0))
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.get_by_label("Replay (offline)").click();
    harness.run_steps(5);

    let logos = harness
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Rect(rect)
                if rect.fill == egui::Color32::WHITE
                    && rect.rect.size() == egui::Vec2::splat(16.0) =>
            {
                rect.brush.as_ref().map(|brush| brush.fill_texture_id)
            }
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        logos.len(),
        5,
        "providers with branded art draw distinct 16-point SVGs"
    );
    assert!(harness.query_by_label("Gemini CLI").is_some());
    harness.get_by_label("Factory Droid").click();
    harness.run_steps(5);
    assert!(harness.state_mut().take_commands().iter().any(|command| matches!(
        command,
        ClientCommand::UpdateThread(input)
            if input.thread_id == thread.id && input.model_selection.as_ref().is_some_and(|selection| selection.provider_instance_id == "factory-droid")
    )));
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

fn archived_shell(title: &str) -> (Shell, Thread) {
    let (mut shell, _, mut thread) = shell_with_thread(title);
    thread.archived_at = Some(now() - chrono::TimeDelta::days(3));
    thread.updated_at = now();
    thread.worktree_path = Some("/data/worktrees/thread".to_owned());
    thread.branch = Some(format!("meridian/{}", thread.id));
    shell.apply(ClientUpdate::Threads(vec![thread.clone()]));
    (shell, thread)
}

fn deleted(thread: &Thread) -> ClientUpdate {
    ClientUpdate::Events(vec![meridian_store::StoredEvent {
        sequence: 9,
        event: meridian_core::orchestration::DomainEvent {
            id: meridian_core::ids::EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: meridian_core::orchestration::DomainEventKind::ThreadDeleted,
        },
    }])
}

#[test]
fn only_archived_threads_offer_delete_and_it_needs_confirmation() {
    let (shell, _, _) = shell_with_thread("Still active");
    let mut active = harness(shell);
    active.get_by_label("Thread actions").click();
    steps(&mut active, 5);
    active.get_by_label("Archive thread");
    assert!(active.query_by_label("Delete thread…").is_none());

    let (shell, thread) = archived_shell("Old experiment");
    let mut harness = harness(shell);
    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete this thread?");
    harness.get_by_label_contains("including uncommitted changes");
    harness.get_by_label_contains(&format!("meridian/{}", thread.id));
    assert!(!sent_delete(&mut harness));

    harness.get_by_label("Cancel").click();
    steps(&mut harness, 5);
    assert!(harness.query_by_label("Delete this thread?").is_none());
    assert!(!sent_delete(&mut harness));

    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness
        .get_by_role_and_label(Role::Button, "Delete")
        .click();
    steps(&mut harness, 5);
    let commands = harness.state_mut().take_commands();
    let deletes = commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::DeleteThread { thread_id } => Some(thread_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        deletes,
        vec![&thread.id],
        "unexpected commands: {commands:?}"
    );
    assert!(harness.query_by_label("Delete this thread?").is_none());
}

#[test]
fn a_thread_deleted_elsewhere_leaves_the_view_and_closes_its_dialog() {
    let (shell, thread) = archived_shell("Gone soon");
    let mut harness = harness(shell);
    harness.get_by_label("Thread actions").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete thread…").click();
    steps(&mut harness, 5);
    harness.get_by_label("Delete this thread?");

    harness.state_mut().apply(deleted(&thread));
    // A list read before the deletion must not bring the thread back.
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    steps(&mut harness, 5);
    assert!(harness.query_by_label("Delete this thread?").is_none());
    assert!(harness.query_by_label("Gone soon").is_none());
    assert_eq!(harness.state().model.selected_thread, None);
    assert!(harness.state().model.thread.is_none());
    assert!(!sent_delete(&mut harness));
}

fn sent_delete(harness: &mut Harness<'_, Shell>) -> bool {
    harness
        .state_mut()
        .take_commands()
        .iter()
        .any(|command| matches!(command, ClientCommand::DeleteThread { .. }))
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
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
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
    assert!(search.accesskit_node().is_focused());
    let bounds = search.accesskit_node().bounding_box().unwrap();
    let search_rect = egui::Rect::from_min_max(
        egui::pos2(bounds.x0 as f32, bounds.y0 as f32),
        egui::pos2(bounds.x1 as f32, bounds.y1 as f32),
    );
    assert!(harness.output().shapes.iter().any(|shape| matches!(
        &shape.shape,
        egui::Shape::Rect(rect) if rect.fill == meridian_ui::theme::code()
            && rect.rect.contains_rect(search_rect)
            && search_rect.left() - rect.rect.left() >= 24.0
    )));

    search.type_text("no results for this");
    harness.run();
    harness.get_by_label("No matching models");
    harness
        .get_by_role_and_label(Role::Button, "Clear search")
        .click();
    harness.run();
    assert!(harness.query_by_label("No matching models").is_none());
    assert!(harness.query_by_label("Catalog model 999").is_none());

    let search = harness.get_by_role(Role::TextInput);
    assert!(search.accesskit_node().is_focused());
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
    assert!(button_text.galley.size().x <= 177.0);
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

#[test]
fn compact_thread_keeps_tool_details_and_composer_controls_inside_the_window() {
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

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
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: None,
        ordinal: 1,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Failed,
        title: Some(command.clone()),
        text: Some("Test executable returned an error".to_owned()),
        payload: Some(serde_json::json!({"kind": "execute", "exitCode": 101, "durationMs": 1200})),
        created_at: now(),
        updated_at: now(),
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
    for label in [
        &provider,
        &model_name,
        &effort,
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
    harness.get_by_label("Failed");
    assert!(harness.query_by_label("Output").is_none());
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
        .get_by_label("Exit code 101")
        .accesskit_node()
        .bounding_box()
        .unwrap();
    assert!(
        details.y0 >= header.y1 + 4.0,
        "details overlap the tool header"
    );
    harness.get_by_label("Test executable returned an error");
    in_window(harness.get_by_role_and_label(Role::Button, "Send"));

    harness
        .get_by_role_and_label(Role::Button, &tool_label)
        .click();
    harness.run();
    assert!(harness.query_by_label("Output").is_none());
}

fn queued_thread(texts: &[&str]) -> (Shell, Thread, Vec<RunId>) {
    use meridian_core::domain::{Message, MessageRole, MessageStatus};
    use meridian_core::ids::MessageId;

    let (mut shell, _, thread) = shell_with_thread("Queued edits");
    let mut state = shell.model.thread.clone().unwrap();
    let run = |ordinal, status, trigger_message_id| Run {
        id: RunId::new(),
        thread_id: thread.id.clone(),
        ordinal,
        status,
        trigger_message_id,
        root_node_id: None,
        created_at: now(),
        started_at: Some(now()),
        completed_at: None,
        error: None,
        metadata: Default::default(),
    };
    state.runs.push(run(1, RunStatus::Running, None));
    let mut queued = vec![];
    for (index, text) in texts.iter().enumerate() {
        let message = Message {
            id: MessageId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            role: MessageRole::User,
            text: (*text).to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now(),
            updated_at: now(),
        };
        let mut queued_run = run(
            index as u32 + 2,
            RunStatus::Queued,
            Some(message.id.clone()),
        );
        queued_run.started_at = None;
        queued.push(queued_run.id.clone());
        state.runs.push(queued_run);
        state.messages.push(message);
    }
    shell.model.thread = Some(state);
    (shell, thread, queued)
}

fn queued_editor<'h>(harness: &'h Harness<'_, Shell>) -> egui_kittest::Node<'h> {
    harness
        .query_all_by_role(Role::MultilineTextInput)
        .find(|node| node.accesskit_node().is_focused())
        .expect("the queued message editor has focus")
}

fn queued_edits(harness: &mut Harness<'_, Shell>) -> Vec<ClientCommand> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter(|command| matches!(command, ClientCommand::EditQueuedRun { .. }))
        .collect()
}

fn set_message_text(harness: &mut Harness<'_, Shell>, run_id: &RunId, text: &str) {
    let state = harness.state_mut().model.thread.as_mut().unwrap();
    let message_id = state
        .runs
        .iter()
        .find(|run| &run.id == run_id)
        .and_then(|run| run.trigger_message_id.clone())
        .unwrap();
    let message = state
        .messages
        .iter_mut()
        .find(|message| message.id == message_id)
        .unwrap();
    message.text = text.to_owned();
}

#[test]
fn queued_messages_open_an_inline_editor_that_saves_trimmed_text() {
    let (shell, thread, queued) = queued_thread(&["Fix the tests", "Then update the docs"]);
    let mut harness = harness(shell);
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Fix the tests")
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Edit queued message “Then update the docs”")
            .accesskit_node()
            .is_disabled(),
        "one queued message is edited at a time"
    );
    harness.key_press(egui::Key::Escape);
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    assert!(queued_edits(&mut harness).is_empty());

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert!(
        harness.query_by_label("Cancel edit").is_none(),
        "saving unchanged text just closes the editor"
    );
    assert!(queued_edits(&mut harness).is_empty());

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    queued_editor(&harness).type_text(" first  ");
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    let commands = queued_edits(&mut harness);
    assert!(
        matches!(
            commands.as_slice(),
            [ClientCommand::EditQueuedRun { thread_id, run_id, text }]
                if *thread_id == thread.id && *run_id == queued[0] && text == "Fix the tests first"
        ),
        "unexpected commands: {commands:?}"
    );
    harness.get_by_label("Saving…");
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled()
    );

    harness.state_mut().apply(ClientUpdate::QueuedRunEdited {
        run_id: queued[0].clone(),
        result: Ok(()),
    });
    harness.run();
    assert!(
        harness.query_by_label("Cancel edit").is_some(),
        "the editor stays until the saved text arrives"
    );
    set_message_text(&mut harness, &queued[0], "Fix the tests first");
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    harness.get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests first”");
    assert_eq!(harness.state().composer_text(), Some(""));
}

#[test]
fn shift_enter_inserts_a_newline_in_the_queued_message_editor() {
    let (shell, _, _) = queued_thread(&["Fix the tests"]);
    let mut harness = harness(shell);
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Fix the tests”")
        .click();
    harness.run();
    harness.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Enter);
    harness.run();
    queued_editor(&harness).type_text("and the docs");
    harness.run();

    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Fix the tests\nand the docs")
    );
    assert!(
        queued_edits(&mut harness).is_empty(),
        "shift+enter must not save the edit"
    );
    harness.get_by_label("Cancel edit");
}

#[test]
fn edits_that_lose_the_race_with_the_queue_move_into_the_composer() {
    let (shell, _, queued) = queued_thread(&["Summarize the crates"]);
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Summarize the crates”")
        .click();
    harness.run();
    queued_editor(&harness).type_text(" in one line");
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Save").click();
    harness.run();
    harness.state_mut().take_commands();

    harness.state_mut().apply(ClientUpdate::QueuedRunEdited {
        run_id: queued[0].clone(),
        result: Err("run has already started".into()),
    });
    harness.run();
    harness.get_by_label("This message was sent before the edit was saved.");

    let state = harness.state_mut().model.thread.as_mut().unwrap();
    state
        .runs
        .iter_mut()
        .find(|run| run.id == queued[0])
        .unwrap()
        .status = RunStatus::Preparing;
    harness.run();
    assert!(harness.query_by_label("Cancel edit").is_none());
    assert_eq!(
        harness.state().composer_text(),
        Some("Summarize the crates in one line")
    );
    harness.get_by_label_contains("Your edited text is in the composer.");
}

#[test]
fn queued_edits_need_text_and_a_connection_and_survive_a_disconnect() {
    let (shell, _, queued) = queued_thread(&["Keep me"]);
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Edit queued message “Keep me”")
        .click();
    harness.run();
    for _ in 0.."Keep me".len() {
        harness.key_press(egui::Key::Backspace);
    }
    harness.run();
    harness.get_by_label("A queued message needs text. Cancel it instead to drop it.");
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled()
    );
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert!(queued_edits(&mut harness).is_empty());

    queued_editor(&harness).type_text("Keep me, but shorter");
    harness.run();
    harness.key_press(egui::Key::Enter);
    harness.run();
    assert_eq!(queued_edits(&mut harness).len(), 1);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    harness.run();
    harness.get_by_label(
        "Connection lost before the edit was confirmed. Save again after Meridian reconnects.",
    );
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Save")
            .accesskit_node()
            .is_disabled(),
        "saving waits for the connection"
    );
    assert_eq!(
        queued_editor(&harness).accesskit_node().value().as_deref(),
        Some("Keep me, but shorter")
    );
    assert!(harness.state().composer_text().is_none_or(str::is_empty));
    let _ = queued;
}

fn effort_shell(effort: Option<&str>) -> (Shell, Thread) {
    let (mut shell, _, mut thread) = shell_with_thread("Effort slider");
    if let Some(effort) = effort {
        thread
            .model_selection
            .options
            .insert("effort".to_owned(), serde_json::json!(effort));
    }
    shell.model.threads[0] = thread.clone();
    if let Some(state) = shell.model.thread.as_mut() {
        state.thread = Some(thread.clone());
    }
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok(vec![ModelOption {
            id: "test-model".to_owned(),
            name: "Test model".to_owned(),
            is_default: true,
            default_reasoning_effort: Some("medium".to_owned()),
            reasoning_efforts: ["low", "medium", "high", "max"]
                .map(|id| ReasoningEffortOption {
                    id: id.to_owned(),
                    name: Some(format!("{}{}", id[..1].to_uppercase(), &id[1..])),
                    description: format!("{id} reasoning"),
                })
                .to_vec(),
            ..Default::default()
        }]),
    });
    (shell, thread)
}

fn effort_updates(harness: &mut Harness<'_, Shell>) -> Vec<Option<String>> {
    harness
        .state_mut()
        .take_commands()
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::UpdateThread(input) => input.model_selection.map(|selection| {
                selection
                    .options
                    .get("effort")
                    .and_then(|value| value.as_str().map(str::to_owned))
            }),
            _ => None,
        })
        .collect()
}

#[test]
fn the_effort_slider_commits_on_release_and_holds_the_choice_until_it_is_confirmed() {
    let (shell, _) = effort_shell(Some("high"));
    let mut harness = harness(shell);
    harness.get_by_role_and_label(Role::Button, "High").click();
    steps(&mut harness, 8);
    let slider = harness.get_by_role(Role::Slider).rect();
    assert_eq!(slider.height(), 28.0);

    let start = slider.left_center() + egui::vec2(14.0 + (slider.width() - 28.0) * 2.0 / 3.0, 0.0);
    let end = slider.left_center() + egui::vec2(20.0, 0.0);
    harness.hover_at(start);
    harness.event(egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: Default::default(),
    });
    steps(&mut harness, 2);
    for step in 1..=8 {
        harness.hover_at(start.lerp(end, step as f32 / 8.0));
        harness.step();
    }
    assert!(
        effort_updates(&mut harness).is_empty(),
        "dragging alone does not change the thread"
    );
    harness.get_by_label("low reasoning");
    harness.event(egui::Event::PointerButton {
        pos: end,
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: Default::default(),
    });
    steps(&mut harness, 2);
    assert_eq!(effort_updates(&mut harness), [Some("low".to_owned())]);
    // A few frames, well inside the window the choice is held for.
    steps(&mut harness, 4);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Low")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::True),
        "the choice shows before the thread update arrives"
    );
    let thumb = harness.get_by_role(Role::Slider);
    assert_eq!(thumb.accesskit_node().numeric_value(), Some(0.0));
    steps(&mut harness, 20);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Max")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::False)
    );
    assert_eq!(
        harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .numeric_value(),
        Some(2.0),
        "without a confirming update the thumb returns to the thread's level"
    );

    harness.get_by_role_and_label(Role::Button, "Max").click();
    steps(&mut harness, 3);
    assert_eq!(effort_updates(&mut harness), [Some("max".to_owned())]);
    harness.get_by_label("max reasoning");

    harness
        .get_by_role_and_label(Role::Button, "Model default")
        .click();
    steps(&mut harness, 3);
    assert_eq!(effort_updates(&mut harness), [None]);
}

#[test]
fn the_effort_picker_reads_as_reasoning_until_a_level_is_chosen() {
    let (shell, _) = effort_shell(None);
    let mut harness = harness(shell);
    harness
        .get_by_role_and_label(Role::Button, "Reasoning")
        .click();
    steps(&mut harness, 8);
    assert!(
        harness
            .get_by_role_and_label(Role::Button, "Model default")
            .accesskit_node()
            .toggled()
            == Some(egui::accesskit::Toggled::True)
    );
    assert_eq!(
        harness
            .get_by_role(Role::Slider)
            .accesskit_node()
            .numeric_value(),
        Some(1.0),
        "the thumb rests on the model's default level"
    );
    harness
        .get_by_role_and_label(Role::Button, "Medium")
        .click();
    steps(&mut harness, 3);
    assert_eq!(
        effort_updates(&mut harness),
        [Some("medium".to_owned())],
        "picking the default's level makes it explicit"
    );
}

#[test]
fn sidebar_offers_project_actions_on_hover_and_toggles_archived_threads() {
    let (mut shell, project, active) = shell_with_thread("Active thread");
    let mut archived = thread(&project.id, "Old experiment", "replay");
    archived.archived_at = Some(now());
    shell.apply(ClientUpdate::Threads(vec![active.clone(), archived]));
    let mut harness = harness(shell);
    harness.run();

    let new_in_project = "New thread in Meridian";
    assert!(harness.query_by_label(new_in_project).is_none());
    harness
        .get_by_role_and_label(Role::Button, "Meridian")
        .hover();
    harness.run();
    harness.get_by_label(new_in_project).click();
    harness.run();
    assert_eq!(harness.state().model.selected_thread, None);
    assert_eq!(
        harness.state().model.selected_project.as_ref(),
        Some(&project.id)
    );

    assert!(harness.query_by_label("Old experiment").is_none());
    harness.get_by_label("Show archived threads").click();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Old experiment");
    harness.get_by_label("Hide archived threads").click();
    harness.run();
    assert!(harness.query_by_label("Old experiment").is_none());
}

fn usage_event(thread: &Thread, used: u64, window: Option<u64>) -> ClientUpdate {
    use meridian_core::domain::ContextUsage;
    use meridian_core::orchestration::{DomainEvent, DomainEventKind};

    let mut thread = thread.clone();
    thread.context_usage = Some(ContextUsage::new(used, window));
    ClientUpdate::Events(vec![meridian_store::StoredEvent {
        sequence: used as i64,
        event: DomainEvent {
            id: meridian_core::ids::EventId::new(),
            thread_id: thread.id.clone(),
            run_id: None,
            occurred_at: now(),
            kind: DomainEventKind::ThreadUpdated { thread },
        },
    }])
}

fn painted_arc(harness: &Harness<'_, Shell>, color: egui::Color32) -> bool {
    harness.output().shapes.iter().any(|clipped| {
        matches!(&clipped.shape, Shape::Path(path)
            if path.stroke.color == egui::epaint::ColorMode::Solid(color))
    })
}

#[test]
fn context_meter_appears_with_the_first_report_and_follows_each_update() {
    let (shell, _, thread) = shell_with_thread("Context usage");
    let mut harness = harness(shell);
    harness.run();
    assert!(
        harness.query_by_label_contains("context used").is_none(),
        "no meter before the provider reports usage"
    );

    harness
        .state_mut()
        .apply(usage_event(&thread, 106_000, Some(250_000)));
    harness.run();
    let meter = harness
        .get_by_role_and_label(Role::ProgressIndicator, "42% (106K / 250K) context used")
        .rect();
    let send = harness.get_by_role_and_label(Role::Button, "Send").rect();
    assert!(meter.right() <= send.left(), "{meter:?} {send:?}");
    assert!(
        (meter.center().y - send.center().y).abs() < 1.0,
        "the meter shares the action row"
    );
    assert!(painted_arc(&harness, meridian_ui::theme::text_muted()));

    harness
        .state_mut()
        .apply(usage_event(&thread, 225_000, Some(250_000)));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "90% (225K / 250K) context used");
    assert!(harness.query_by_label_contains("42%").is_none());
    assert!(
        painted_arc(&harness, meridian_ui::theme::warning()),
        "a nearly full window warns"
    );

    // A thread list fetched before the report must not take the meter back.
    harness
        .state_mut()
        .apply(ClientUpdate::Threads(vec![thread.clone()]));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "90% (225K / 250K) context used");

    harness
        .state_mut()
        .apply(usage_event(&thread, 31_000, None));
    harness.run();
    harness.get_by_role_and_label(Role::ProgressIndicator, "31K tokens of context used");
}

#[test]
fn settings_agents_page_enables_an_installed_agent() {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    use meridian_ui::client::AgentChange;

    fn record(
        id: &str,
        name: &str,
        origin: AgentOrigin,
        enabled: bool,
        status: &str,
        command: &str,
        installed: bool,
    ) -> AgentRecord {
        AgentRecord {
            id: id.into(),
            name: name.into(),
            origin,
            protocol: Protocol::Acp,
            enabled,
            ready: enabled && installed,
            status: status.into(),
            command: command.into(),
            args: vec!["acp".into()],
            install_hint: String::new(),
            resolved_path: installed.then(|| format!("/usr/local/bin/{command}")),
            editable: false,
            removable: false,
        }
    }

    let inventory = AgentInventory {
        warning: None,
        agents: vec![
            record(
                "local",
                "Local agent",
                AgentOrigin::Custom,
                true,
                "Ready",
                "local-agent",
                true,
            ),
            record(
                "codex",
                "Codex",
                AgentOrigin::Preset,
                true,
                "Ready",
                "codex",
                true,
            ),
            record(
                "claude",
                "Claude Code",
                AgentOrigin::Preset,
                false,
                "Not installed",
                "claude-agent-acp",
                false,
            ),
            record(
                "goose",
                "Goose",
                AgentOrigin::Preset,
                false,
                "Installed",
                "goose",
                true,
            ),
        ],
    };

    let (shell, _, _) = shell_with_thread("Plan the agent catalog");
    let mut harness = harness(shell);
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Settings")
        .click();
    harness.run_steps(8);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "opening Theme does not scan agents"
    );
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(inventory),
    });
    harness.run();
    harness.get_by_label("Local agent");
    harness.get_by_label("Disable Local agent");
    harness.get_by_label("Enable Goose");
    assert!(harness.query_by_label("Add agent").is_none());
    assert!(harness.query_by_label("Enable Claude Code").is_none());
    harness.get_by_label("Enable Goose").click_accesskit();
    harness.run();
    let commands = harness.state_mut().take_commands();
    assert!(
        commands.iter().any(|command| {
            matches!(command, ClientCommand::SetAgentEnabled { id, enabled: true } if id == "goose")
        }),
        "{commands:?}"
    );
}

#[test]
fn settings_agents_page_searches_disables_and_keeps_missing_agents_quiet() {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    use meridian_ui::client::AgentChange;

    fn record(
        id: &str,
        name: &str,
        origin: AgentOrigin,
        enabled: bool,
        installed: bool,
    ) -> AgentRecord {
        AgentRecord {
            id: id.into(),
            name: name.into(),
            origin,
            protocol: Protocol::Acp,
            enabled,
            ready: enabled && installed,
            status: if installed {
                "Installed"
            } else {
                "Not installed"
            }
            .into(),
            command: id.into(),
            args: vec!["acp".into()],
            install_hint: String::new(),
            resolved_path: installed.then(|| format!("/usr/local/bin/{id}")),
            editable: false,
            removable: false,
        }
    }

    let inventory = AgentInventory {
        warning: None,
        agents: vec![
            record("local", "Local agent", AgentOrigin::Custom, true, true),
            record("goose", "Goose", AgentOrigin::Preset, false, true),
            record("claude", "Claude Code", AgentOrigin::Preset, false, false),
            record("pinned", "Pinned agent", AgentOrigin::Launch, true, true),
            record("broken", "Broken agent", AgentOrigin::Custom, true, false),
        ],
    };

    let (shell, _, _) = shell_with_thread("Plan the agent catalog");
    let mut harness = harness(shell);
    open_agents_page(&mut harness);
    harness.state_mut().take_commands();
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(inventory.clone()),
    });
    harness.run();

    harness.get_by_label("Installed");
    harness.get_by_label("Not installed");
    harness.get_by_label("Enable Goose");
    harness.get_by_label("Disable Local agent");
    harness.get_by_label("Missing");
    harness.get_by_label("Disable Broken agent");
    assert!(harness.query_by_label("Enable Claude Code").is_none());
    assert!(harness.query_by_label("Disable Pinned agent").is_none());
    assert!(harness.query_by_label("Enable Pinned agent").is_none());
    assert!(harness.query_by_label("Add agent").is_none());

    harness
        .get_by_label("Disable Local agent")
        .click_accesskit();
    harness.run();
    assert!(harness.state_mut().take_commands().iter().any(|command| {
        matches!(
            command,
            ClientCommand::SetAgentEnabled { id, enabled: false } if id == "local"
        )
    }));
    let mut disabled = inventory;
    disabled
        .agents
        .iter_mut()
        .find(|agent| agent.id == "local")
        .unwrap()
        .enabled = false;
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Enable,
        result: Ok(disabled.clone()),
    });
    harness.run();

    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: AgentChange::Reload,
        result: Ok(disabled),
    });
    harness.run();

    let search = harness.get_by_role(Role::TextInput);
    search.focus();
    harness.run();
    harness.get_by_role(Role::TextInput).type_text("zzzz");
    harness.run();
    harness.get_by_label("No matches");
    assert!(harness.query_by_label("Enable Goose").is_none());
    harness
        .get_by_role_and_label(Role::Button, "Clear search")
        .click();
    harness.run();
    harness.get_by_label("Enable Goose");
    assert!(harness.query_by_label("No matches").is_none());

    harness.get_by_role(Role::TextInput).focus();
    harness.run();
    harness.get_by_role(Role::TextInput).type_text("broken");
    harness.run();
    harness.get_by_label("Broken agent");
    harness.get_by_label("Missing");
    assert!(harness.query_by_label("Enable Goose").is_none());
    assert!(harness.query_by_label("Claude Code").is_none());
}

fn agents_inventory(names: &[(&str, &str)]) -> meridian_provider::agents::AgentInventory {
    use meridian_provider::agents::{AgentInventory, AgentOrigin, AgentRecord};
    use meridian_provider::catalog::Protocol;
    AgentInventory {
        warning: None,
        agents: names
            .iter()
            .map(|(id, name)| AgentRecord {
                id: (*id).into(),
                name: (*name).into(),
                origin: AgentOrigin::Preset,
                protocol: Protocol::Acp,
                enabled: true,
                ready: true,
                status: "Ready".into(),
                command: (*id).into(),
                args: vec!["acp".into()],
                install_hint: String::new(),
                resolved_path: Some(format!("/usr/local/bin/{id}")),
                editable: false,
                removable: false,
            })
            .collect(),
    }
}

/// A harness that steps one display frame at a time, so a frame painted in
/// the wrong state is a frame the test sees.
fn frame_harness(shell: Shell) -> Harness<'static, Shell> {
    Harness::builder()
        .with_size(egui::vec2(1280.0, 820.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell)
}

fn open_agents_page(harness: &mut Harness<'_, Shell>) {
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Settings")
        .click();
    harness.run_steps(8);
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
}

fn open_agents(
    harness: &mut Harness<'_, Shell>,
    inventory: meridian_provider::agents::AgentInventory,
) {
    open_agents_page(harness);
    harness.state_mut().take_commands();
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Ok(inventory),
    });
    // The dialog glides to fit the list; a second covers it at 60 fps.
    steps(harness, 60);
}

#[test]
fn rescanning_agents_keeps_the_list_and_the_settings_page_still_on_every_frame() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro"), ("goose", "Goose")]);
    let (shell, _, _) = shell_with_thread("Rescan agents");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory.clone());
    let title = harness.get_by_role(Role::TextInput).rect();
    let row = harness.get_by_label("Codex").rect();

    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    // Each frame of a fast round trip: the click, waiting, and the answer.
    for frame in 0..4 {
        if frame == 3 {
            harness.state_mut().apply(ClientUpdate::AgentsChanged {
                kind: meridian_ui::client::AgentChange::Reload,
                result: Ok(inventory.clone()),
            });
        }
        harness.step();
        assert!(
            harness.query_by_label("Loading").is_none(),
            "frame {frame} shows Loading"
        );
        assert_eq!(
            harness.get_by_role(Role::TextInput).rect(),
            title,
            "frame {frame}"
        );
        assert_eq!(harness.get_by_label("Codex").rect(), row, "frame {frame}");
        assert!(
            !harness
                .get_by_label("Disable Kiro")
                .accesskit_node()
                .is_disabled(),
            "frame {frame} dims the switches for a quick rescan"
        );
    }
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents))
    );
}

#[test]
fn a_slow_rescan_shows_progress_and_locks_the_switches_until_it_answers() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Slow rescan");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory.clone());
    harness
        .get_by_role_and_label(Role::Button, "Rescan")
        .click();
    harness.step();
    harness.state_mut().take_commands();
    // Half a second without an answer.
    steps(&mut harness, 30);
    harness.get_by_label("Codex");
    harness.get_by_label("Updating agents");
    assert!(
        harness
            .get_by_label("Disable Kiro")
            .accesskit_node()
            .is_disabled()
    );
    harness.get_by_label("Disable Kiro").click_accesskit();
    harness.step();
    assert!(harness.state_mut().take_commands().is_empty());

    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Err("The scan failed.".into()),
    });
    steps(&mut harness, 30);
    harness.get_by_label("Codex");
    harness.get_by_label("The scan failed.");
    assert!(harness.query_by_label("Updating agents").is_none());
    assert!(
        !harness
            .get_by_label("Disable Kiro")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn an_agent_error_does_not_move_the_settings_dialog() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Dialog placement");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);
    harness.get_by_label("Disable Kiro").click_accesskit();
    harness.step();
    harness.state_mut().take_commands();
    let before = harness.get_by_role_and_label(Role::Button, "Agents").rect();

    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Enable,
        result: Err("Kiro could not be turned off.".into()),
    });
    harness.step();
    harness.get_by_label("Kiro could not be turned off.");
    assert_eq!(
        harness.get_by_role_and_label(Role::Button, "Agents").rect(),
        before
    );
    assert_eq!(
        harness.output().platform_output.num_completed_passes,
        1,
        "the fixed settings dialog costs no extra layout pass"
    );
    steps(&mut harness, 30);
    assert_eq!(
        harness.get_by_role_and_label(Role::Button, "Agents").rect(),
        before
    );
}

#[test]
fn a_disconnected_agents_page_waits_and_reloads_on_reconnect() {
    let (shell, _, _) = shell_with_thread("Reconnect agents");
    let mut harness = frame_harness(shell);
    harness.state_mut().apply(ClientUpdate::Disconnected);
    open_agents_page(&mut harness);
    harness.get_by_label("Disconnected before agents could be loaded.");
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "a disconnected page does not ask the server to scan"
    );

    harness.state_mut().apply(ClientUpdate::Connected);
    harness.step();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "reconnecting reloads the open agents page"
    );
}

#[test]
fn agent_updates_continue_while_settings_shows_theme() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro")]);
    let (shell, _, _) = shell_with_thread("Keep agents fresh");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);

    harness.get_by_role_and_label(Role::Button, "Theme").click();
    harness.run_steps(8);
    harness.state_mut().apply(ClientUpdate::AgentsChanged {
        kind: meridian_ui::client::AgentChange::Reload,
        result: Ok(agents_inventory(&[("goose", "Goose")])),
    });
    harness.step();
    harness
        .get_by_role_and_label(Role::Button, "Agents")
        .click();
    harness.run_steps(8);
    harness.get_by_label("Goose");
    assert!(harness.query_by_label("Codex").is_none());
}

#[test]
fn searching_agents_keeps_the_search_field_where_it_is() {
    let inventory = agents_inventory(&[("codex", "Codex"), ("kiro", "Kiro"), ("goose", "Goose")]);
    let (shell, _, _) = shell_with_thread("Search agents");
    let mut harness = frame_harness(shell);
    open_agents(&mut harness, inventory);
    // The field narrows for its clear button; it must not move.
    let search = harness.get_by_role(Role::TextInput).rect().top();
    harness.get_by_role(Role::TextInput).focus();
    harness.step();
    harness.get_by_role(Role::TextInput).type_text("ki");
    harness.step();
    harness.get_by_label("Kiro");
    assert!(harness.query_by_label("Codex").is_none());
    assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
    harness.get_by_role(Role::TextInput).type_text("zzz");
    harness.step();
    harness.get_by_label("No matches");
    assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
}

#[test]
fn the_model_menu_holds_its_search_field_still_while_a_search_narrows_it() {
    let (mut shell, _, thread) = shell_with_thread("Model search");
    shell.apply(ClientUpdate::Models {
        model: None,
        provider_instance_id: thread.model_selection.provider_instance_id.clone(),
        result: Ok((0..40)
            .map(|i| ModelOption {
                id: format!("provider/model-{i}"),
                name: format!("Catalog model {i}"),
                ..Default::default()
            })
            .collect()),
    });
    let mut harness = Harness::builder()
        .with_size(egui::vec2(860.0, 560.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(|ui, shell| shell.ui(ui), shell);
    harness.run();
    let button = harness.get_by_label("Default model").rect();
    harness.get_by_label("Default model").click();
    steps(&mut harness, 30);
    let search = harness.get_by_role(Role::TextInput).rect();
    assert!(search.bottom() < button.top(), "the menu opens upward");
    let search = search.top();

    harness.get_by_role(Role::TextInput).type_text("model-3");
    for _ in 0..3 {
        harness.step();
        assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
    }
    harness.get_by_label("Catalog model 3");
    assert!(harness.query_by_label("Catalog model 1").is_none());
    harness.get_by_role(Role::TextInput).type_text("zzz");
    harness.step();
    harness.get_by_label("No matching models");
    assert_eq!(harness.get_by_role(Role::TextInput).rect().top(), search);
}

#[test]
fn reloading_a_file_keeps_its_contents_on_screen_until_the_new_ones_arrive() {
    use meridian_ui::client::LoadedFile;

    let (mut shell, _, thread) = shell_with_thread("Reload a file");
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some("Read notes.txt".into()),
        payload: Some(serde_json::json!({"kind": "read", "locations": [{"path": "notes.txt"}]})),
        ..markdown_item(&thread, 1, "")
    }];
    let mut harness = frame_harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "View file: notes.txt")
        .click();
    steps(&mut harness, 3);
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::LoadWorkspaceFile { path, .. } if path == "notes.txt"
            ))
    );
    let loaded = |contents: &str| ClientUpdate::WorkspaceFile {
        thread_id: thread.id.clone(),
        path: "notes.txt".into(),
        result: Ok(LoadedFile::Text {
            contents: contents.into(),
            truncated: false,
        }),
    };
    // The source view paints its lines rather than labelling them.
    let painted = |harness: &Harness<'_, Shell>, needle: &str| {
        painted_text(harness)
            .find(|(text, _)| text.galley.job.text.contains(needle))
            .map(|(text, _)| text.pos)
    };
    harness.state_mut().apply(loaded("first draft"));
    steps(&mut harness, 2);
    let text = painted(&harness, "first draft").expect("the file is drawn");

    harness
        .get_by_role_and_label(Role::Button, "Reload file")
        .click();
    for _ in 0..3 {
        harness.step();
        assert!(harness.query_by_label("Loading file…").is_none());
        assert_eq!(painted(&harness, "first draft"), Some(text));
    }
    let commands = harness.state_mut().take_commands();
    assert_eq!(
        commands
            .iter()
            .filter(|command| matches!(command, ClientCommand::LoadWorkspaceFile { .. }))
            .count(),
        1,
        "{commands:?}"
    );
    harness.state_mut().apply(loaded("second draft"));
    harness.step();
    assert!(painted(&harness, "second draft").is_some());
    assert!(painted(&harness, "first draft").is_none());
}

#[test]
fn reconnecting_keeps_the_saved_custom_models_on_screen() {
    let (shell, _, _) = shell_with_thread("Saved models");
    let mut harness = frame_harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Custom models")
        .click();
    harness.step();
    harness.state_mut().take_commands();
    harness
        .state_mut()
        .apply(ClientUpdate::CustomModelsListed(Ok(vec![
            SavedCustomModel {
                id: "team-coder".into(),
                name: "Team Coder".into(),
                protocol: ModelProtocol::OpenAi,
                reasoning: CustomReasoning::default(),
            },
        ])));
    harness.step();
    harness.get_by_label("Team Coder");

    harness.state_mut().apply(ClientUpdate::Connected);
    for _ in 0..3 {
        harness.step();
        harness.get_by_label("Team Coder");
        assert!(harness.query_by_label("Loading saved models…").is_none());
    }
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ListCustomModels))
    );
}

fn welcome(providers: Vec<ProviderDescriptor>) -> Harness<'static, Shell> {
    let mut shell = Shell::default().with_clock(now());
    shell.apply(ClientUpdate::Connected);
    shell.apply(ClientUpdate::Projects(vec![]));
    shell.apply(ClientUpdate::Providers(providers));
    let mut harness = harness(shell);
    harness.run();
    harness
}

#[test]
fn the_welcome_screen_leaves_agent_management_to_settings_once_agents_are_on() {
    let harness = welcome(vec![
        provider("replay", "Replay (offline)"),
        provider("codex", "Codex"),
    ]);
    harness.get_by_label("Agents found on this machine");
    harness.get_by_label("Codex");
    assert!(harness.query_by_label("Manage agents").is_none());
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Agents")
            .is_none(),
        "agents lives inside settings, not the sidebar"
    );
    harness.get_by_role_and_label(Role::Button, "Settings");
}

#[test]
fn the_welcome_screen_points_to_agents_when_none_are_on() {
    let mut harness = welcome(vec![provider("replay", "Replay (offline)")]);
    harness.get_by_label("No agents turned on");
    harness.get_by_label("Manage agents").click();
    harness.run();
    harness.get_by_role_and_label(Role::Button, "Rescan");
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::ReloadAgents)),
        "Manage agents opens Settings on the Agents page"
    );
}

#[test]
fn the_terminal_button_opens_sizes_and_closes_the_integrated_terminal() {
    let (shell, _project, thread) = shell_with_thread("Terminal test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);

    let commands = harness.state_mut().take_commands();
    assert!(commands.iter().any(|command| matches!(
        command,
        ClientCommand::OpenTerminal(input)
            if input.thread_id == thread.id && input.rows == 24 && input.cols == 80
    )));
    assert!(commands.iter().any(|command| matches!(
        command,
        ClientCommand::ResizeTerminal(input)
            if input.thread_id == thread.id && input.rows >= 4 && input.cols >= 20
    )));
    harness.get_by_role_and_label(Role::Button, "Terminal");
    harness.get_by_label("Live");

    harness
        .get_by_role_and_label(Role::Button, "Close terminal")
        .click();
    harness.run();
    assert!(
        harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::CloseTerminal(input) if input.thread_id == thread.id
            ))
    );
}

#[test]
fn the_terminal_uses_the_right_sidebar_and_yields_it_to_changed_files() {
    let (shell, _project, _thread) = shell_with_thread("Terminal dock test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    assert!(
        harness
            .query_all_by_label("Dock terminal on the right")
            .next()
            .is_none()
    );

    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    steps(&mut harness, 2);
    harness.get_by_label("Changed files");
}

#[test]
fn terminal_output_with_a_missing_glyph_does_not_panic_the_ui() {
    let (shell, _project, thread) = shell_with_thread("Terminal glyph test");
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(meridian_server::terminal::TerminalSnapshot {
            thread_id: thread.id.clone(),
            session: 1,
            rows: 12,
            cols: 80,
            running: true,
            replay: base64::Engine::encode(
                &base64::engine::general_purpose::STANDARD,
                "✓ output with unsupported glyphs\r\n$ ",
            ),
            sequence: 1,
        }),
    });
    steps(&mut harness, 2);
    harness.get_by_label("Live");
}

fn b64(text: &str) -> String {
    base64::Engine::encode(&base64::engine::general_purpose::STANDARD, text)
}

fn terminal_snapshot(
    thread: &Thread,
    session: u64,
    sequence: u64,
    replay: &str,
) -> meridian_server::terminal::TerminalSnapshot {
    meridian_server::terminal::TerminalSnapshot {
        thread_id: thread.id.clone(),
        session,
        rows: 24,
        cols: 80,
        running: true,
        replay: b64(replay),
        sequence,
    }
}

fn terminal_output(thread: &Thread, session: u64, sequence: u64, text: &str) -> ClientUpdate {
    ClientUpdate::Terminal(meridian_server::terminal::TerminalEvent::Output {
        thread_id: thread.id.clone(),
        session,
        sequence,
        data: b64(text),
    })
}

/// The glyphs painted inside the terminal surface, one line per cell row.
fn terminal_screen(harness: &Harness<'_, Shell>) -> String {
    let surface = harness.get_by_label("Terminal output").rect();
    let mut cells = harness
        .output()
        .shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            Shape::Text(text)
                if surface.contains(text.pos) && text.galley.text().chars().count() <= 2 =>
            {
                Some((
                    text.pos.y.round() as i32,
                    text.pos.x.round() as i32,
                    text.galley.text().to_owned(),
                ))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    cells.sort();
    // Bold cells are painted twice, a fraction of a point apart.
    cells.dedup_by(|next, kept| next.0 == kept.0 && (next.1 - kept.1).abs() <= 1);
    let mut screen = String::new();
    let mut row = None;
    for (y, _, glyph) in cells {
        if row.is_some_and(|row| row != y) {
            screen.push('\n');
        }
        row = Some(y);
        screen.push_str(&glyph);
    }
    screen
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
}

fn open_terminal(harness: &mut Harness<'_, Shell>) {
    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(harness, 2);
    harness.state_mut().take_commands();
}

fn terminal_inputs(commands: &[ClientCommand]) -> Vec<Vec<u8>> {
    commands
        .iter()
        .filter_map(|command| match command {
            ClientCommand::TerminalInput(input) => Some(
                base64::Engine::decode(&base64::engine::general_purpose::STANDARD, &input.data)
                    .unwrap(),
            ),
            _ => None,
        })
        .collect()
}

fn key(harness: &mut Harness<'_, Shell>, key: egui::Key) {
    harness.event(egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    });
    steps(harness, 1);
}

#[test]
fn terminal_output_that_races_the_open_reply_is_kept() {
    let (shell, _project, thread) = shell_with_thread("Terminal race test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    // The server took its snapshot at sequence 1; chunk 2 reached the client
    // before the reply did, and chunk 1 is already part of the replay.
    harness
        .state_mut()
        .apply(terminal_output(&thread, 7, 2, "-live"));
    harness
        .state_mut()
        .apply(terminal_output(&thread, 7, 1, "-dup"));
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 7, 1, "replay")),
    });
    steps(&mut harness, 2);
    assert_eq!(terminal_screen(&harness), "replay-live");
}

#[test]
fn a_reopened_terminal_ignores_the_previous_shells_output_and_exit() {
    let (shell, _project, thread) = shell_with_thread("Terminal reopen test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 2, 0, "new$ ")),
    });
    // The closed shell (session 1) is still flushing as it dies.
    harness
        .state_mut()
        .apply(terminal_output(&thread, 1, 40, "old output"));
    harness.state_mut().apply(ClientUpdate::Terminal(
        meridian_server::terminal::TerminalEvent::Exit {
            thread_id: thread.id.clone(),
            session: 1,
            exit_code: Some(129),
            signal: None,
        },
    ));
    steps(&mut harness, 2);
    harness.get_by_label("Live");
    assert_eq!(terminal_screen(&harness), "new$");

    harness.event(egui::Event::Text("x".into()));
    steps(&mut harness, 1);
    assert_eq!(
        terminal_inputs(&harness.state_mut().take_commands()),
        vec![b"x".to_vec()]
    );
}

#[test]
fn tab_escape_and_arrows_reach_the_shell_and_keep_its_focus() {
    let (shell, _project, thread) = shell_with_thread("Terminal keys test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, "$ ")),
    });
    steps(&mut harness, 1);
    for pressed in [
        egui::Key::Tab,
        egui::Key::Escape,
        egui::Key::ArrowUp,
        egui::Key::ArrowDown,
        egui::Key::ArrowLeft,
        egui::Key::ArrowRight,
    ] {
        key(&mut harness, pressed);
    }
    harness.event(egui::Event::Text("y".into()));
    steps(&mut harness, 1);
    assert_eq!(
        terminal_inputs(&harness.state_mut().take_commands()),
        [
            &b"\t"[..],
            b"\x1b",
            b"\x1b[A",
            b"\x1b[B",
            b"\x1b[D",
            b"\x1b[C",
            b"y"
        ]
        .map(<[u8]>::to_vec)
    );
}

#[test]
fn an_exited_shell_takes_no_input_or_resizes_but_still_scrolls() {
    let (shell, _project, thread) = shell_with_thread("Terminal exit test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    let history = (1..=200)
        .map(|line| format!("line-{line}\r\n"))
        .collect::<String>();
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, &history)),
    });
    harness.state_mut().apply(ClientUpdate::Terminal(
        meridian_server::terminal::TerminalEvent::Exit {
            thread_id: thread.id.clone(),
            session: 1,
            exit_code: Some(0),
            signal: None,
        },
    ));
    steps(&mut harness, 2);
    harness.get_by_label("Exited");
    harness.state_mut().take_commands();

    harness.event(egui::Event::Text("ignored".into()));
    key(&mut harness, egui::Key::Enter);
    harness.set_size(egui::vec2(1100.0, 700.0));
    steps(&mut harness, 2);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(
                command,
                ClientCommand::TerminalInput(_) | ClientCommand::ResizeTerminal(_)
            )),
        "an exited shell has no process to write to or resize"
    );

    // A trackpad moves a few points per frame; together they scroll lines.
    let surface = harness.get_by_label("Terminal output").rect();
    harness.event(egui::Event::PointerMoved(surface.center()));
    for _ in 0..30 {
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, 4.0),
            modifiers: egui::Modifiers::NONE,
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Trackpad,
        });
        steps(&mut harness, 1);
    }
    steps(&mut harness, 10);
    harness.get_by_label("Scrollback");
    assert!(!terminal_screen(&harness).contains("line-200"));
}

#[test]
fn the_terminal_button_reveals_a_terminal_hidden_behind_changed_files() {
    let (shell, _project, thread) = shell_with_thread("Terminal reveal test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 0, "kept$ ")),
    });
    harness
        .get_by_role_and_label(Role::Button, "Changed files")
        .click();
    steps(&mut harness, 2);
    assert!(harness.query_by_label("Terminal output").is_none());

    harness
        .get_by_role_and_label(Role::Button, "Terminal")
        .click();
    steps(&mut harness, 2);
    assert!(
        !harness
            .state_mut()
            .take_commands()
            .iter()
            .any(|command| matches!(command, ClientCommand::CloseTerminal(_))),
        "showing a hidden terminal must not end its shell"
    );
    assert_eq!(terminal_screen(&harness), "kept$");
}

#[test]
fn output_lost_during_an_open_fetches_one_more_snapshot_instead_of_many() {
    let (shell, _project, thread) = shell_with_thread("Terminal overflow test");
    let mut harness = harness(shell);
    harness.run();
    open_terminal(&mut harness);
    let reopens = |commands: Vec<ClientCommand>| {
        commands
            .iter()
            .filter(|command| matches!(command, ClientCommand::OpenTerminal(_)))
            .count()
    };
    // The first snapshot is still on its way, so a second request now would
    // only duplicate it; the arrival must be followed by one fresh request.
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    assert_eq!(reopens(harness.state_mut().take_commands()), 0);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 5, "stale")),
    });
    assert_eq!(reopens(harness.state_mut().take_commands()), 1);
    harness.state_mut().apply(ClientUpdate::TerminalOpened {
        thread_id: thread.id.clone(),
        result: Ok(terminal_snapshot(&thread, 1, 9, "current")),
    });
    assert_eq!(reopens(harness.state_mut().take_commands()), 0);
    steps(&mut harness, 2);
    assert_eq!(terminal_screen(&harness), "current");

    // Once attached, lost output asks for exactly one snapshot.
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    harness
        .state_mut()
        .apply(ClientUpdate::TerminalSyncRequired);
    assert_eq!(reopens(harness.state_mut().take_commands()), 1);
}
