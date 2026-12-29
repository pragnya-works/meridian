use super::chains::chain_harness;
use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::ThreadState;
use meridian_core::ids::{RunId, ThreadId};
use meridian_ui::theme::Motion;
use meridian_ui::timeline::{self, AgentControl, AgentDrafts, TimelineContext};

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
        parent_item_id: None,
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
    assert_eq!(hairlines.len(), 2, "{hairlines:?}");
    assert!(hairlines.iter().all(|length| *length > 32.0));

    assert!(texts.iter().all(|(text, ..)| !text.starts_with("Ran ")));
    assert_eq!(find("Ran").2, find("gh").2);
    assert_eq!(find("Running").2, find("sleep, gh").2);
    assert_eq!(find("Working").2, find("20.0s").2);

    let code_panels = harness
        .output()
        .shapes
        .iter()
        .filter_map(|entry| match &entry.shape {
            egui::Shape::Rect(rect)
                if rect.fill == meridian_ui::theme::surface() && rect.rect.width() > 300.0 =>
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
    assert_eq!(find("Reading").2 - label_offset - command.bottom(), 12.0);
    let output_label = find("Exited with code 0").3;
    assert!(
        output_label.top() - output.top() <= 16.0,
        "no empty line above the output"
    );
    assert!(output.contains_rect(output_label));
}

fn activity_chain(status: meridian_core::domain::RunStatus) -> Harness<'static, ThreadState> {
    use meridian_core::domain::{TurnItemKind::*, TurnItemStatus::Completed};
    chain_harness(
        status,
        vec![
            (
                1,
                AssistantMessage,
                Completed,
                None,
                Some("Checking the build."),
            ),
            (2, ToolCall, Completed, Some("ls"), Some("Cargo.toml")),
            (3, Reasoning, Completed, None, Some("Read the manifest.")),
            (4, ToolCall, Completed, Some("cargo check"), Some("ok")),
            (5, ToolCall, Completed, Some("cargo test"), Some("ok")),
            (
                6,
                AssistantMessage,
                Completed,
                None,
                Some("The tests passed."),
            ),
        ],
    )
}

#[test]
fn settled_activity_folds_in_place_and_retains_open_details() {
    use meridian_core::domain::RunStatus;
    let mut view = activity_chain(RunStatus::Completed);
    let label = "Ran 3 commands";
    let summary = view.get_by_role_and_label(Role::Button, label);
    assert_eq!(summary.rect().height(), 32.0);
    assert_eq!(summary.accesskit_node().data().is_expanded(), Some(false));
    assert!(view.query_by_label("Command: ls").is_none());
    let answer_top = view.get_by_label("The tests passed.").rect().top();
    summary.click_accesskit();
    view.run();
    assert_eq!(
        view.get_by_label("The tests passed.").rect().top() - answer_top,
        4.0 * 32.0
    );
    view.get_by_label("Command: ls").click();
    view.run();
    view.get_by_label("Cargo.toml");
    view.get_by_role_and_label(Role::Button, label).click();
    view.run();
    assert!(view.query_by_label("Cargo.toml").is_none());
    view.get_by_role_and_label(Role::Button, label).click();
    view.run();
    view.get_by_label("Cargo.toml");
    view.get_by_label("Command: ls").click();
    view.run();
    view.get_by_label("Command: ls");
    assert!(view.query_by_label("Cargo.toml").is_none());
}

#[test]
fn an_expanded_live_step_stays_open_and_narration_keeps_its_copy_action() {
    use meridian_core::domain::RunStatus;
    let mut view = activity_chain(RunStatus::Running);
    let command = view.get_by_label("Command: ls");
    let top = command.rect().top();
    command.click();
    view.step();
    view.step();
    view.get_by_label("Cargo.toml");
    assert!(view.query_by_label("Copy response").is_none());
    view.state_mut().runs[0].status = RunStatus::Completed;
    view.run();
    view.get_by_label("Cargo.toml");
    let summary = view.get_by_label("Ran 3 commands");
    assert_eq!(summary.accesskit_node().data().is_expanded(), Some(true));
    assert_eq!(top, summary.rect().top());
    let copies = view
        .get_all_by_role_and_label(Role::Button, "Copy response")
        .collect::<Vec<_>>();
    assert_eq!(copies.len(), 2);
    let text = view.get_by_label("Checking the build.").rect();
    assert!(copies[0].rect().left() > text.right());
    assert!((copies[0].rect().center().y - text.center().y).abs() <= 1.0);
    assert!(copies[1].rect().top() > view.get_by_label("The tests passed.").rect().bottom());
    copies[0].click();
    view.step();
    assert!(
        view.output()
            .platform_output
            .commands
            .contains(&egui::OutputCommand::CopyText(
                "Checking the build.".to_owned()
            ))
    );
}

#[test]
fn only_uninterrupted_successful_activity_before_an_answer_folds() {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};
    use serde_json::json;
    let mut view = activity_chain(RunStatus::Completed);
    let original = view.state().clone();
    let visible = |view: &mut Harness<'_, ThreadState>| {
        view.run();
        view.get_by_label("Command: ls");
        assert!(view.query_by_label("Ran 3 commands").is_none());
        *view.state_mut() = original.clone();
    };
    view.state_mut().turn_items.remove(3);
    visible(&mut view);
    view.state_mut().turn_items[2].run_id = Some(RunId::new());
    visible(&mut view);
    view.state_mut().turn_items[5].text = Some("  ".to_owned());
    visible(&mut view);
    view.state_mut().turn_items[5].status = TurnItemStatus::Streaming;
    visible(&mut view);
    view.state_mut().runs[0].status = RunStatus::Failed;
    visible(&mut view);
    for status in [
        TurnItemStatus::Failed,
        TurnItemStatus::Streaming,
        TurnItemStatus::Cancelled,
    ] {
        view.state_mut().turn_items[3].status = status;
        visible(&mut view);
    }
    for kind in [TurnItemKind::CommandOutput, TurnItemKind::Notification] {
        view.state_mut().turn_items[3].kind = kind;
        visible(&mut view);
    }
    for payload in [
        json!({"exitCode":1}),
        json!({"success":false}),
        json!({"kind":"edit"}),
        json!({"changes":[{"path":"main.rs"}]}),
    ] {
        view.state_mut().turn_items[3].payload = Some(payload);
        visible(&mut view);
    }
    let mut extra = original.turn_items[4].clone();
    extra.id = meridian_core::ids::TurnItemId::new();
    view.state_mut().turn_items.insert(5, extra);
    view.run();
    view.get_by_label("Ran 4 commands");
}
