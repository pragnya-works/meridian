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

fn changed_files(state: &mut ThreadState, turn: usize) {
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

fn state(stage: &mut Stage) -> &mut ThreadState {
    stage.window.state_mut().model.thread.as_mut().unwrap()
}

fn carry_out(stage: &mut Stage, command: OrchestrationCommand) {
    let state = state(stage);
    let decision = Orchestrator::decide(state, &command, now()).unwrap();
    for event in &decision.events {
        state.apply(event);
    }
    steps(&mut stage.window, 6);
}

fn server_rewinds(stage: &mut Stage, run_id: &RunId) {
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        run_id: run_id.clone(),
        files: None,
    };
    carry_out(stage, command);
}

fn asked(stage: &mut Stage) -> Vec<(ThreadId, RunId, Option<RewindFiles>)> {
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

fn choose(stage: &mut Stage, choice: &str) {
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

fn composer(stage: &Stage) -> String {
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
    let command = OrchestrationCommand::ThreadRewindUndo {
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
    let commands = stage.window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::PreviewRevert { .. }]),
        "{commands:?}"
    );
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
        for command in [OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "never".into(),
            attachments: vec![],
            output_schema: None,
        }] {
            let decision = Orchestrator::decide(state, &command, now()).unwrap();
            decision.events.iter().for_each(|event| state.apply(event));
        }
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
