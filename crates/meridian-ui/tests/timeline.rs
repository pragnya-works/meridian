use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{Checkpoint, CheckpointFile, CheckpointStatus, ThreadState};
use meridian_core::ids::{CheckpointId, RunId, ThreadId};
use meridian_ui::theme::Motion;
use meridian_ui::timeline::{self, TimelineContext};

#[test]
fn message_actions_copy_source_text_and_show_rates_only_when_complete() {
    use chrono::TimeDelta;
    use egui::OutputCommand;
    use meridian_core::domain::{
        AssistantStreamTiming, Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus,
    };
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let message = |ordinal, kind, status, text: &str| TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: None,
        ordinal,
        kind,
        status,
        title: None,
        text: Some(text.to_owned()),
        payload: None,
        created_at: now,
        updated_at: now,
    };
    let user = "Preserve my line breaks.\nবাংলা";
    let first = "Hello";
    let streaming = "Hello **world**";
    let completed = "Hello **world**\n\n```sh\ncargo test --workspace\n```";
    let payload = |text: &str, elapsed_ms| {
        Some(serde_json::json!({ "stream_timing": AssistantStreamTiming {
            first_chunk_bytes: first.len(),
            streamed_bytes: text.len(),
            elapsed_ms,
        }}))
    };
    let state = ThreadState {
        turn_items: vec![
            message(
                1,
                TurnItemKind::UserMessage,
                TurnItemStatus::Completed,
                user,
            ),
            message(
                2,
                TurnItemKind::AssistantMessage,
                TurnItemStatus::Streaming,
                first,
            ),
        ],
        ..ThreadState::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(540.0, 620.0))
        .with_step_dt(1.0 / 60.0)
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        );
    assert!(harness.query_by_label_contains("tok/s").is_none());
    harness
        .get_by_role_and_label(Role::Button, "Copy message")
        .click();
    harness.step();
    assert!(
        harness
            .output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText(user.into()))
    );

    let reply = &mut harness.state_mut().turn_items[1];
    reply.text = Some(streaming.to_owned());
    reply.payload = payload(streaming, 500);
    harness.step();
    assert!(harness.query_by_label_contains("tok/s").is_none());
    harness.get_by_role_and_label(Role::Button, "Copied");

    let reply = &mut harness.state_mut().turn_items[1];
    reply.text = Some(completed.to_owned());
    reply.status = TurnItemStatus::Completed;
    reply.payload = payload(streaming, 500);
    reply.updated_at = now + TimeDelta::minutes(2);
    harness.step();
    harness.get_by_label("≈6.0 tok/s");
    harness
        .get_by_role_and_label(Role::Button, "Copy response")
        .click();
    harness.step();
    assert!(
        harness
            .output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText(completed.into()))
    );
    harness.step();
    assert_eq!(
        harness
            .query_all_by_role_and_label(Role::Button, "Copied")
            .count(),
        2
    );
    let copy_code = harness.get_by_role_and_label(Role::Button, "Copy code");
    let code_button = copy_code.rect();
    assert_eq!(code_button.height(), 24.0);
    let card = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect)
                if rect.fill == meridian_ui::theme::code()
                    && rect.rect.contains_rect(code_button) =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("copy stays inside the code card");
    assert!((card.right() - code_button.right() - (code_button.top() - card.top())).abs() <= 1.0);
    copy_code.click();
    harness.step();
    assert!(
        harness
            .output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText("cargo test --workspace".into()))
    );
    harness.step();
    assert_eq!(
        harness
            .get_by_role_and_label(Role::Button, "Code copied")
            .rect(),
        code_button
    );

    let batched = "Hello world";
    let finished_at = now + TimeDelta::milliseconds(500);
    let run_id = RunId::new();
    let state = harness.state_mut();
    state.runs.push(Run {
        id: run_id.clone(),
        thread_id: thread_id.clone(),
        ordinal: 1,
        status: RunStatus::Completed,
        trigger_message_id: None,
        root_node_id: None,
        created_at: now - TimeDelta::minutes(1),
        started_at: Some(now),
        completed_at: Some(finished_at),
        error: None,
        metadata: Default::default(),
    });
    let mut reply = message(
        3,
        TurnItemKind::AssistantMessage,
        TurnItemStatus::Completed,
        batched,
    );
    reply.run_id = Some(run_id);
    reply.payload = Some(serde_json::json!({ "stream_timing": AssistantStreamTiming {
        first_chunk_bytes: batched.len(),
        streamed_bytes: batched.len(),
        elapsed_ms: 0,
    }}));
    state.turn_items.push(reply);
    for (ordinal, status) in [(4, TurnItemStatus::Failed), (5, TurnItemStatus::Cancelled)] {
        let mut partial = message(ordinal, TurnItemKind::AssistantMessage, status, streaming);
        partial.payload = payload(streaming, 500);
        state.turn_items.push(partial);
    }
    let mut legacy = message(
        6,
        TurnItemKind::AssistantMessage,
        TurnItemStatus::Completed,
        "No timestamps",
    );
    legacy.updated_at = finished_at;
    state.turn_items.push(legacy);
    harness.run();
    harness.get_by_label("≈6.0 tok/s");
    harness.get_by_label("≈4.0 tok/s avg");
    assert_eq!(harness.query_all_by_label_contains("tok/s").count(), 2);
}

#[test]
fn timeline_shows_file_changes_and_failures_but_not_empty_checkpoints() {
    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let checkpoint = |ordinal| Checkpoint {
        id: CheckpointId::new(),
        thread_id: thread_id.clone(),
        run_id: RunId::new(),
        ordinal,
        status: CheckpointStatus::Completed,
        commit_id: Some("head".to_owned()),
        parent_commit_id: Some("head".to_owned()),
        files: vec![],
        diff: Some(String::new()),
        error: None,
        created_at: now,
        folders: vec![],
    };
    let mut state = ThreadState {
        checkpoints: vec![checkpoint(1)],
        ..ThreadState::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_wait_for_pending_images(false)
        .build_ui_state(
            move |ui, state| {
                let ctx = ui.ctx();
                if !styled {
                    meridian_ui::theme::install(ctx);
                    styled = true;
                    ctx.request_discard("fonts become active on the next pass");
                    return;
                }
                egui::CentralPanel::default().show(ui, |ui| {
                    timeline::show(
                        ui,
                        state,
                        &mut TimelineContext {
                            toggled: &mut toggled,
                            markdown: &mut markdown,
                            commands: &mut commands,
                            preview: &mut None,
                            preview_jobs: &Default::default(),
                            file_selection: &mut file_selection,
                            now,
                            motion: Motion::Full,
                        },
                    );
                });
            },
            state.clone(),
        );
    assert!(harness.query_by_role(Role::Button).is_none());

    let mut changed = checkpoint(2);
    changed.commit_id = Some("new-head".to_owned());
    // Binary and mode-only changes have no line additions or deletions.
    changed.files.push(CheckpointFile {
        path: "logo.png".to_owned(),
        added_lines: 0,
        removed_lines: 0,
    });
    changed.diff = Some("Binary files a/logo.png and b/logo.png differ".to_owned());
    let mut failed = checkpoint(3);
    failed.status = CheckpointStatus::Failed;
    failed.error = Some("Git could not read the workspace".to_owned());
    state.checkpoints.extend([changed, failed]);
    *harness.state_mut() = state;
    harness.run();

    assert_eq!(harness.query_all_by_role(Role::Button).count(), 2);
    assert!(harness.query_by_label_contains("Binary files").is_none());
    harness
        .get_by_role_and_label(Role::Button, "1 file changed")
        .click();
    harness.run();
    harness.get_by_label_contains("Binary files");

    harness
        .get_by_role_and_label(Role::Button, "File changes unavailable")
        .click();
    harness.run();
    harness.get_by_label("Git could not read the workspace");
}

#[test]
fn user_messages_anchor_to_the_right_and_keep_left_aligned_text() {
    use egui::epaint::Shape;
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let prompt = "A user prompt long enough to wrap across the transcript column and expose whether the message card is anchored to the left or right edge.";
    let thread_id = ThreadId::new();
    let item = |ordinal, kind, text: &str| TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: None,
        ordinal,
        kind,
        status: TurnItemStatus::Completed,
        title: None,
        text: Some(text.to_owned()),
        payload: None,
        created_at: now,
        updated_at: now,
    };
    let state = ThreadState {
        turn_items: vec![
            item(1, TurnItemKind::UserMessage, prompt),
            item(2, TurnItemKind::AssistantMessage, "Assistant reply"),
        ],
        ..Default::default()
    };
    let mut styled = false;
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let edge = std::cell::Cell::new(0.0);
    let edge_ref = &edge;
    let harness = Harness::builder()
        .with_size(egui::vec2(540.0, 180.0))
        .build_ui(move |ui| {
            if !styled {
                meridian_ui::theme::install(ui.ctx());
                styled = true;
                ui.ctx().request_discard("installing fonts");
                return;
            }
            edge_ref.set(ui.available_rect_before_wrap().right());
            timeline::show(
                ui,
                &state,
                &mut TimelineContext {
                    toggled: &mut toggled,
                    markdown: &mut markdown,
                    commands: &mut commands,
                    preview: &mut None,
                    preview_jobs: &Default::default(),
                    file_selection: &mut file_selection,
                    now,
                    motion: Motion::Full,
                },
            );
        });

    let bubble = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Rect(rect) if rect.fill == meridian_ui::theme::surface_hover() => {
                Some(rect.rect)
            }
            _ => None,
        })
        .expect("the user message bubble renders");
    let text = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text.starts_with("A user prompt") => Some(text),
            _ => None,
        })
        .expect("the user message text renders");

    let assistant = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text == "Assistant reply" => Some(text),
            _ => None,
        })
        .expect("the assistant message text renders");

    assert!(
        (bubble.right() - edge.get()).abs() <= 1.0 && bubble.left() > assistant.pos.x,
        "user bubble should end at the right edge, got {bubble:?}"
    );
    assert!(
        (text.pos.x - (bubble.left() + 14.0)).abs() <= 1.0,
        "user text should keep its normal left-to-right inset, got text x={} and bubble x={}",
        text.pos.x,
        bubble.left()
    );
    let copy = harness.get_by_role_and_label(Role::Button, "Copy message");
    assert!(
        (copy.rect().right() - bubble.right()).abs() <= 1.0,
        "copy action should align with the right edge of the user bubble"
    );
}

#[test]
fn markdown_list_markers_align_with_the_first_line_at_both_display_scales() {
    use egui::epaint::Shape;
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    for scale in [1.0, 2.0] {
        let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
        let state = ThreadState {
            turn_items: vec![TurnItem {
                id: TurnItemId::new(),
                thread_id: ThreadId::new(),
                run_id: None,
                ordinal: 1,
                kind: TurnItemKind::AssistantMessage,
                status: TurnItemStatus::Completed,
                title: None,
                text: Some(
                    "- Project summary\n  - Nested details with a description long enough to wrap inside the window\n- Source links\n\n9. First numbered entry\n10. Next numbered entry".to_owned(),
                ),
                payload: None,
                created_at: now,
                updated_at: now,
            }],
            ..Default::default()
        };
        let mut styled = false;
        let mut toggled = Default::default();
        let mut markdown = Default::default();
        let mut commands = Vec::new();
        let mut file_selection = None;
        let harness = Harness::builder()
            .with_size(egui::vec2(280.0, 260.0))
            .with_pixels_per_point(scale)
            .build_ui(move |ui| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    &state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            });
        let shapes = &harness.output().shapes;
        let text_shape = |prefix: &str| {
            shapes
                .iter()
                .find_map(|entry| match &entry.shape {
                    Shape::Text(text) if text.galley.job.text.starts_with(prefix) => Some(text),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("expected {prefix}"))
        };
        let first_line_center = |prefix: &str| {
            let text = text_shape(prefix);
            let row = &text.galley.rows[0];
            text.pos.y + row.pos.y + row.visuals.mesh_bounds.center().y
        };
        let bullets = shapes
            .iter()
            .filter_map(|entry| match &entry.shape {
                Shape::Circle(circle) => Some(circle.center),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(bullets.len(), 3);
        assert!(bullets[1].x > bullets[0].x);
        assert!(text_shape("Nested details").galley.rows.len() > 1);
        for (marker, title) in
            bullets
                .iter()
                .zip(["Project summary", "Nested details", "Source links"])
        {
            let offset = (marker.y - first_line_center(title)).abs();
            assert!(offset <= 1.5, "{title} at {scale}×: {offset} points");
        }
        for (marker, title) in [
            ("9.", "First numbered entry"),
            ("10.", "Next numbered entry"),
        ] {
            let offset = (first_line_center(marker) - first_line_center(title)).abs();
            assert!(offset <= 1.5, "{title} at {scale}×: {offset} points");
        }
    }
}

#[test]
fn markdown_shapes_bengali_in_mixed_language_messages() {
    use egui::epaint::Shape;
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let state = ThreadState {
        turn_items: vec![TurnItem {
            id: TurnItemId::new(),
            thread_id: ThreadId::new(),
            run_id: None,
            ordinal: 1,
            kind: TurnItemKind::AssistantMessage,
            status: TurnItemStatus::Completed,
            title: None,
            text: Some(
                "**আমি তোমাকে ভালোবাসি** — I love you.\n\n- ক্ষ (a Bengali conjunct)".to_owned(),
            ),
            payload: None,
            created_at: now,
            updated_at: now,
        }],
        ..Default::default()
    };
    let mut styled = false;
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let harness = Harness::builder()
        .with_size(egui::vec2(540.0, 160.0))
        .with_pixels_per_point(2.0)
        .build_ui(move |ui| {
            if !styled {
                meridian_ui::theme::install(ui.ctx());
                styled = true;
                ui.ctx().request_discard("installing fonts");
                return;
            }
            assert!(ui.fonts_mut(|fonts| {
                fonts.has_glyphs(&meridian_ui::theme::body(14.0), "আমি তোমাকে ভালোবাসি ক্ষ")
            }));
            timeline::show(
                ui,
                &state,
                &mut TimelineContext {
                    toggled: &mut toggled,
                    markdown: &mut markdown,
                    commands: &mut commands,
                    preview: &mut None,
                    preview_jobs: &Default::default(),
                    file_selection: &mut file_selection,
                    now,
                    motion: Motion::Full,
                },
            );
        });
    let conjunct = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            Shape::Text(text) if text.galley.job.text.starts_with("ক্ষ") => Some(text),
            _ => None,
        })
        .expect("the list item renders as text");
    let painted_glyphs = conjunct.galley.rows[0]
        .glyphs
        .iter()
        .filter(|glyph| matches!(glyph.chr, 'ক' | '্' | 'ষ') && !glyph.uv_rect.is_nothing())
        .count();
    assert_eq!(painted_glyphs, 1, "ক্ষ should render as a single conjunct");
}

#[test]
fn consecutive_tool_calls_share_one_rail_and_details_align_with_their_text() {
    use meridian_core::domain::{TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let tool = |ordinal, title: &str, payload| TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: None,
        ordinal,
        kind: TurnItemKind::ToolCall,
        status: TurnItemStatus::Completed,
        title: Some(title.to_owned()),
        text: Some("ok".to_owned()),
        payload: Some(payload),
        created_at: now,
        updated_at: now,
    };
    let state = ThreadState {
        turn_items: vec![
            tool(1, "README.md", serde_json::json!({"kind": "read"})),
            tool(
                2,
                "cargo fmt --all",
                serde_json::json!({"kind": "execute", "exitCode": 0}),
            ),
        ],
        ..ThreadState::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(640.0, 400.0))
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        );
    let read = harness
        .get_by_role_and_label(Role::Button, "Read files: README.md")
        .rect();
    let run = harness
        .get_by_role_and_label(Role::Button, "Command: cargo fmt --all")
        .rect();
    assert_eq!((read.left(), read.width()), (run.left(), run.width()));
    let rail = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            egui::Shape::LineSegment { points, .. }
                if points[0].x == points[1].x
                    && points[0].y > read.center().y
                    && points[1].y < run.center().y =>
            {
                Some(points[0].x)
            }
            _ => None,
        })
        .expect("a hairline joins the two tool icons");
    let glyph_centers = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect)
                if rect.brush.is_some()
                    && (read.contains_rect(rect.rect) || run.contains_rect(rect.rect)) =>
            {
                Some(rect.rect.center().x)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(glyph_centers.len(), 4, "two tool icons and two carets");
    assert!(glyph_centers.contains(&rail));

    harness
        .get_by_role_and_label(Role::Button, "Command: cargo fmt --all")
        .click();
    harness.run();
    let exit = harness.get_by_label("Exit code 0").rect();
    let verb = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            egui::Shape::Text(text) if text.galley.job.text == "Ran" => Some(text.pos.x),
            _ => None,
        })
        .expect("the command row reads as a verb and its target");
    assert_eq!(exit.left(), verb);
    assert!(exit.top() >= run.bottom() + 4.0);
}

#[test]
fn a_running_turn_shows_the_pixel_loader_beside_a_shimmering_label_and_timer() {
    use chrono::TimeDelta;
    use meridian_core::domain::{Run, RunStatus};

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let state = ThreadState {
        runs: vec![Run {
            id: RunId::new(),
            thread_id: ThreadId::new(),
            ordinal: 1,
            status: RunStatus::Running,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now - TimeDelta::milliseconds(65_320),
            started_at: Some(now - TimeDelta::seconds(65)),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }],
        ..ThreadState::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(540.0, 200.0))
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        );
    harness.step();
    harness.step();
    let label = harness.get_by_label("Waiting for agent response").rect();
    let timer = harness.get_by_label("1m 5.3s").rect();
    assert!(
        (timer.left() - label.right() - 10.0).abs() < 0.5,
        "label and timer sit 10pt apart"
    );
    let shapes = &harness.output().shapes;
    assert!(
        !shapes
            .iter()
            .any(|entry| matches!(entry.shape, egui::Shape::Ellipse(_))),
        "the turning globe is gone"
    );
    let cells: Vec<egui::Rect> = shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect) if rect.rect.size() == egui::Vec2::splat(4.0) => {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect();
    assert_eq!(cells.len(), 9, "a 3×3 pixel grid");
    let grid = cells
        .iter()
        .fold(egui::Rect::NOTHING, |grid, cell| grid.union(*cell));
    assert!((grid.width() - 15.0).abs() <= 1.0 && (grid.height() - 15.0).abs() <= 1.0);
    // The grid sits on the rail node, 20pt left of where the text column starts.
    let node = egui::pos2(label.left() - 20.0, label.center().y);
    assert!(
        (grid.center() - node).abs().max_elem() <= 1.0,
        "{grid:?} off node {node:?}"
    );
}

fn streaming_chain_harness(assistant_text: &str) -> Harness<'static, ThreadState> {
    use chrono::TimeDelta;
    use meridian_core::domain::{Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let item = |ordinal, kind, status, title: Option<&str>, text: Option<&str>, payload| TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        ordinal,
        kind,
        status,
        title: title.map(str::to_owned),
        text: text.map(str::to_owned),
        payload,
        created_at: now,
        updated_at: now,
    };
    let state = ThreadState {
        runs: vec![Run {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            ordinal: 1,
            status: RunStatus::Running,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now - TimeDelta::seconds(20),
            started_at: Some(now - TimeDelta::seconds(19)),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }],
        turn_items: vec![
            item(
                1,
                TurnItemKind::Reasoning,
                TurnItemStatus::Completed,
                None,
                Some("thinking"),
                None,
            ),
            item(
                2,
                TurnItemKind::AssistantMessage,
                TurnItemStatus::Streaming,
                None,
                Some(assistant_text),
                None,
            ),
            item(
                3,
                TurnItemKind::ToolCall,
                TurnItemStatus::Completed,
                Some("ls ./"),
                Some("ok"),
                Some(serde_json::json!({"kind":"execute","exitCode":0})),
            ),
            item(
                4,
                TurnItemKind::ToolCall,
                TurnItemStatus::Completed,
                Some("Searched web for Shubhojeet Bera"),
                Some("ok"),
                Some(serde_json::json!({"kind":"fetch"})),
            ),
            item(
                5,
                TurnItemKind::Reasoning,
                TurnItemStatus::Streaming,
                None,
                Some("thinking"),
                None,
            ),
        ],
        ..Default::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    Harness::builder()
        .with_size(egui::vec2(650.0, 500.0))
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        )
}

#[test]
fn streaming_text_chains_into_the_first_tool_without_response_footer_spacing() {
    let harness = streaming_chain_harness(
        "I'll start by checking the workspace for existing context about you, and searching the web for your public presence in parallel.",
    );
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Copy response")
            .is_none()
    );
    let assistant = harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            egui::Shape::Text(text) if text.galley.job.text.starts_with("I'll start") => {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        })
        .expect("the assistant text renders");
    let tool = harness
        .get_by_role_and_label(Role::Button, "Command: ls ./")
        .rect();
    assert!(
        (tool.top() - assistant.bottom() - 14.0).abs() <= 0.01,
        "assistant bottom {:?}, first tool {tool:?}",
        assistant.bottom()
    );
    let reasoning = harness
        .get_by_role_and_label(Role::Button, "Thought briefly")
        .rect();
    assert!(
        (assistant.top() - reasoning.bottom() - 16.0).abs() <= 0.01,
        "reasoning row {reasoning:?}, assistant top {:?}",
        assistant.top()
    );
}

#[test]
fn a_terminal_code_block_does_not_inflate_the_chain_gap() {
    let harness = streaming_chain_harness("Here is the command:\n\n```sh\ncargo test\n```");
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Copy response")
            .is_none()
    );
    let code = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect) if rect.fill == meridian_ui::theme::code() => Some(rect.rect),
            _ => None,
        })
        .fold(egui::Rect::NOTHING, |outer, rect| outer.union(rect));
    assert!(code.is_finite(), "the terminal code panel renders");
    let tool = harness
        .get_by_role_and_label(Role::Button, "Command: ls ./")
        .rect();
    assert!(
        (tool.top() - code.bottom() - 12.0).abs() <= 0.01,
        "code bottom {:?}, first tool {tool:?}",
        code.bottom()
    );
}

#[test]
fn a_terminal_table_does_not_inflate_the_chain_gap() {
    let harness = streaming_chain_harness(
        "Here is the table:\n\n| Crate | Role |\n|:--|--:|\n| `core` | **pure** |",
    );
    assert!(
        harness
            .query_by_role_and_label(Role::Button, "Copy response")
            .is_none()
    );
    let table = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect)
                if rect.stroke.width == 1.0
                    && rect.stroke.color == meridian_ui::theme::border()
                    && rect.rect.width() > 500.0 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .fold(egui::Rect::NOTHING, |outer, rect| outer.union(rect));
    assert!(table.is_finite(), "the terminal table renders");
    let tool = harness
        .get_by_role_and_label(Role::Button, "Command: ls ./")
        .rect();
    assert!(
        (tool.top() - table.bottom() - 12.0).abs() <= 0.01,
        "table bottom {:?}, first tool {tool:?}",
        table.bottom()
    );
}

type ChainItemSpec = (
    u32,
    meridian_core::domain::TurnItemKind,
    meridian_core::domain::TurnItemStatus,
    Option<&'static str>,
    Option<&'static str>,
);

fn chain_harness(
    run_status: meridian_core::domain::RunStatus,
    items: Vec<ChainItemSpec>,
) -> Harness<'static, ThreadState> {
    use chrono::TimeDelta;
    use meridian_core::domain::{Run, TurnItem};
    use meridian_core::ids::TurnItemId;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let run_id = RunId::new();
    let items = items
        .into_iter()
        .map(|(ordinal, kind, status, title, text)| {
            let tool = matches!(kind, meridian_core::domain::TurnItemKind::ToolCall);
            TurnItem {
                id: TurnItemId::new(),
                thread_id: meridian_core::ids::ThreadId::new(),
                run_id: Some(run_id.clone()),
                ordinal,
                kind,
                status,
                title: title.map(str::to_owned),
                text: text.map(str::to_owned),
                payload: tool.then(|| serde_json::json!({"kind":"execute","exitCode":0})),
                created_at: now,
                updated_at: now,
            }
        })
        .collect();
    let state = ThreadState {
        runs: vec![Run {
            id: run_id,
            thread_id: meridian_core::ids::ThreadId::new(),
            ordinal: 1,
            status: run_status,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now - TimeDelta::seconds(20),
            started_at: Some(now - TimeDelta::seconds(19)),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }],
        turn_items: items,
        ..Default::default()
    };
    let mut toggled = Default::default();
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    Harness::builder()
        .with_size(egui::vec2(650.0, 500.0))
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        )
}

fn text_shape_bounds(harness: &Harness<'_, ThreadState>, prefix: &str) -> Option<(f32, f32)> {
    harness
        .output()
        .shapes
        .iter()
        .find_map(|entry| match &entry.shape {
            egui::Shape::Text(text) if text.galley.job.text.starts_with(prefix) => {
                let rect = text.visual_bounding_rect();
                Some((rect.top(), rect.bottom()))
            }
            _ => None,
        })
}

#[test]
fn streaming_text_chains_into_the_working_row_like_a_tool_row() {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};

    // The working row uses the same 32px rail row as tool rows, so the visual
    // gap from streaming text to its centered label must match the equivalent
    // text-to-tool transition exactly: 14px of layout spacing plus the row's
    // internal centering.
    let harness = chain_harness(
        RunStatus::Running,
        vec![(
            1,
            TurnItemKind::AssistantMessage,
            TurnItemStatus::Streaming,
            None,
            Some("Checking the workspace now."),
        )],
    );
    let text = text_shape_bounds(&harness, "Checking").expect("assistant text");
    let working = text_shape_bounds(&harness, "Working").expect("working label");
    assert!(
        (working.0 - text.1 - 25.5).abs() <= 0.01,
        "assistant bottom {:?}, working label top {:?}",
        text.1,
        working.0
    );
    assert!(harness.query_by_label("Copy response").is_none());

    // Reference: the same transition into a tool row measures identically.
    let reference = chain_harness(
        RunStatus::Running,
        vec![
            (
                1,
                TurnItemKind::AssistantMessage,
                TurnItemStatus::Streaming,
                None,
                Some("Checking the workspace now."),
            ),
            (
                2,
                TurnItemKind::ToolCall,
                TurnItemStatus::Completed,
                Some("ls ./"),
                Some("ok"),
            ),
        ],
    );
    let text = text_shape_bounds(&reference, "Checking").expect("assistant text");
    let tool_label = text_shape_bounds(&reference, "Ran").expect("tool label");
    assert!(
        (tool_label.0 - text.1 - 25.5).abs() <= 0.01,
        "assistant bottom {:?}, tool label top {:?}",
        text.1,
        tool_label.0
    );
}

#[test]
fn the_response_footer_waits_for_the_run_to_settle() {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};

    // A completed message in a still-active run must not insert the footer
    // into the chain: no copy row, and the following tool keeps continuation
    // spacing.
    let active = chain_harness(
        RunStatus::Running,
        vec![
            (
                1,
                TurnItemKind::AssistantMessage,
                TurnItemStatus::Completed,
                None,
                Some("First I will check the workspace."),
            ),
            (
                2,
                TurnItemKind::ToolCall,
                TurnItemStatus::Completed,
                Some("ls ./"),
                Some("ok"),
            ),
        ],
    );
    assert!(active.query_by_label("Copy response").is_none());
    let text = text_shape_bounds(&active, "First I will").expect("assistant text");
    let tool = active
        .get_by_role_and_label(Role::Button, "Command: ls ./")
        .rect();
    assert!(
        (tool.top() - text.1 - 14.0).abs() <= 0.01,
        "assistant bottom {:?}, first tool {tool:?}",
        text.1
    );

    // Once the run settles, the footer appears as before.
    let settled = chain_harness(
        RunStatus::Completed,
        vec![(
            1,
            TurnItemKind::AssistantMessage,
            TurnItemStatus::Completed,
            None,
            Some("First I will check the workspace."),
        )],
    );
    settled.get_by_role_and_label(Role::Button, "Copy response");
}

#[test]
fn every_rail_row_keeps_one_pitch_and_expanded_details_are_never_empty() {
    use meridian_core::domain::{Run, RunStatus, TurnItem, TurnItemKind, TurnItemStatus};
    use meridian_core::ids::TurnItemId;
    use serde_json::json;
    use std::collections::HashSet;

    let now = Utc.with_ymd_and_hms(2026, 1, 1, 12, 0, 0).unwrap();
    let thread_id = ThreadId::new();
    let run_id = RunId::new();
    let item = |ordinal, kind, status, title: Option<&str>, text: Option<&str>, payload| TurnItem {
        id: TurnItemId::new(),
        thread_id: thread_id.clone(),
        run_id: Some(run_id.clone()),
        ordinal,
        kind,
        status,
        title: title.map(str::to_owned),
        text: text.map(str::to_owned),
        payload,
        created_at: now,
        updated_at: now,
    };
    use TurnItemKind::{Reasoning, ToolCall};
    use TurnItemStatus::{Completed, Streaming};
    // Rows whose labels, carets and meta all differ: none may change the
    // row's height or the gap to the next one.
    let items = vec![
        item(
            1,
            ToolCall,
            Completed,
            Some("Invoked skill a"),
            None,
            Some(json!({"kind": "other"})),
        ),
        item(
            2,
            ToolCall,
            Completed,
            Some("Invoked skill b"),
            None,
            Some(json!({"kind": "other"})),
        ),
        item(3, Reasoning, Completed, None, Some("a thought"), None),
        item(4, Reasoning, Completed, None, None, None),
        item(5, Reasoning, Completed, None, Some("another"), None),
        item(
            6,
            ToolCall,
            Completed,
            Some("Ran gh"),
            Some("Exited with code 0"),
            Some(json!({"kind": "execute"})),
        ),
        item(
            7,
            ToolCall,
            Streaming,
            Some("Ran sleep, gh"),
            None,
            Some(json!({"kind": "execute"})),
        ),
        item(
            8,
            ToolCall,
            Streaming,
            Some("shell"),
            None,
            Some(json!({"kind": "read"})),
        ),
    ];
    let open = HashSet::from([items[5].id.to_string(), items[6].id.to_string()]);
    let state = ThreadState {
        runs: vec![Run {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            ordinal: 1,
            status: RunStatus::Running,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now - chrono::TimeDelta::seconds(20),
            started_at: Some(now - chrono::TimeDelta::seconds(19)),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        }],
        turn_items: items,
        ..Default::default()
    };
    let mut toggled = open;
    let mut markdown = Default::default();
    let mut commands = Vec::new();
    let mut file_selection = None;
    let mut styled = false;
    let mut harness = Harness::builder()
        .with_size(egui::vec2(650.0, 800.0))
        .build_ui_state(
            move |ui, state| {
                if !styled {
                    meridian_ui::theme::install(ui.ctx());
                    egui_extras::install_image_loaders(ui.ctx());
                    styled = true;
                    ui.ctx().request_discard("installing fonts");
                    return;
                }
                timeline::show(
                    ui,
                    state,
                    &mut TimelineContext {
                        toggled: &mut toggled,
                        markdown: &mut markdown,
                        commands: &mut commands,
                        preview: &mut None,
                        preview_jobs: &Default::default(),
                        file_selection: &mut file_selection,
                        now,
                        motion: Motion::Full,
                    },
                );
            },
            state,
        );
    harness.step();
    let texts = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Text(text) if !text.galley.job.text.is_empty() => {
                let row = &text.galley.rows[0];
                let baseline = text.pos.y
                    + row.pos.y
                    + row.row.glyphs.first().map_or(0.0, |glyph| glyph.pos.y);
                Some((
                    text.galley.job.text.clone(),
                    text.pos.x,
                    baseline,
                    text.visual_bounding_rect(),
                ))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let find = |label: &str| {
        texts
            .iter()
            .find(|(text, ..)| text == label)
            .unwrap_or_else(|| {
                panic!(
                    "{label:?} is painted in {:?}",
                    texts.iter().map(|t| &t.0).collect::<Vec<_>>()
                )
            })
    };
    let text_x = find("Invoked skill a").1;
    let rows = texts
        .iter()
        .filter(|(text, x, ..)| {
            *x == text_x
                && [
                    "Invoked skill",
                    "Thought briefly",
                    "Ran",
                    "Running",
                    "Reading",
                    "Working",
                ]
                .iter()
                .any(|lead| text.starts_with(lead))
        })
        .map(|(_, _, baseline, _)| *baseline)
        .collect::<Vec<_>>();
    assert_eq!(rows.len(), 9, "every rail row paints its lead label");

    // Collapsed rows abut at exactly the 32pt row height.
    for (index, pair) in rows.windows(2).enumerate() {
        if [2, 5, 6].contains(&index) {
            continue;
        }
        assert_eq!(
            pair[1] - pair[0],
            32.0,
            "rows {index} and {} in {rows:?}",
            index + 1
        );
    }

    // Every hairline between abutting rows is the same length.
    let hairlines = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::LineSegment { points, .. } if points[0].x == points[1].x => {
                Some(points[1].y - points[0].y)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        hairlines.iter().filter(|length| **length == 8.0).count(),
        6,
        "{hairlines:?}"
    );

    // The row supplies the verb, so an agent's "Ran" title is not repeated,
    // and a mono target shares the verb's baseline.
    assert!(texts.iter().all(|(text, ..)| !text.starts_with("Ran ")));
    assert_eq!(find("Ran").2, find("gh").2);
    assert_eq!(find("Running").2, find("sleep, gh").2);
    assert_eq!(find("Working").2, find("20.0s").2);

    // An expanded command with no output, exit code or cwd still shows the
    // command, with the same space above the details as below them.
    let code_panels = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect)
                if rect.fill == meridian_ui::theme::code() && rect.rect.width() > 300.0 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    let [output, command] = code_panels.as_slice() else {
        panic!("expected the output and command panels, got {code_panels:?}");
    };
    let row = harness
        .get_by_role_and_label(Role::Button, "Command: sleep, gh")
        .rect();
    assert_eq!(row.height(), 32.0);
    assert_eq!(command.top() - row.bottom(), 4.0);
    let label_offset = find("Running").2 - row.top();
    assert_eq!(find("Reading").2 - label_offset - command.bottom(), 4.0);
    let ran = find("Ran").3;
    let output_label = find("Output").3;
    assert!(
        output_label.top() - ran.bottom() <= 20.0,
        "no empty line above the output"
    );
    assert!(output.top() - output_label.bottom() <= 8.0);
}
