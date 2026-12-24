use super::super::*;
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, ProviderRequestKind, Run, RuntimeRequest,
    ThreadState, TurnItem, TurnItemStatus,
};
use meridian_core::ids::{CheckpointId, RunId, RuntimeRequestId, TurnItemId};
use meridian_ui::client::ClientUpdate;
use meridian_ui::theme::Motion;

pub(super) const SHORT: f32 = 1400.0;

const REPLY: &str = concat!(
    "The quick `brown fox` jumps over the dog. See the [guide](https://example.org/a) ",
    "or [the code](src/main.rs:3).\n\n- One\n- [x] Two\n\n1. First\n\n> Quoted\n\n",
    "| Name | Link |\n|---|---|\n| cell | [site](https://example.org/b) |\n\n",
    "```rust\nfn main() {}\n```\n\nLast words.",
);

pub(super) struct Scene {
    project: meridian_core::domain::Project,
    pub(super) threads: Vec<meridian_core::domain::Thread>,
    pub(super) state: ThreadState,
}

impl Scene {
    pub(super) fn new() -> Self {
        let project = support::project();
        let thread = support::thread(&project.id, "Everything", "replay");
        let other = support::thread(&project.id, "Another thread", "replay");
        let now = support::now();
        let run = |ordinal, status, error: Option<&str>| Run {
            id: RunId::new(),
            thread_id: thread.id.clone(),
            ordinal,
            status,
            trigger_message_id: None,
            root_node_id: None,
            created_at: now,
            started_at: Some(now - chrono::TimeDelta::seconds(10)),
            completed_at: Some(now),
            error: error.map(str::to_owned),
            metadata: Default::default(),
        };
        let runs = vec![
            run(1, RunStatus::Completed, None),
            run(2, RunStatus::Failed, Some("The agent stopped early")),
        ];
        let diff =
            json!([{"type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n"}]);
        let items = [
            (TurnItemKind::UserMessage, None, "My question", Value::Null),
            (TurnItemKind::Reasoning, None, "A `thought`.", Value::Null),
            (
                TurnItemKind::ToolCall,
                Some("Ran ls"),
                "first\nsecond",
                json!({"kind": "execute", "rawInput": {"command": "ls"}, "exitCode": 0,
                    "cwd": "/tmp", "durationMs": 12, "content": diff}),
            ),
            (
                TurnItemKind::ToolCall,
                Some("Edit a.txt"),
                "done",
                json!({"kind": "edit", "content": diff}),
            ),
            (
                TurnItemKind::AssistantMessage,
                None,
                "Narration.",
                Value::Null,
            ),
            (
                TurnItemKind::ToolCall,
                Some("Ran pwd"),
                "/tmp",
                json!({"kind": "execute", "rawInput": {"command": "pwd"}}),
            ),
            (
                TurnItemKind::Plan,
                None,
                "",
                json!({"explanation": "Why", "entries": [
                    {"content": "Step one", "status": "completed"},
                    {"content": "Step two", "status": "in_progress"}]}),
            ),
            (TurnItemKind::ProposedPlan, None, "A **plan**.", Value::Null),
            (TurnItemKind::Error, None, "It broke.", Value::Null),
            (TurnItemKind::Notification, None, "A notice.", Value::Null),
            (
                TurnItemKind::AssistantMessage,
                None,
                "A claim[^1].\n\n[^1]: The source.",
                Value::Null,
            ),
            (TurnItemKind::AssistantMessage, None, REPLY, Value::Null),
        ];
        let turn_items = items
            .into_iter()
            .enumerate()
            .map(|(index, (kind, title, text, payload))| TurnItem {
                id: TurnItemId::new(),
                thread_id: thread.id.clone(),
                run_id: Some(runs[0].id.clone()),
                parent_item_id: None,
                ordinal: index as u32 + 1,
                kind,
                status: TurnItemStatus::Completed,
                title: title.map(str::to_owned),
                text: Some(text.to_owned()),
                payload: Some(payload),
                created_at: now,
                updated_at: now,
            })
            .collect();
        let request = |kind, prompt: &str, payload| RuntimeRequest {
            id: RuntimeRequestId::new(),
            thread_id: thread.id.clone(),
            run_id: Some(runs[0].id.clone()),
            parent_item_id: None,
            kind,
            prompt: prompt.to_owned(),
            payload,
            created_at: now,
            resolved_at: None,
            decision: None,
            input_status: None,
        };
        let state = ThreadState {
            thread: Some(thread.clone()),
            turn_items,
            runtime_requests: vec![
                request(ProviderRequestKind::Command, "cargo test", None),
                request(
                    ProviderRequestKind::FileChange,
                    "Change a file",
                    Some(json!({"content": diff})),
                ),
            ],
            checkpoints: vec![Checkpoint {
                id: CheckpointId::new(),
                thread_id: thread.id.clone(),
                run_id: runs[0].id.clone(),
                ordinal: 1,
                status: CheckpointStatus::Completed,
                commit_id: Some("head".to_owned()),
                parent_commit_id: Some("base".to_owned()),
                files: vec![CheckpointFile {
                    path: "a.txt".to_owned(),
                    added_lines: 1,
                    removed_lines: 1,
                }],
                diff: Some(
                    "diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"
                        .to_owned(),
                ),
                error: None,
                folders: vec![],
                repositories: vec![],
                workspace: None,
                revert: None,
                created_at: now,
            }],
            runs,
            ..ThreadState::default()
        };
        Self {
            project,
            threads: vec![thread, other],
            state,
        }
    }

    pub(super) fn open(&self, height: f32, selected: bool) -> View {
        let mut shell = Shell::default()
            .with_clock(support::now())
            .with_motion(Motion::Reduced);
        shell.apply(ClientUpdate::Connected);
        shell.apply(ClientUpdate::Projects(vec![self.project.clone()]));
        shell.apply(ClientUpdate::Threads(self.threads.clone()));
        shell.apply(ClientUpdate::Providers(vec![support::provider(
            "replay",
            "Replay (offline)",
        )]));
        shell.model.select_thread(self.threads[0].id.clone());
        shell.apply(ClientUpdate::ThreadState {
            load_id: 1,
            thread_id: self.threads[0].id.clone(),
            state: Box::new(self.state.clone()),
        });
        shell.take_commands();
        let mut view = Harness::builder()
            .with_step_dt(1.0 / 60.0)
            .with_size(egui::vec2(1280.0, height))
            .build_ui_state(|ui, shell: &mut Shell| shell.ui(ui), shell);
        view.run_steps(20);
        let from = before(&view, "The quick", "quick");
        let end = before(&view, "Last words", " words");
        if selected {
            drag(&mut view, from, end);
            let text = copied(&mut view).concat();
            assert!(text.starts_with("quick brown") && text.ends_with("Last"));
        } else {
            for pos in [from, from, from + (end - from) * 0.5, end] {
                to(&mut view, pos);
            }
            view.run_steps(4);
        }
        view
    }
}
