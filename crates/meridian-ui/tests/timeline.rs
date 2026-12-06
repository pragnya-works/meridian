use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{Checkpoint, CheckpointFile, CheckpointStatus, ThreadState};
use meridian_core::ids::{CheckpointId, RunId, ThreadId};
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
