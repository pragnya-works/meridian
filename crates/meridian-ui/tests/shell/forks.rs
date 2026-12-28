use super::support::{now, shell_with_thread, thread};
use super::{harness, steps};
use egui::accesskit::Role;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{ForkOrigin, Run, Thread, ThreadState};
use meridian_core::ids::{CommandId, MessageId, RunId, ThreadId};
use meridian_core::orchestration::{
    ForkPoint, OrchestrationCommand as Command, Orchestrator, TerminalRunStatus,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};
use meridian_ui::shell::Shell;

pub(super) fn turn(state: &mut ThreadState, text: &str, reply: Option<&str>) -> RunId {
    let thread_id = state.thread.as_ref().unwrap().id.clone();
    let mut run = |command: Command| {
        let decision = Orchestrator::decide(state, &command, now()).unwrap();
        for event in &decision.events {
            state.apply(event);
        }
        state.runs.last().unwrap().id.clone()
    };
    let run_id = run(Command::MessageDispatch {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        message_id: MessageId::new(),
        text: text.into(),
        attachments: vec![],
        output_schema: None,
    });
    run(Command::ProviderTurnStarted {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
    });
    let Some(reply) = reply else {
        return run_id;
    };
    run(Command::ProviderAssistantMessage {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id: run_id.clone(),
        message_id: MessageId::new(),
        text: reply.into(),
        delta: false,
        stream_timing: None,
    });
    run(Command::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id,
        run_id: run_id.clone(),
        status: TerminalRunStatus::Completed,
        error: None,
    });
    run_id
}

pub(super) struct Stage {
    pub(super) window: Harness<'static, Shell>,
    pub(super) thread: Thread,
    pub(super) runs: Vec<RunId>,
}

impl Stage {
    pub(super) fn new() -> Self {
        Self::with(|_, _| {})
    }

    pub(super) fn with(change: impl FnOnce(&mut Shell, &Thread)) -> Self {
        let (mut shell, _, thread) = shell_with_thread("Original");
        let state = shell.model.thread.as_mut().unwrap();
        let runs = vec![
            turn(state, "one", Some("first answer")),
            turn(state, "two", Some("second answer")),
        ];
        change(&mut shell, &thread);
        let mut window = harness(shell);
        steps(&mut window, 5);
        window.state_mut().take_commands();
        Self {
            window,
            thread,
            runs,
        }
    }

    pub(super) fn apply(&mut self, update: ClientUpdate) {
        self.window.state_mut().apply(update);
        steps(&mut self.window, 5);
    }

    pub(super) fn click_last(&mut self, label: &str) {
        self.window
            .query_all_by_label(label)
            .last()
            .unwrap()
            .click();
        steps(&mut self.window, 5);
    }

    pub(super) fn forks(&mut self) -> Vec<(ThreadId, ForkPoint)> {
        let commands = self.window.state_mut().take_commands();
        let asked = commands.into_iter().filter_map(|command| match command {
            ClientCommand::ForkThread(input) => {
                assert_eq!(input.thread_id, self.thread.id);
                Some((input.fork_id, input.point))
            }
            _ => None,
        });
        asked.collect()
    }

    pub(super) fn after(&self, turn: usize) -> ForkPoint {
        ForkPoint::After {
            run_id: self.runs[turn].clone(),
        }
    }

    pub(super) fn open_new_branch(&mut self, fork: Thread, fork_id: ThreadId) {
        self.apply(ClientUpdate::Threads(vec![
            self.thread.clone(),
            fork.clone(),
        ]));
        self.apply(ClientUpdate::ThreadForked {
            fork_id: fork_id.clone(),
            result: Ok(()),
        });
        self.load(fork, fork_id);
    }

    pub(super) fn load(&mut self, fork: Thread, fork_id: ThreadId) {
        let commands = self.window.state_mut().take_commands();
        let load_id = commands.iter().find_map(|command| match command {
            ClientCommand::LoadThread { thread_id, load_id } if *thread_id == fork_id => {
                Some(*load_id)
            }
            _ => None,
        });
        self.apply(ClientUpdate::ThreadState {
            thread_id: fork_id,
            load_id: load_id.unwrap(),
            state: Box::new(ThreadState {
                thread: Some(fork),
                ..ThreadState::default()
            }),
        });
    }

    pub(super) fn selected(&self) -> Option<ThreadId> {
        self.window.state().model.selected_thread.clone()
    }
}

#[test]
fn one_branch_is_made_at_a_time_and_opens_once_it_exists() {
    let mut stage = Stage::new();
    stage.click_last("Branch in new thread");
    let asked = stage.forks();
    let [(fork, point)] = &asked[..] else {
        panic!("one branch was asked for: {asked:?}");
    };
    assert_eq!(*point, stage.after(1));
    let buttons = stage.window.query_all_by_label("Branch in new thread");
    assert!(
        buttons
            .into_iter()
            .all(|button| button.accesskit_node().is_disabled())
    );
    stage.click_last("Branch in new thread");
    stage.click_last("Edit in a branch");
    assert_eq!(stage.forks(), []);
    assert_eq!(stage.selected(), Some(stage.thread.id.clone()));

    let made = |fork_id: &ThreadId| ClientUpdate::ThreadForked {
        fork_id: fork_id.clone(),
        result: Ok(()),
    };
    stage.apply(made(&ThreadId::new()));
    assert_eq!(stage.selected(), Some(stage.thread.id.clone()));
    stage.apply(made(fork));
    assert_eq!(stage.selected().as_ref(), Some(fork));
}

#[test]
fn a_refused_or_lost_branch_says_so_and_can_be_tried_again() {
    let mut stage = Stage::new();
    for lost in [false, true] {
        stage.click_last("Branch in new thread");
        let (fork_id, _) = stage.forks().remove(0);
        if lost {
            stage.apply(ClientUpdate::Disconnected);
            stage
                .window
                .get_by_label_contains("connection was lost while branching");
            let offered = stage.window.query_all_by_label("Branch in new thread");
            assert!(
                offered
                    .into_iter()
                    .all(|button| button.accesskit_node().is_disabled())
            );
            stage.apply(ClientUpdate::Connected);
            stage.apply(ClientUpdate::ThreadForked {
                fork_id,
                result: Ok(()),
            });
        } else {
            stage.apply(ClientUpdate::ThreadForked {
                fork_id,
                result: Err("attachment storage is full".into()),
            });
            stage
                .window
                .get_by_label_contains("Couldn’t branch the thread: attachment storage");
        }
        assert_eq!(stage.selected(), Some(stage.thread.id.clone()));
    }
    stage.click_last("Branch in new thread");
    assert_eq!(stage.forks().len(), 1);
}

#[test]
fn a_branch_does_not_pull_the_user_back_from_another_thread() {
    let mut stage = Stage::new();
    stage.click_last("Branch in new thread");
    let (fork_id, _) = stage.forks().remove(0);
    let other = thread(&stage.thread.project_id, "Elsewhere", "replay");
    stage.apply(ClientUpdate::Threads(vec![
        other.clone(),
        stage.thread.clone(),
    ]));
    stage
        .window
        .get_by_role_and_label(Role::Button, "Elsewhere")
        .click();
    steps(&mut stage.window, 5);
    stage.apply(ClientUpdate::ThreadForked {
        fork_id,
        result: Ok(()),
    });
    assert_eq!(stage.selected(), Some(other.id));
}

#[test]
fn the_menu_and_the_palette_branch_from_the_last_finished_turn() {
    let mut stage = Stage::with(|shell, _| {
        turn(shell.model.thread.as_mut().unwrap(), "still going", None);
    });
    stage.click_last("Thread actions");
    stage.click_last("Branch thread");
    let (fork_id, point) = stage.forks().remove(0);
    assert_eq!(point, stage.after(1));
    let result = Err("no".into());
    stage.apply(ClientUpdate::ThreadForked { fork_id, result });

    stage
        .window
        .key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::K);
    steps(&mut stage.window, 5);
    stage.click_last("Branch thread");
    assert_eq!(stage.forks().remove(0).1, stage.after(1));
}

#[test]
fn an_empty_thread_offers_no_branch() {
    let (shell, ..) = shell_with_thread("Empty");
    let mut window = harness(shell);
    steps(&mut window, 5);
    window.get_by_label("Thread actions").click();
    steps(&mut window, 5);
    window.get_by_label("Rename thread");
    assert!(window.query_by_label("Branch thread").is_none());
}

#[test]
fn a_turn_lists_its_branches_but_not_archived_ones() {
    let mut stage = Stage::new();
    let forked = |stage: &Stage, title: &str, turn: usize| {
        let mut fork = thread(&stage.thread.project_id, title, "replay");
        fork.forked_from = Some(ForkOrigin {
            thread_id: stage.thread.id.clone(),
            run_id: Some(stage.runs[turn].clone()),
            title: "Original".into(),
            own_worktree: false,
        });
        fork
    };
    let mut archived = forked(&stage, "Put away", 0);
    archived.archived_at = Some(now());
    let (one, two) = (
        forked(&stage, "One way", 0),
        forked(&stage, "Another way", 0),
    );
    let threads = vec![stage.thread.clone(), archived, one, two.clone()];
    stage.apply(ClientUpdate::Threads(threads));
    stage.window.get_by_label("2 branches");
    stage.click_last("2 branches");
    assert!(
        stage
            .window
            .query_by_label("Open branch Put away")
            .is_none()
    );
    stage.click_last("Open branch Another way");
    assert_eq!(stage.selected(), Some(two.id));
}

#[test]
fn a_new_branch_without_turns_shows_where_it_came_from() {
    let mut stage = Stage::new();
    stage
        .window
        .query_all_by_label("Edit in a branch")
        .next()
        .unwrap()
        .click();
    steps(&mut stage.window, 5);
    let (fork_id, point) = stage.forks().remove(0);
    let before = ForkPoint::Before {
        run_id: stage.runs[0].clone(),
    };
    assert_eq!(point, before);
    let mut fork = thread(&stage.thread.project_id, "Original", "replay");
    fork.id = fork_id.clone();
    fork.forked_from = Some(ForkOrigin {
        thread_id: stage.thread.id.clone(),
        run_id: None,
        title: "Original".into(),
        own_worktree: false,
    });
    stage.open_new_branch(fork, fork_id);
    assert_eq!(stage.window.state().composer_text(), Some("one"));
    let origin = "Branched from Original";
    stage
        .window
        .get_by_role_and_label(Role::Link, origin)
        .click();
    steps(&mut stage.window, 5);
    assert_eq!(stage.selected(), Some(stage.thread.id.clone()));
}

#[test]
fn a_turn_offers_one_branch_however_many_replies_and_approvals_it_holds() {
    use meridian_core::domain::{ProviderRequestKind, RuntimeRequest, TurnItemKind};
    use meridian_core::ids::{RuntimeRequestId, TurnItemId};

    let stage = Stage::with(|shell, thread| {
        let state = shell.model.thread.as_mut().unwrap();
        let run_id = state.runs[1].id.clone();
        let first = state.turn_items.last().unwrap().clone();
        state.runtime_requests.push(RuntimeRequest {
            id: RuntimeRequestId::new(),
            thread_id: thread.id.clone(),
            run_id: Some(run_id),
            parent_item_id: None,
            kind: ProviderRequestKind::Command,
            prompt: "ls".into(),
            payload: None,
            created_at: now() + chrono::TimeDelta::seconds(1),
            resolved_at: Some(now()),
            decision: None,
            input_status: None,
        });
        let mut later = first.clone();
        later.id = TurnItemId::new();
        later.ordinal += 1;
        later.kind = TurnItemKind::AssistantMessage;
        later.text = Some("and a closing word".into());
        later.created_at = now() + chrono::TimeDelta::seconds(2);
        state.turn_items.push(later);
    });
    let offered = stage.window.query_all_by_label("Branch in new thread");
    assert_eq!(offered.count(), 2, "one for each of the two turns");
}

#[test]
fn a_branch_cannot_undo_a_revert_made_in_the_original() {
    use meridian_core::domain::{Checkpoint, CheckpointFile, CheckpointStatus};
    use meridian_core::ids::CheckpointId;
    use meridian_core::revert::{FileRevert, RevertStatus};

    for inherited in [false, true] {
        let stage = Stage::with(|shell, thread| {
            let state = shell.model.thread.as_mut().unwrap();
            if inherited {
                state.thread.as_mut().unwrap().forked_from = Some(ForkOrigin {
                    thread_id: ThreadId::new(),
                    run_id: None,
                    title: "Source".into(),
                    own_worktree: false,
                });
                for run in &mut state.runs {
                    run.metadata.insert(Run::INHERITED.into(), true.into());
                }
            }
            state.checkpoints.push(Checkpoint {
                id: CheckpointId::new(),
                thread_id: thread.id.clone(),
                run_id: state.runs[0].id.clone(),
                ordinal: 1,
                status: CheckpointStatus::Completed,
                commit_id: None,
                parent_commit_id: None,
                files: vec![CheckpointFile {
                    path: "a.rs".into(),
                    added_lines: 1,
                    removed_lines: 0,
                }],
                diff: None,
                error: None,
                folders: vec![],
                repositories: vec![],
                workspace: None,
                revert: Some(FileRevert {
                    status: RevertStatus::Reverted,
                    plan: "plan".into(),
                    repositories: vec![],
                    files: vec!["a.rs".into()],
                    kept: vec![],
                    error: None,
                    requested_at: now(),
                    updated_at: now(),
                }),
                created_at: now(),
            });
        });
        stage.window.get_by_label("Reverted");
        let undo = stage.window.query_by_role_and_label(Role::Button, "Undo");
        assert_eq!(undo.is_none(), inherited);
    }
}
