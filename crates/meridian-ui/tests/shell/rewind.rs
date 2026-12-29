use super::forks::Stage;
use super::steps;
use super::support::now;
use egui::accesskit::Role;
use egui_kittest::kittest::{NodeT, Queryable};
use meridian_core::domain::{
    Checkpoint, CheckpointFile, CheckpointStatus, RewindPhase, ThreadState,
};
use meridian_core::ids::{CheckpointId, CommandId, MessageId, RunId, ThreadId};
use meridian_core::orchestration::{
    OrchestrationCommand, Orchestrator, RewindFiles, TerminalRunStatus,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};

pub(super) fn changed_files(state: &mut ThreadState, turn: usize) {
    let run = &state.runs[turn];
    state.checkpoints.push(Checkpoint {
        id: CheckpointId::new(),
        thread_id: run.thread_id.clone(),
        run_id: run.id.clone(),
        ordinal: turn as u32 + 1,
        status: CheckpointStatus::Completed,
        commit_id: Some("after".into()),
        parent_commit_id: Some("before".into()),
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
        revert: None,
        created_at: now(),
    });
}

pub(super) fn state(stage: &mut Stage) -> &mut ThreadState {
    stage.window.state_mut().model.thread.as_mut().unwrap()
}

pub(super) fn carry_out(stage: &mut Stage, command: OrchestrationCommand) {
    let state = state(stage);
    let decision = Orchestrator::decide(state, &command, now()).unwrap();
    for event in &decision.events {
        state.apply(event);
    }
    steps(&mut stage.window, 6);
}

pub(super) fn server_rewinds(stage: &mut Stage, run_id: &RunId) {
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        run_id: run_id.clone(),
        files: None,
    };
    carry_out(stage, command);
}

pub(super) fn asked(stage: &mut Stage) -> Vec<(ThreadId, RunId, Option<RewindFiles>)> {
    let commands = stage.window.state_mut().take_commands();
    commands
        .into_iter()
        .filter_map(|command| match command {
            ClientCommand::RewindThread(input) => {
                Some((input.thread_id, input.run_id, input.files))
            }
            _ => None,
        })
        .collect()
}

pub(super) fn choose(stage: &mut Stage, choice: &str) {
    stage.click_last("Rewind to here");
    stage
        .window
        .get_by_role_and_label(Role::Button, choice)
        .click();
    steps(&mut stage.window, 5);
}

fn disabled(stage: &Stage, label: &str) -> bool {
    let button = stage.window.get_by_role_and_label(Role::Button, label);
    button.accesskit_node().is_disabled()
}

pub(super) fn composer(stage: &Stage) -> String {
    let text = stage.window.state().composer_text();
    text.unwrap_or_default().to_owned()
}

#[test]
fn rewinding_a_message_puts_it_back_in_the_composer_and_undo_takes_it_out() {
    let mut stage = Stage::new();
    choose(&mut stage, "Rewind conversation");
    let thread_id = stage.thread.id.clone();
    let second = stage.runs[1].clone();
    assert_eq!(asked(&mut stage), [(thread_id, second.clone(), None)]);
    assert_eq!(composer(&stage), "", "nothing moves until the server does");

    server_rewinds(&mut stage, &second);
    assert!(stage.window.query_by_label("second answer").is_none());
    stage.window.get_by_label("first answer");
    stage
        .window
        .get_by_label_contains("Rewound past 1 turn. Send a message");
    assert_eq!(composer(&stage), "two");

    stage.click_last("Undo rewind");
    let commands = stage.window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::UndoRewind { .. }]),
        "{commands:?}"
    );
    let rewind_id = state(&mut stage)
        .thread
        .as_ref()
        .unwrap()
        .rewind
        .as_ref()
        .unwrap()
        .id
        .clone();
    assert!(
        matches!(&commands[..],[ClientCommand::UndoRewind{thread_id,rewind_id:id}] if thread_id == &stage.thread.id && id == &rewind_id)
    );
    let command = OrchestrationCommand::ThreadRewindUndo {
        rewind_id,
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
    };
    carry_out(&mut stage, command);
    assert_eq!(composer(&stage), "", "the untouched message leaves again");
    stage.window.get_by_label("second answer");
    assert!(
        stage
            .window
            .query_by_label_contains("Rewound past")
            .is_none()
    );
}

#[test]
fn what_the_user_already_typed_is_never_replaced() {
    let mut stage = Stage::new();
    stage.window.get_by_role(Role::MultilineTextInput).focus();
    steps(&mut stage.window, 2);
    stage
        .window
        .get_by_role(Role::MultilineTextInput)
        .type_text("my own words");
    steps(&mut stage.window, 4);
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &second);
    assert_eq!(composer(&stage), "my own words");
    stage.click_last("Undo rewind");
    assert_eq!(composer(&stage), "my own words");
}

#[test]
fn file_choices_need_file_changes_and_open_a_review_before_anything_moves() {
    let mut stage = Stage::new();
    stage.click_last("Rewind to here");
    assert!(disabled(&stage, "Rewind conversation and files"));
    assert!(disabled(&stage, "Revert files only"));
    assert!(!disabled(&stage, "Rewind conversation"));

    let mut stage = Stage::with(|shell, _| {
        changed_files(shell.model.thread.as_mut().unwrap(), 1);
    });
    choose(&mut stage, "Rewind conversation and files");
    stage.window.get_by_label("Rewind conversation and files?");
    assert_eq!(composer(&stage), "");
    assert_eq!(state(&mut stage).runs.len(), 2);
    let commands = stage.window.state_mut().take_commands();
    let [
        ClientCommand::PreviewRevert {
            thread_id,
            checkpoint_id,
        },
    ] = &commands[..]
    else {
        panic!("expected one preview, got {commands:?}")
    };
    assert_eq!(thread_id, &stage.thread.id);
    let second = stage.runs[1].clone();
    let checkpoint = state(&mut stage)
        .checkpoints
        .iter()
        .find(|entry| entry.run_id == second)
        .unwrap();
    assert_eq!(checkpoint_id, &checkpoint.id);
}

#[test]
fn files_only_opens_the_usual_revert_review() {
    let mut stage = Stage::with(|shell, _| {
        changed_files(shell.model.thread.as_mut().unwrap(), 1);
    });
    choose(&mut stage, "Revert files only");
    stage.window.get_by_label("Revert file changes?");
}

#[test]
fn nothing_can_be_rewound_while_the_agent_works_or_the_thread_is_archived() {
    let mut stage = Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        super::forks::turn(state, "three", None);
    });
    stage.click_last("Rewind to here");
    assert!(stage.window.query_by_label("Rewind conversation").is_none());

    let mut stage = Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        state.thread.as_mut().unwrap().archived_at = Some(now());
    });
    stage.click_last("Rewind to here");
    assert!(stage.window.query_by_label("Rewind conversation").is_none());
}

#[test]
fn a_thread_rewound_to_its_first_message_still_offers_undo() {
    let mut stage = Stage::new();
    let first = stage.runs[0].clone();
    server_rewinds(&mut stage, &first);
    stage.window.get_by_label_contains("Rewound past 2 turns");
    stage
        .window
        .get_by_role_and_label(Role::Button, "Undo rewind");
    stage.window.get_by_label("Send a message to start");
}

#[test]
fn a_refused_rewind_leaves_the_composer_alone() {
    let mut stage = Stage::new();
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    stage.apply(ClientUpdate::ThreadRewound {
        thread_id: stage.thread.id.clone(),
        result: Err("the agent is working".into()),
    });
    server_rewinds(&mut stage, &second);
    assert_eq!(
        composer(&stage),
        "",
        "another window's rewind fills nothing"
    );
}

#[test]
fn files_on_their_way_hold_back_undo_and_say_so() {
    let mut stage = Stage::with(|shell, _| {
        changed_files(shell.model.thread.as_mut().unwrap(), 1);
    });
    let second = stage.runs[1].clone();
    let checkpoint_id = state(&mut stage).checkpoints[0].id.clone();
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        run_id: second,
        files: Some(RewindFiles {
            checkpoint_id,
            plan: "plan".into(),
        }),
    };
    carry_out(&mut stage, command);
    stage
        .window
        .get_by_label("Putting files back before rewinding…");
    assert!(stage.window.query_by_label("Undo rewind").is_none());
    stage.window.get_by_label("second answer");
    let rewind = state(&mut stage).thread.clone().unwrap().rewind.unwrap();
    assert_eq!(rewind.phase, RewindPhase::RevertingFiles);
}

#[test]
fn rewinding_further_swaps_the_untouched_message_for_the_earlier_one() {
    let mut stage = Stage::new();
    let (first, second) = (stage.runs[0].clone(), stage.runs[1].clone());
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &second);
    assert_eq!(composer(&stage), "two");
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &first);
    assert_eq!(composer(&stage), "one");
    let rewind_id = state(&mut stage)
        .thread
        .as_ref()
        .unwrap()
        .rewind
        .as_ref()
        .unwrap()
        .id
        .clone();
    stage.click_last("Undo rewind");
    let command = OrchestrationCommand::ThreadRewindUndo {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        rewind_id,
    };
    carry_out(&mut stage, command);
    stage.window.get_by_label("first answer");
    assert!(stage.window.query_by_label("second answer").is_none());
    assert!(stage.window.query_by_label("Undo rewind").is_none());
}

#[test]
fn a_refused_undo_keeps_the_message_in_the_composer() {
    let mut stage = Stage::new();
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &second);
    stage.click_last("Undo rewind");
    assert_eq!(
        composer(&stage),
        "two",
        "nothing moves until the server does"
    );
}

#[test]
fn queued_messages_that_never_ran_are_not_counted_as_turns() {
    let mut stage = Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        super::forks::turn(state, "three", None);
        let working = state.runs.last().unwrap().id.clone();
        let thread_id = state.thread.as_ref().unwrap().id.clone();
        let message = OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "never".into(),
            attachments: vec![],
            output_schema: None,
        };
        let decision = Orchestrator::decide(state, &message, now()).unwrap();
        decision.events.iter().for_each(|event| state.apply(event));
        let queued = state.runs.last().unwrap().id.clone();
        for command in [
            OrchestrationCommand::RunCancelQueued {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: queued,
            },
            OrchestrationCommand::ProviderTurnFinished {
                command_id: CommandId::new(),
                thread_id,
                run_id: working,
                status: TerminalRunStatus::Completed,
                error: None,
            },
        ] {
            let decision = Orchestrator::decide(state, &command, now()).unwrap();
            decision.events.iter().for_each(|event| state.apply(event));
        }
    });
    let second = stage.runs[1].clone();
    server_rewinds(&mut stage, &second);
    stage.window.get_by_label_contains("Rewound past 2 turns");
}

#[test]
fn a_pending_rewind_blocks_duplicate_clicks_until_the_request_is_refused() {
    let mut stage = Stage::new();
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
    stage.click_last("Rewind to here");
    assert!(stage.window.query_by_label("Rewind conversation").is_none());
    assert!(asked(&mut stage).is_empty());
    stage.apply(ClientUpdate::ThreadRewound {
        thread_id: stage.thread.id.clone(),
        result: Err("try again".into()),
    });
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
}

#[test]
fn selecting_a_steered_message_reopens_its_own_text() {
    let mut stage = Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        let target = super::forks::turn(state, "main", None);
        let thread_id = state.thread.as_ref().unwrap().id.clone();
        let mut apply = |command| {
            let decision = Orchestrator::decide(state, &command, now()).unwrap();
            for event in &decision.events {
                state.apply(event);
            }
            state.runs.last().unwrap().id.clone()
        };
        let run_id = apply(OrchestrationCommand::MessageSteer {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            target_run_id: target.clone(),
            text: "also".into(),
            attachments: vec![],
        });
        apply(OrchestrationCommand::ProviderSteerStarted {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id: run_id.clone(),
            target_run_id: target.clone(),
        });
        apply(OrchestrationCommand::ProviderSteerSettled {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
            target_run_id: target.clone(),
            outcome: meridian_core::orchestration::SteerOutcome::Delivered,
        });
        apply(OrchestrationCommand::ProviderTurnFinished {
            command_id: CommandId::new(),
            thread_id,
            run_id: target,
            status: TerminalRunStatus::Completed,
            error: None,
        });
    });
    let selected = state(&mut stage).runs.last().unwrap().id.clone();
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage)[0].1, selected);
    server_rewinds(&mut stage, &selected);
    assert_eq!(composer(&stage), "also");
    assert_eq!(state(&mut stage).runs.len(), 2);
}
