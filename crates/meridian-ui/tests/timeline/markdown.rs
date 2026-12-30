use super::chains::chain_harness;
use chrono::{TimeZone, Utc};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::ThreadState;
use meridian_core::ids::ThreadId;
use meridian_ui::theme::Motion;
use meridian_ui::timeline::{self, AgentControl, AgentDrafts, TimelineContext};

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
                parent_item_id: None,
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
                        agent: &mut None,
                        control: AgentControl::none(&mut AgentDrafts::default()),
                        revert: &mut None,
                        forks: Default::default(),
                        rewind: Default::default(),
                        jump_to: None,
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
            parent_item_id: None,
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
                    agent: &mut None,
                    control: AgentControl::none(&mut AgentDrafts::default()),
                    revert: &mut None,
                    forks: Default::default(),
                    rewind: Default::default(),
                    jump_to: None,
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
fn reply_type_separates_headings_prose_and_inline_code_from_the_rail() {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};
    let view = chain_harness(
        RunStatus::Completed,
        vec![
            (
                1,
                TurnItemKind::ToolCall,
                TurnItemStatus::Completed,
                Some("cargo test"),
                None,
            ),
            (
                2,
                TurnItemKind::AssistantMessage,
                TurnItemStatus::Completed,
                None,
                Some("# Verification\n\nRun the suite with `cargo check`."),
            ),
        ],
    );
    let font = |content: &str| {
        view.output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Text(text) => {
                    let job = &text.galley.job;
                    job.sections.iter().find_map(|section| {
                        let range = section.byte_range.start.0..section.byte_range.end.0;
                        job.text[range]
                            .starts_with(content)
                            .then_some(&section.format.font_id)
                    })
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing {content}"))
    };
    let body = font("Run the suite").size;
    assert!(font("Verification").size > body);
    assert!(body > font("Ran").size);
    let code = font("cargo check");
    assert_eq!(code.family, egui::FontFamily::Monospace);
    assert!(code.size < body);
}

#[test]
fn narration_copy_reveals_on_hover_focus_and_feedback_without_moving_text() {
    use meridian_core::domain::{RunStatus, TurnItemKind::*, TurnItemStatus::Completed};
    let mut view = chain_harness(
        RunStatus::Completed,
        vec![
            (
                1,
                AssistantMessage,
                Completed,
                None,
                Some("Inspecting dependencies."),
            ),
            (2, ToolCall, Completed, Some("cargo tree"), None),
        ],
    );
    let button = view.get_by_label("Copy response").rect();
    let message = view.get_by_label("Inspecting dependencies.").rect();
    let visible = |view: &Harness<'_, ThreadState>| {
        let copy = view
            .query_by_label("Copy response")
            .unwrap_or_else(|| view.get_by_label("Copied"));
        assert_eq!(copy.rect(), button);
        assert_eq!(
            view.get_by_label("Inspecting dependencies.").rect(),
            message
        );
        view.output().shapes.iter().any(|entry| {
            matches!(&entry.shape, egui::Shape::Rect(rect)
            if rect.brush.is_some() && button.contains_rect(rect.rect))
        })
    };
    assert!(!visible(&view));
    view.get_by_label("Inspecting dependencies.").hover();
    view.step();
    assert!(visible(&view));
    view.hover_at(egui::pos2(80.0, 300.0));
    view.step();
    assert!(!visible(&view));
    view.get_by_label("Copy response").focus();
    view.step();
    assert!(visible(&view));
    view.get_by_label("Copy response").click_accesskit();
    view.step();
    view.get_by_label("Command: cargo tree").focus();
    view.step();
    view.get_by_label("Copied");
    assert!(visible(&view));
}

fn reply_view(message: &'static str) -> Harness<'static, ThreadState> {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};

    chain_harness(
        RunStatus::Completed,
        vec![(
            1,
            TurnItemKind::AssistantMessage,
            TurnItemStatus::Completed,
            None,
            Some(message),
        )],
    )
}

#[test]
fn mermaid_tracks_the_palette_and_keeps_source_and_copy_available() {
    use egui::{OutputCommand, Shape};
    use meridian_ui::theme;

    let mut view = reply_view(
        "## Architecture\n\n```Mermaid\nflowchart TD\nA[Desktop] --> B[Server]\nB --> C[Store]\n```",
    );
    for palette in [theme::MERIDIAN_DARK, theme::MERIDIAN_LIGHT] {
        theme::apply(&view.ctx, &palette);
        view.step();
        let label = |name: &str| {
            view.output()
                .shapes
                .iter()
                .find_map(|entry| match &entry.shape {
                    Shape::Text(t) if t.galley.job.text == name => {
                        assert_eq!(t.galley.job.sections[0].format.color, palette.text_strong);
                        Some(t.pos.y)
                    }
                    _ => None,
                })
                .expect("diagram label")
        };
        assert!(label("Desktop") < label("Server") && label("Server") < label("Store"));
        assert!(view.output().shapes.iter().any(|entry| matches!(&entry.shape, Shape::Path(path) if path.closed && path.fill == palette.raised)));
    }
    view.get_by_label("Copy code").click();
    view.step();
    assert!(
        view.output()
            .platform_output
            .commands
            .contains(&OutputCommand::CopyText(
                "flowchart TD\nA[Desktop] --> B[Server]\nB --> C[Store]".into()
            ))
    );
    view.get_by_label("Show Mermaid source").click();
    view.step();
    view.step();
    view.get_by_label_contains("A[Desktop]");
    view.get_by_label("Show diagram").click();
    view.step();
    view.step();
    view.get_by_label("Show Mermaid source");
    assert!(view.query_by_label_contains("A[Desktop]").is_none());
}

#[test]
fn mermaid_waits_for_its_closing_fence_and_falls_back_to_code() {
    use meridian_core::domain::TurnItemStatus;
    let mut view = reply_view("~~~mermaid\ngraph LR; A-->B\n");
    view.state_mut().turn_items[0].status = TurnItemStatus::Streaming;
    view.step();
    view.get_by_label_contains("A-->B");
    view.state_mut().turn_items[0]
        .text
        .as_mut()
        .unwrap()
        .push_str("~~~");
    view.step();
    view.get_by_label("Show Mermaid source");
    for text in [
        "```mermaid\nflowchart LR\nA -->\n```",
        "```mermaid\nunknown\nA-->B\n```",
        "```rust\nflowchart LR\nA-->B\n```",
    ] {
        view.state_mut().turn_items[0].text = Some(text.into());
        view.step();
        view.get_by_label("Copy code");
        view.get_by_label_contains("-->");
        assert!(view.query_by_label("Show Mermaid source").is_none());
    }
}

#[test]
fn mermaid_also_renders_in_commonmark_and_sequence_diagrams() {
    let view = reply_view(
        "A note[^1]\n\n```mermaid\nsequenceDiagram\nClient->>Server: Ping\n```\n\n[^1]: Note",
    );
    view.get_by_label("Show Mermaid source");
    assert!(
        view.output()
            .shapes
            .iter()
            .any(|entry| matches!(&entry.shape,egui::Shape::Text(t) if t.galley.job.text=="Ping"))
    );
}

#[test]
fn streaming_panels_fit_their_content_and_stay_inside_the_window() {
    use meridian_core::domain::TurnItemStatus;
    let mut view = reply_view("```mermaid\ngraph LR\nA --> B\n```");
    let panel = |view: &Harness<'_, ThreadState>| {
        let copy = view.get_by_label("Copy code").rect();
        view.output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::Rect(r)
                    if r.fill == meridian_ui::theme::surface() && r.rect.contains_rect(copy) =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("code header inside panel")
    };
    assert!(panel(&view).width() < 300.0);
    view.state_mut().turn_items[0].status = TurnItemStatus::Streaming;
    view.state_mut().turn_items[0].text = Some("```sh\necho".into());
    view.step();
    let small = panel(&view);
    assert!(small.width() < 220.0);
    view.state_mut().turn_items[0]
        .text
        .as_mut()
        .unwrap()
        .push_str(&"x".repeat(200));
    view.step();
    let wide = panel(&view);
    assert!(wide.width() > 550.0 && wide.right() <= 650.0);
    view.set_size(egui::vec2(280.0, 500.0));
    view.step();
    let narrow = panel(&view);
    assert!(narrow.right() <= 280.0 && narrow.height() > wide.height());
}
