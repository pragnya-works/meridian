use chrono::{TimeZone, Utc};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::ThreadState;
use meridian_core::ids::{RunId, ThreadId};
use meridian_ui::theme::Motion;
use meridian_ui::timeline::{self, AgentControl, AgentDrafts, TimelineContext};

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
        (tool.top() - assistant.bottom() - 16.0).abs() <= 0.01,
        "assistant bottom {:?}, first tool {tool:?}",
        assistant.bottom()
    );
    let reasoning = harness
        .get_by_role_and_label(Role::Button, "Thought briefly")
        .rect();
    assert!(
        (assistant.top() - reasoning.bottom() - 18.0).abs() <= 0.01,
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
            egui::Shape::Rect(rect) if rect.fill == meridian_ui::theme::surface() => {
                Some(rect.rect)
            }
            _ => None,
        })
        .fold(egui::Rect::NOTHING, |outer, rect| outer.union(rect));
    assert!(code.is_finite(), "the terminal code panel renders");
    assert!(code.width() < 220.0, "short snippet stretched to {code:?}");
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
                    && rect.rect.height() > 40.0 =>
            {
                Some(rect.rect)
            }
            _ => None,
        })
        .fold(egui::Rect::NOTHING, |outer, rect| outer.union(rect));
    assert!(table.is_finite(), "the terminal table renders");
    assert!(table.width() < 220.0, "short table stretched to {table:?}");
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

pub(super) fn chain_harness(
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
                parent_item_id: None,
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
        (working.0 - text.1 - 27.5).abs() <= 0.01,
        "assistant bottom {:?}, working label top {:?}",
        text.1,
        working.0
    );
    assert!(harness.query_by_label("Copy response").is_none());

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
        (tool_label.0 - text.1 - 27.5).abs() <= 0.01,
        "assistant bottom {:?}, tool label top {:?}",
        text.1,
        tool_label.0
    );
}

#[test]
fn the_response_footer_waits_for_the_run_to_settle() {
    use meridian_core::domain::{RunStatus, TurnItemKind, TurnItemStatus};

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
        (tool.top() - text.1 - 16.0).abs() <= 0.01,
        "assistant bottom {:?}, first tool {tool:?}",
        text.1
    );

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
