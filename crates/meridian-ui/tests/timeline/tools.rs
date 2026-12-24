use super::chains::chain_harness;
use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::ThreadState;
use meridian_core::ids::{RunId, ThreadId};
use meridian_ui::theme::Motion;
use meridian_ui::timeline::{self, AgentControl, AgentDrafts, TimelineContext};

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
        parent_item_id: None,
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
                        agent: &mut None,
                        control: AgentControl::none(&mut AgentDrafts::default()),
                        revert: &mut None,
                        jump_to: None,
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
    let rail = |harness: &Harness<'_, ThreadState>| {
        harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                egui::Shape::LineSegment { points, .. } if points[0].x == points[1].x => {
                    Some((points[0].x, points[0].y, points[1].y))
                }
                _ => None,
            })
    };
    assert_eq!(rail(&harness), None, "no stubs between collapsed rows");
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

    harness
        .get_by_role_and_label(Role::Button, "Read files: README.md")
        .click();
    harness.run();
    let run = harness
        .get_by_role_and_label(Role::Button, "Command: cargo fmt --all")
        .rect();
    let (x, top, bottom) = rail(&harness).expect("the rail follows the open details");
    assert!(glyph_centers.contains(&x));
    assert!(read.center().y < top && bottom < run.center().y);
    assert!(bottom - top > 32.0);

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
fn described_reads_keep_the_file_and_range_beside_the_caret_and_expand_to_the_full_title() {
    use egui::Shape;
    use meridian_core::domain::{RunStatus, TurnItemKind::ToolCall, TurnItemStatus::Completed};

    let title =
        "Read lines 150-230 in ~/workspace/example/crates/meridian-ui/src/settings/usage.rs";
    let mut harness = chain_harness(
        RunStatus::Completed,
        vec![
            (1, ToolCall, Completed, Some(title), Some("selected lines")),
            (2, ToolCall, Completed, Some("read -r input"), None),
            (3, ToolCall, Completed, Some("Read Project notes.md"), None),
        ],
    );
    harness.set_size(egui::vec2(380.0, 360.0));
    harness.run();
    let label = format!("Command: {title}");
    let read = harness.get_by_role_and_label(Role::Button, &label);
    let row = read.rect();
    let text = |label: &str| {
        harness
            .output()
            .shapes
            .iter()
            .find_map(|entry| match &entry.shape {
                Shape::Text(t) if t.galley.job.text == label => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing painted label {label}"))
    };
    assert!(row.contains_rect(text("Read")));
    let path = text("~/…/settings/usage.rs:150-230");
    assert!(row.contains_rect(path));
    assert!(
        harness.output().shapes.iter().any(|entry| {
            matches!(&entry.shape, Shape::Rect(r)
            if r.brush.is_some() && row.contains_rect(r.rect)
            && (0.0..=12.0).contains(&(r.rect.left() - path.right())))
        }),
        "disclosure follows the complete file name"
    );
    let command = harness
        .get_by_role_and_label(Role::Button, "Command: read -r input")
        .rect();
    assert!(command.contains_rect(text("Ran")));
    assert!(command.contains_rect(text("read -r input")));
    let spaced = text("Read Project notes.md");
    assert!((spaced.left() - text("Read").left()).abs() <= 1.0);
    read.click();
    harness.run();
    harness.get_by_role_and_label(Role::Button, &label);
    harness.get_by_label(title);
    harness.get_by_label("selected lines");
    let heading = harness.get_by_label("Output").rect();
    assert!(
        harness.output().shapes.iter().any(|entry| {
            matches!(&entry.shape, Shape::Rect(r)
            if r.fill == meridian_ui::theme::code() && r.rect.contains_rect(heading))
        }),
        "the caption belongs to the output inset"
    );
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
                        agent: &mut None,
                        control: AgentControl::none(&mut AgentDrafts::default()),
                        revert: &mut None,
                        jump_to: None,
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
    let node = egui::pos2(label.left() - 19.0, label.center().y);
    assert!(
        (grid.center() - node).abs().max_elem() <= 1.0,
        "{grid:?} off node {node:?}"
    );
}
