//! What sub-agents do is folded below the row that launched them, and the
//! user can tell which one asks for something.

mod support;

use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    PermissionDecision, ProviderRequestKind, Run, RunStatus, RuntimeRequest, TurnItem,
    TurnItemKind, TurnItemStatus,
};
use meridian_core::ids::{RunId, RuntimeRequestId, TurnItemId};
use meridian_core::user_input::{Question, QuestionForm, TextAnswer};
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

#[test]
fn a_sub_agents_work_unfolds_below_its_launch() {
    let mut chat = Chat::new(RunStatus::Completed);
    let outer = chat.call(None, "Explore the lexer");
    chat.say(Some(&outer), "Looking at tokens.");
    let inner = chat.call(Some(&outer), "Check the tests");
    chat.call(Some(&inner), "Open suite");
    chat.say(None, "The lexer is fine.");
    let mut harness = chat.open();

    assert!(shows(&harness, "The lexer is fine."));
    for hidden in ["Looking at tokens.", "Check the tests", "Open suite"] {
        assert!(!shows(&harness, hidden), "{hidden} should be folded away");
    }
    let row = harness.get_by_label("Sub-agent: Explore the lexer");
    assert_eq!(row.accesskit_node().data().is_expanded(), Some(false));
    let launch = row.rect();
    assert_eq!(launch.height(), 32.0);
    assert!(shows(&harness, "1 step"));

    click(&mut harness, "Sub-agent: Explore the lexer");
    let said = painted(&harness, "Looking at tokens.")[0];
    let nested = harness.get_by_label("Sub-agent: Check the tests").rect();
    assert!(said.top() >= launch.bottom() && nested.top() >= said.bottom());
    assert!(nested.left() > launch.left(), "nested work is indented");
    assert!(
        nested.right() <= launch.right() + 0.5,
        "and stays in the column"
    );
    assert!(!shows(&harness, "Open suite"));

    click(&mut harness, "Sub-agent: Check the tests");
    assert!(shows(&harness, "Open suite"));
    click(&mut harness, "Sub-agent: Explore the lexer");
    assert!(!shows(&harness, "Open suite"));
}

#[test]
fn an_approval_names_its_sub_agent_while_the_work_is_folded() {
    let mut chat = Chat::new(RunStatus::Waiting);
    let launch = chat.call(None, "Fix the build");
    chat.call(Some(&launch), "Run make");
    chat.ask(&launch, ProviderRequestKind::Command, "make clean");
    let mut harness = chat.open();
    assert!(shows(&harness, "Approval needed"));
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
