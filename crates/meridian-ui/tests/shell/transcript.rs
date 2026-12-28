use super::support::{now, shell_with_thread};
use super::{custom_theme, harness, painted_text, steps};
use egui::accesskit::Role;
use egui::epaint::Shape;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{Thread, TurnItem, TurnItemKind, TurnItemStatus};
use meridian_core::ids::TurnItemId;
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

pub(super) fn markdown_item(thread: &Thread, ordinal: u32, text: impl Into<String>) -> TurnItem {
    TurnItem {
        id: TurnItemId::new(),
        thread_id: thread.id.clone(),
        run_id: None,
        parent_item_id: None,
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
    harness.get_by_label("I should check README.md first.");
    assert!(harness.query_by_label_contains("**").is_none());
    assert!(harness.query_by_label_contains("`").is_none());
}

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
fn long_tool_output_folds_to_its_last_lines_and_opens_in_the_page() {
    let (mut shell, _, thread) = shell_with_thread("Narrow output");
    let output: String = (1..=60)
        .map(|line| format!("output line {line}\n"))
        .collect();
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some("git log -1".to_owned()),
        payload: Some(serde_json::json!({"kind": "execute", "exitCode": 0})),
        ..markdown_item(&thread, 1, output.clone())
    }];
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Command: git log -1")
        .click();
    harness.run();
    let line = |harness: &Harness<'_, Shell>, number: usize| {
        let entry = harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(text) if text.galley.job.text.starts_with("output line 1\n") => Some((
                    text.pos.y + text.galley.rows[number - 1].min_y(),
                    entry.clip_rect,
                )),
                _ => None,
            })
            .expect("tool output");
        (entry.0, entry.1.y_range().contains(entry.0 + 9.0))
    };
    assert!(line(&harness, 60).1, "a command folds to its result");
    assert!(line(&harness, 51).1);
    assert!(!line(&harness, 50).1, "ten lines show while folded");
    assert_eq!(
        harness.query_all_by_role(Role::ScrollBar).count(),
        0,
        "folded output has no scroll area of its own"
    );

    harness.get_by_label("Copy output").click();
    harness.step();
    assert!(
        harness
            .output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(output))
    );

    harness
        .get_by_role_and_label(Role::Button, "Show all 60 lines")
        .click();
    harness.run();
    assert_scroll_bars_hidden(&harness);
    let before = line(&harness, 60).0;
    harness.event(egui::Event::PointerMoved(egui::pos2(640.0, 200.0)));
    harness.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, 2_000.0),
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Wheel,
        modifiers: egui::Modifiers::NONE,
    });
    steps(&mut harness, 12);
    assert!(line(&harness, 60).0 > before, "the page itself scrolls");
    assert!(line(&harness, 1).1, "the first line is on the page");
    assert_scroll_bars_hidden(&harness);
    harness
        .get_by_role_and_label(Role::Button, "Show less")
        .click();
    harness.run();
    assert!(!line(&harness, 1).1);
}

#[test]
fn a_fetched_page_reads_as_text_and_opens_only_web_links() {
    let (mut shell, _, thread) = shell_with_thread("Fetched page");
    let page = "## Related Pages\n\n[Home](https://example.com)\n\n[Local](file:///etc/hosts)\n\n[Relative](src/main.rs)\n\n\n";
    shell.model.thread.as_mut().unwrap().turn_items = vec![TurnItem {
        kind: TurnItemKind::ToolCall,
        title: Some("Fetch URL".to_owned()),
        payload: Some(serde_json::json!({"kind": "fetch"})),
        ..markdown_item(&thread, 1, page)
    }];
    let mut harness = harness(shell);
    harness.run();
    harness
        .get_by_role_and_label(Role::Button, "Fetch: Fetch URL")
        .click();
    harness.run();
    harness.get_by_label("Related Pages");
    assert!(harness.query_by_label_contains("##").is_none());
    for (link, opens) in [
        ("Home", Some("https://example.com")),
        ("Local", None),
        ("Relative", None),
    ] {
        harness.get_by_role_and_label(Role::Link, link).click();
        harness.step();
        let opened = harness
            .output()
            .platform_output
            .commands
            .iter()
            .find_map(|command| match command {
                egui::OutputCommand::OpenUrl(open) => Some(open.url.clone()),
                _ => None,
            });
        assert_eq!(opened.as_deref(), opens, "{link}");
        harness.step();
        assert!(harness.query_by_label("Close file viewer").is_none());
    }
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
