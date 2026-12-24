//! The transcript keeps one row for each sub-agent. The panel beside the chat
//! shows what each is doing, and the user can tell which one asks for something.

mod support;

#[path = "sub_agents/control.rs"]
mod control;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::{
    PermissionDecision, ProviderRequestKind, Run, RunStatus, RuntimeRequest, ThreadState, TurnItem,
    TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{RunId, RuntimeRequestId, TurnItemId};
use meridian_core::user_input::{Question, QuestionForm, TextAnswer};
use meridian_ui::client::ClientCommand;
use meridian_ui::shell::Shell;
use meridian_ui::theme::Motion;
use serde_json::json;

/// A thread whose newest run has the given state.
struct Chat {
    shell: Shell,
    run: RunId,
}

impl Chat {
    fn new(status: RunStatus) -> Self {
        let (shell, _, thread) = support::shell_with_thread("Sub-agents");
        let mut shell = shell.with_motion(Motion::Reduced);
        let run = RunId::new();
        let now = support::now();
        let state = shell.model.thread.as_mut().unwrap();
        state.runs.push(Run {
            id: run.clone(),
            thread_id: thread.id,
            ordinal: 1,
            status,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now,
            started_at: Some(now),
            completed_at: None,
            error: None,
            metadata: Default::default(),
        });
        Self { shell, run }
    }

    fn add(
        &mut self,
        parent: Option<&TurnItemId>,
        kind: TurnItemKind,
        status: TurnItemStatus,
        text: &str,
    ) -> TurnItemId {
        let state = self.shell.model.thread.as_mut().unwrap();
        let ordinal = state.turn_items.len() as u32 + 1;
        let at = support::now() + chrono::TimeDelta::seconds(ordinal.into());
        let id = TurnItemId::new();
        let is_call = kind == TurnItemKind::ToolCall;
        state.turn_items.push(TurnItem {
            id: id.clone(),
            thread_id: state.thread.as_ref().unwrap().id.clone(),
            run_id: Some(self.run.clone()),
            parent_item_id: parent.cloned(),
            ordinal,
            payload: match kind {
                TurnItemKind::ToolCall => Some(json!({"kind": "other"})),
                TurnItemKind::Plan => {
                    Some(json!({"entries": [{"content": text, "status": "in_progress"}]}))
                }
                _ => None,
            },
            kind,
            status,
            title: is_call.then(|| text.to_owned()),
            text: (!is_call).then(|| text.to_owned()),
            created_at: at,
            updated_at: at,
        });
        id
    }

    fn call(&mut self, parent: Option<&TurnItemId>, title: &str) -> TurnItemId {
        self.add(
            parent,
            TurnItemKind::ToolCall,
            TurnItemStatus::Completed,
            title,
        )
    }

    fn say(&mut self, parent: Option<&TurnItemId>, text: &str) {
        self.add(
            parent,
            TurnItemKind::AssistantMessage,
            TurnItemStatus::Completed,
            text,
        );
    }

    fn ask(&mut self, parent: &TurnItemId, kind: ProviderRequestKind, prompt: &str) {
        let state = self.shell.model.thread.as_mut().unwrap();
        let form = QuestionForm {
            intro: None,
            questions: vec![Question {
                id: "q".into(),
                header: None,
                prompt: prompt.into(),
                options: vec![],
                multiple: false,
                required: true,
                secret: false,
                text: TextAnswer::Instead,
            }],
        };
        state.runtime_requests.push(RuntimeRequest {
            id: RuntimeRequestId::new(),
            thread_id: state.thread.as_ref().unwrap().id.clone(),
            run_id: Some(self.run.clone()),
            parent_item_id: Some(parent.clone()),
            payload: (kind == ProviderRequestKind::UserInput)
                .then(|| serde_json::to_value(form).unwrap()),
            kind,
            prompt: prompt.to_owned(),
            created_at: support::now() + chrono::TimeDelta::seconds(1),
            resolved_at: None,
            decision: None,
            input_status: None,
        });
    }

    fn open(self) -> Harness<'static, Shell> {
        let mut harness = Harness::builder()
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(1280.0, 900.0))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), self.shell);
        harness.run_steps(8);
        harness
    }
}

/// Where `text` is painted, once for every place that shows it. Rows that do
/// nothing are paint alone, so the accessibility tree would miss them.
fn painted(harness: &Harness<'_, Shell>, text: &str) -> Vec<egui::Rect> {
    let shapes = harness.output().shapes.iter();
    shapes
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::Text(shape) if shape.galley.text().contains(text) => {
                Some(shape.visual_bounding_rect())
            }
            _ => None,
        })
        .collect()
}

fn shows(harness: &Harness<'_, Shell>, text: &str) -> bool {
    !painted(harness, text).is_empty()
}

fn click(harness: &mut Harness<'_, Shell>, label: &str) {
    harness.get_by_label(label).click();
    harness.run_steps(8);
}

/// Edits what the shell shows, as an update from the server would.
fn edit(harness: &mut Harness<'_, Shell>, change: impl FnOnce(&mut ThreadState)) {
    change(harness.state_mut().model.thread.as_mut().unwrap());
    harness.run_steps(4);
}

fn item<'a>(state: &'a mut ThreadState, id: &TurnItemId) -> &'a mut TurnItem {
    let found = state.turn_items.iter_mut().find(|item| item.id == *id);
    found.unwrap()
}

#[test]
fn a_launch_opens_what_its_sub_agent_did_beside_the_chat() {
    let mut chat = Chat::new(RunStatus::Completed);
    let outer = chat.call(None, "Explore the lexer");
    chat.say(Some(&outer), "Looking at tokens.");
    let inner = chat.call(Some(&outer), "Check the tests");
    chat.call(Some(&inner), "Open suite");
    chat.say(None, "The lexer is fine.");
    let state = chat.shell.model.thread.as_mut().unwrap();
    let launch = item(state, &outer);
    launch.payload = Some(json!({"kind": "other", "rawInput": {"prompt": "Find slow spots."}}));
    launch.text = Some("Nothing is slow.".into());
    let mut harness = chat.open();

    assert!(shows(&harness, "The lexer is fine."));
    for hidden in ["Looking at tokens.", "Check the tests", "Open suite"] {
        assert!(!shows(&harness, hidden), "{hidden} belongs in the panel");
    }
    let row = harness.get_by_label("Sub-agent: Explore the lexer");
    assert_eq!(row.rect().height(), 32.0);
    assert!(shows(&harness, "1 step"));

    click(&mut harness, "Sub-agent: Explore the lexer");
    let row = harness.get_by_label("Sub-agent: Explore the lexer").rect();
    let below = [
        "Task",
        "Find slow spots.",
        "Activity",
        "Looking at tokens.",
        "Check the tests",
        "Result",
        "Nothing is slow.",
    ]
    .map(|text| painted(&harness, text)[0]);
    assert!(below.iter().all(|text| text.left() > row.right()));
    assert!(below.is_sorted_by(|a, b| a.bottom() <= b.top()));
    assert!(!shows(&harness, "Open suite"));

    // One inside another opens in its place, and back leads out again.
    click(&mut harness, "Sub-agent: Check the tests");
    assert!(shows(&harness, "Open suite") && !shows(&harness, "Find slow spots."));
    click(&mut harness, "Back to Explore the lexer");
    assert!(shows(&harness, "Find slow spots."));
    click(&mut harness, "Back to all agents");
    assert!(shows(&harness, "Finished"));
    click(&mut harness, "Open Check the tests: 1 step");
    assert!(shows(&harness, "Open suite"));

    // The row of the open one closes it.
    click(&mut harness, "Sub-agent: Explore the lexer");
    assert!(shows(&harness, "Find slow spots."));
    click(&mut harness, "Sub-agent: Explore the lexer");
    assert!(!shows(&harness, "Find slow spots."));
    assert!(harness.query_by_label("Close agents").is_none());
}

#[test]
fn the_panel_tells_what_every_sub_agent_is_doing() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let audit = chat.add(
        None,
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Audit",
    );
    chat.call(Some(&audit), "Read auth.rs");
    chat.add(
        Some(&audit),
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Search for tokens",
    );
    // A call that ends while an earlier one goes on is not what it is at.
    chat.call(Some(&audit), "Read token.rs");
    let deploy = chat.add(
        None,
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Deploy",
    );
    chat.call(Some(&deploy), "Read deploy.sh");
    chat.ask(&deploy, ProviderRequestKind::Command, "./deploy.sh");
    let broken = chat.add(
        None,
        TurnItemKind::ToolCall,
        TurnItemStatus::Failed,
        "Migrate",
    );
    chat.call(Some(&broken), "Read schema.sql");
    let mut harness = chat.open();
    // The transcript tells it too, while the panel is closed.
    assert!(shows(&harness, "Search for tokens"));

    click(&mut harness, "Agents, 2 active");
    let rows = [
        "Open Audit: Search for tokens",
        "Open Deploy: Waiting for your approval",
        "Open Migrate: Failed · 1 step",
    ]
    .map(|label| harness.get_by_label(label).rect());
    assert!(rows.is_sorted_by(|a, b| a.bottom() <= b.top()));
    let finished = painted(&harness, "Finished")[0];
    assert!(rows[1].bottom() <= finished.top() && finished.bottom() <= rows[2].top());

    // It follows along.
    edit(&mut harness, |state| {
        item(state, &audit).status = TurnItemStatus::Completed;
        for item in &mut state.turn_items {
            if item.parent_item_id.as_ref() == Some(&audit) {
                item.status = TurnItemStatus::Completed;
            }
        }
    });
    harness.get_by_label("Agents, 1 active");
    harness.get_by_label("Open Audit: 3 steps");

    click(&mut harness, "Close agents");
    assert!(!shows(&harness, "Finished"));
}

#[test]
fn threads_without_sub_agents_do_not_offer_the_panel() {
    let mut chat = Chat::new(RunStatus::Completed);
    chat.call(None, "Read main.rs");
    let harness = chat.open();
    assert!(harness.query_by_label_contains("Agents").is_none());
}

#[test]
fn a_brief_makes_and_names_a_sub_agent_before_it_does_anything() {
    let mut chat = Chat::new(RunStatus::Running);
    let launch = chat.add(
        None,
        TurnItemKind::ToolCall,
        TurnItemStatus::Streaming,
        "Delegate to agent",
    );
    let state = chat.shell.model.thread.as_mut().unwrap();
    let call = item(state, &launch);
    call.payload = Some(json!({"kind": "other", "launchesAgent": true, "textIsBrief": true}));
    call.text = Some("\nReview the parser.\nBe brief.".into());
    let mut harness = chat.open();
    click(&mut harness, "Agents, 1 active");
    click(&mut harness, "Open Review the parser.: Starting");
    assert!(shows(&harness, "Be brief.") && shows(&harness, "Task"));
    assert!(!shows(&harness, "Result"));
}

#[test]
fn an_agent_that_is_gone_leaves_the_list() {
    let mut chat = Chat::new(RunStatus::Completed);
    for name in ["One", "Two"] {
        let launch = chat.call(None, name);
        chat.call(Some(&launch), "Look around");
    }
    let mut harness = chat.open();
    click(&mut harness, "Sub-agent: Two");
    edit(&mut harness, |state| state.turn_items.truncate(2));
    harness.get_by_label("Open One: 1 step");
    edit(&mut harness, |state| state.turn_items.clear());
    assert!(shows(&harness, "No sub-agents in this thread"));
}

#[test]
fn a_result_that_repeats_the_last_message_is_shown_once() {
    let mut chat = Chat::new(RunStatus::Completed);
    let launch = chat.call(None, "Explore");
    chat.say(Some(&launch), "All good.");
    let state = chat.shell.model.thread.as_mut().unwrap();
    item(state, &launch).text = Some("All good.\n".into());
    let mut harness = chat.open();
    click(&mut harness, "Sub-agent: Explore");
    assert_eq!(painted(&harness, "All good.").len(), 1);
}

#[test]
fn the_panel_shares_its_place_with_changed_files() {
    let mut chat = Chat::new(RunStatus::Completed);
    let launch = chat.call(None, "Explore");
    chat.call(Some(&launch), "Look around");
    let mut harness = chat.open();
    click(&mut harness, "Sub-agent: Explore");
    assert!(shows(&harness, "Look around"));
    click(&mut harness, "Changed files");
    assert!(!shows(&harness, "Look around"));
    // Closing the files leads back to the sub-agent.
    click(&mut harness, "Changed files");
    assert!(shows(&harness, "Look around"));
}

#[test]
fn answers_fit_the_card_at_every_width() {
    for width in [1280.0, 860.0] {
        let mut chat = Chat::new(RunStatus::Waiting);
        let launch = chat.call(None, "Fix the build");
        chat.ask(&launch, ProviderRequestKind::Command, "make clean");
        let state = chat.shell.model.thread.as_mut().unwrap();
        state.runtime_requests[0].payload = Some(json!({"options": [{"kind": "allow_always"}]}));
        let mut harness = chat.open();
        harness.set_size(egui::vec2(width, 900.0));
        harness.run_steps(8);
        let answers = ["Decline", "Always allow", "Allow for session", "Allow"]
            .map(|label| harness.get_by_label(label).rect());
        for (index, answer) in answers.iter().enumerate() {
            assert!(answer.left() >= 0.0 && answer.right() <= width, "{width}");
            let others = &answers[index + 1..];
            assert!(others.iter().all(|other| !other.intersects(*answer)));
        }
        // The card keeps to the column of the row that waits for it.
        let row = harness.get_by_label("Sub-agent: Fix the build").rect();
        let question = painted(&harness, "Run this command?")[0];
        let card = harness
            .output()
            .shapes
            .iter()
            // A frame paints as one group with its shadow.
            .flat_map(|clipped| match &clipped.shape {
                egui::Shape::Vec(group) => group.as_slice(),
                shape => std::slice::from_ref(shape),
            })
            .filter_map(|shape| match shape {
                egui::Shape::Rect(shape) if shape.stroke.width > 0.0 => Some(shape.rect),
                _ => None,
            })
            .find(|card| card.contains_rect(question) && card.contains_rect(answers[0]))
            .expect("the request has a card");
        let aside = (
            card.x_range().min - row.left(),
            card.x_range().max - row.right(),
        );
        assert!(
            aside.0.abs() <= 1.0 && aside.1.abs() <= 1.0,
            "{width}: {aside:?}"
        );
        if width == 1280.0 {
            assert!(answers.is_sorted_by(|a, b| a.right() < b.left()));
        }
    }
}

#[test]
fn the_primary_answer_allows_once() {
    for (label, decision) in [
        ("Allow", PermissionDecision::Accept),
        ("Allow for session", PermissionDecision::AcceptForSession),
        ("Decline", PermissionDecision::Decline),
    ] {
        let mut chat = Chat::new(RunStatus::Waiting);
        let launch = chat.call(None, "Fix the build");
        chat.ask(&launch, ProviderRequestKind::Command, "make clean");
        let mut harness = chat.open();
        click(&mut harness, label);
        let sent = harness.state_mut().take_commands();
        assert!(
            sent.iter().any(|command| matches!(
                command,
                ClientCommand::ResolvePermission { decision: sent, .. } if *sent == decision
            )),
            "{label}"
        );
    }
}

#[test]
fn an_approval_names_its_sub_agent_while_the_work_is_folded() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let launch = chat.call(None, "Fix the build");
    chat.call(Some(&launch), "Run make");
    chat.ask(&launch, ProviderRequestKind::Command, "make clean");
    let mut harness = chat.open();
    assert!(shows(&harness, "Run this command?"));
    assert!(shows(&harness, "make clean"));
    // The row and the card.
    assert_eq!(painted(&harness, "Fix the build").len(), 2);

    // Once settled it is part of what the sub-agent did.
    let state = harness.state_mut().model.thread.as_mut().unwrap();
    let request = &mut state.runtime_requests[0];
    request.resolved_at = Some(support::now());
    request.decision = Some(PermissionDecision::Accept);
    harness.run_steps(4);
    assert!(!shows(&harness, "make clean"));
    click(&mut harness, "Sub-agent: Fix the build");
    assert!(shows(&harness, "Allowed"));
    assert!(shows(&harness, "make clean"));
}

#[test]
fn a_question_names_its_sub_agent() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let launch = chat.call(None, "Plan the release");
    chat.ask(&launch, ProviderRequestKind::UserInput, "Which channel?");
    let harness = chat.open();
    assert!(shows(&harness, "Agent question"));
    assert_eq!(painted(&harness, "Plan the release").len(), 2);
}

#[test]
fn a_launch_is_live_until_its_background_work_ends() {
    // The launch row is the only thing on screen that can spin here.
    let is_live = |work: TurnItemKind, status: TurnItemStatus| {
        let mut chat = Chat::new(RunStatus::Completed);
        let outer = chat.call(None, "Outer");
        let inner = chat.call(Some(&outer), "Inner");
        chat.add(Some(&inner), work, status, "Deep work");
        let harness = chat.open();
        let row = harness.get_by_label("Sub-agent: Outer").rect();
        harness.output().shapes.iter().any(|clipped| {
            matches!(&clipped.shape, egui::Shape::Path(path)
                if row.contains_rect(path.visual_bounding_rect()))
        })
    };
    assert!(is_live(TurnItemKind::ToolCall, TurnItemStatus::Streaming));
    assert!(!is_live(TurnItemKind::ToolCall, TurnItemStatus::Completed));
    assert!(!is_live(TurnItemKind::Plan, TurnItemStatus::Streaming));
}

#[test]
fn a_sub_agents_plan_is_not_the_threads_plan() {
    let mut chat = Chat::new(RunStatus::Running);
    let launch = chat.call(None, "Explore");
    chat.add(
        Some(&launch),
        TurnItemKind::Plan,
        TurnItemStatus::Streaming,
        "Read the lexer",
    );
    let mut harness = chat.open();
    assert!(!shows(&harness, "Read the lexer"));
    click(&mut harness, "Sub-agent: Explore");
    assert!(shows(&harness, "Read the lexer"));
}

#[test]
fn finished_sub_agents_join_the_summary_unless_one_needs_a_look() {
    let chat = |last: TurnItemStatus| {
        let mut chat = Chat::new(RunStatus::Completed);
        for name in ["One", "Two"] {
            let launch = chat.call(None, name);
            chat.call(Some(&launch), "Look around");
        }
        chat.call(None, "Tool");
        let launch = chat.call(None, "Three");
        chat.add(Some(&launch), TurnItemKind::ToolCall, last, "Build");
        chat.say(None, "Done.");
        chat.open()
    };
    let mut harness = chat(TurnItemStatus::Completed);
    assert!(harness.query_by_label("Sub-agent: One").is_none());
    click(&mut harness, "Ran 3 sub-agents, used 1 tool");
    click(&mut harness, "Sub-agent: One");
    assert!(shows(&harness, "Look around"));

    let harness = chat(TurnItemStatus::Failed);
    assert!(harness.query_by_label("Sub-agent: One").is_some());
}
