use super::forks::Stage;
use super::rewind::{asked, carry_out, changed_files, choose, composer, server_rewinds, state};
use super::steps;
use super::support::now;
use egui::accesskit::Role;
use egui_kittest::kittest::Queryable;
use meridian_core::domain::ThreadState;
use meridian_core::ids::{CheckpointId, CommandId, EventId, RunId};
use meridian_core::orchestration::{
    DomainEvent, DomainEventKind, OrchestrationCommand, Orchestrator, RewindFiles,
};
use meridian_core::revert::{
    FileChange, FileRevert, KeptFile, KeptReason, PlannedFile, RevertPreview, RevertResult,
    RevertStatus,
};
use meridian_ui::client::{ClientCommand, ClientUpdate};

fn reconnect(stage: &mut Stage) {
    stage.apply(ClientUpdate::Disconnected);
    stage.apply(ClientUpdate::Connected);
}

fn undo_command(stage: &mut Stage) -> OrchestrationCommand {
    let thread = state(stage).thread.clone().unwrap();
    OrchestrationCommand::ThreadRewindUndo {
        rewind_id: thread.rewind.unwrap().id,
        command_id: CommandId::new(),
        thread_id: thread.id,
    }
}

fn with_changes() -> Stage {
    Stage::with(|shell, _| {
        changed_files(shell.model.thread.as_mut().unwrap(), 1);
    })
}

fn review_rewind(stage: &mut Stage) {
    choose(stage, "Rewind conversation and files");
    let commands = stage.window.state_mut().take_commands();
    let [ClientCommand::PreviewRevert { checkpoint_id, .. }] = &commands[..] else {
        panic!("expected one preview, got {commands:?}")
    };
    stage.apply(ClientUpdate::RevertPreview {
        checkpoint_id: checkpoint_id.clone(),
        result: Ok(Box::new(RevertPreview {
            plan: "plan".into(),
            turns: 1,
            files: vec![PlannedFile {
                path: "a.rs".into(),
                change: FileChange::Restore,
                edited: false,
            }],
            kept: vec![],
            unrecorded_turns: 0,
            warnings: vec![],
        })),
    });
}

fn settles(stage: &mut Stage, checkpoint_id: CheckpointId) {
    let command = OrchestrationCommand::CheckpointRevertSettled {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        checkpoint_id,
        result: RevertResult::Finished {
            files: vec!["a.rs".into()],
            kept: vec![],
        },
    };
    carry_out(stage, command);
}

fn server_rewinds_files(stage: &mut Stage, run_id: RunId, files: RewindFiles) {
    let checkpoint_id = files.checkpoint_id.clone();
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        run_id,
        files: Some(files),
    };
    carry_out(stage, command);
    settles(stage, checkpoint_id);
}

fn confirm_rewind(stage: &mut Stage) -> (RunId, RewindFiles) {
    stage.click_last("Rewind and revert 1 file");
    let mut requests = asked(stage);
    assert_eq!(requests.len(), 1);
    let (_, run_id, files) = requests.remove(0);
    (run_id, files.unwrap())
}

fn failed_undo_of_another_turn(stage: &mut Stage) -> ClientUpdate {
    let mut checkpoint = state(stage).rewound.checkpoints[0].clone();
    checkpoint.id = CheckpointId::new();
    checkpoint.run_id = stage.runs[0].clone();
    checkpoint.ordinal = 99;
    checkpoint.revert = Some(FileRevert {
        status: RevertStatus::Reverted,
        plan: "other".into(),
        repositories: vec![],
        files: vec![],
        kept: vec![],
        error: Some("could not put a file back".into()),
        requested_at: now(),
        updated_at: now(),
    });
    ClientUpdate::Events(vec![meridian_store::StoredEvent {
        sequence: 1,
        event: DomainEvent {
            id: EventId::new(),
            thread_id: stage.thread.id.clone(),
            run_id: Some(checkpoint.run_id.clone()),
            occurred_at: now(),
            kind: DomainEventKind::CheckpointUpdated { checkpoint },
        },
    }])
}

fn event_before_reload(stage: &mut Stage, command: OrchestrationCommand, expected: &str) {
    let before = state(stage).clone();
    reconnect(stage);
    let commands = stage.window.state_mut().take_commands();
    let load_id = commands
        .iter()
        .find_map(|command| match command {
            ClientCommand::LoadThread { thread_id, load_id } if thread_id == &stage.thread.id => {
                Some(*load_id)
            }
            _ => None,
        })
        .expect("reconnect must reload the selected thread");
    let events = Orchestrator::decide(&before, &command, now())
        .unwrap()
        .events;
    let updates = events
        .into_iter()
        .zip(1..)
        .map(|(event, sequence)| meridian_store::StoredEvent { sequence, event })
        .collect();
    stage.apply(ClientUpdate::Events(updates));
    assert!(stage.window.state().model.is_loading_thread());
    assert_eq!(composer(stage), expected);
    let after = state(stage).clone();
    assert_ne!(after, before);
    stage.apply(ClientUpdate::ThreadState {
        thread_id: stage.thread.id.clone(),
        load_id,
        state: Box::new(before),
    });
    assert!(!stage.window.state().model.is_loading_thread());
    assert_eq!(stage.window.state().model.thread.as_ref(), Some(&after));
    assert_eq!(composer(stage), expected);
}

#[test]
fn rewind_and_undo_events_reach_the_composer_before_the_reload_returns() {
    let mut stage = Stage::new();
    choose(&mut stage, "Rewind conversation");
    let second = stage.runs[1].clone();
    let rewind = rewinds(state(&mut stage), &second);
    event_before_reload(&mut stage, rewind, "two");

    stage.click_last("Undo rewind");
    let undo = undo_command(&mut stage);
    event_before_reload(&mut stage, undo, "");
}

#[test]
fn a_rewind_saved_before_the_line_dropped_still_returns_the_message() {
    let mut stage = Stage::new();
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    reconnect(&mut stage);
    server_rewinds(&mut stage, &second);
    assert_eq!(composer(&stage), "two");
}

#[test]
fn an_undo_saved_before_the_line_dropped_still_takes_the_message_back() {
    let mut stage = Stage::new();
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &second);
    assert_eq!(composer(&stage), "two");
    let undo = undo_command(&mut stage);
    stage.click_last("Undo rewind");
    reconnect(&mut stage);
    carry_out(&mut stage, undo);
    assert_eq!(composer(&stage), "");
}

#[test]
fn a_request_lost_with_the_line_does_not_lock_the_buttons() {
    let mut stage = Stage::new();
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
    reconnect(&mut stage);
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
}

#[test]
fn a_refused_file_rewind_tried_again_still_returns_the_message() {
    let mut stage = with_changes();
    review_rewind(&mut stage);
    confirm_rewind(&mut stage);
    stage.apply(ClientUpdate::ThreadRewound {
        thread_id: stage.thread.id.clone(),
        result: Err("the agent is working".into()),
    });
    assert_eq!(composer(&stage), "", "a refused rewind returns nothing");
    let (run_id, files) = confirm_rewind(&mut stage);
    server_rewinds_files(&mut stage, run_id, files);
    assert_eq!(composer(&stage), "two");
}

#[test]
fn another_turns_failed_undo_does_not_forget_the_one_under_way() {
    let mut stage = with_changes();
    review_rewind(&mut stage);
    let (run_id, files) = confirm_rewind(&mut stage);
    let checkpoint_id = files.checkpoint_id.clone();
    server_rewinds_files(&mut stage, run_id, files);
    assert_eq!(composer(&stage), "two");
    let undo = undo_command(&mut stage);
    stage.click_last("Undo rewind");
    let unrelated = failed_undo_of_another_turn(&mut stage);
    stage.apply(unrelated);
    carry_out(&mut stage, undo);
    settles(&mut stage, checkpoint_id);
    assert_eq!(composer(&stage), "");
}

fn rewinds(state: &ThreadState, run_id: &RunId) -> OrchestrationCommand {
    OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: state.thread.as_ref().unwrap().id.clone(),
        run_id: run_id.clone(),
        files: None,
    }
}

fn undoes(state: &ThreadState) -> OrchestrationCommand {
    let thread = state.thread.clone().unwrap();
    OrchestrationCommand::ThreadRewindUndo {
        rewind_id: thread.rewind.unwrap().id,
        command_id: CommandId::new(),
        thread_id: thread.id,
    }
}

fn seen_at_once(
    stage: &mut Stage,
    first: OrchestrationCommand,
    then: impl FnOnce(&ThreadState) -> OrchestrationCommand,
) {
    let mut ahead = state(stage).clone();
    let mut events = Vec::new();
    let mut run = |ahead: &mut ThreadState, command: OrchestrationCommand| {
        for event in Orchestrator::decide(ahead, &command, now()).unwrap().events {
            ahead.apply(&event);
            let sequence = events.len() as i64 + 1;
            events.push(meridian_store::StoredEvent { sequence, event });
        }
    };
    run(&mut ahead, first);
    let then = then(&ahead);
    run(&mut ahead, then);
    stage.apply(ClientUpdate::Events(events));
}

fn three_turns() -> Stage {
    Stage::with(|shell, _| {
        let state = shell.model.thread.as_mut().unwrap();
        super::forks::turn(state, "three", Some("third answer"));
    })
}

#[test]
fn a_farther_rewind_from_elsewhere_does_not_leave_the_buttons_locked() {
    let mut stage = three_turns();
    let (second, third) = {
        let runs = &state(&mut stage).runs;
        (runs[1].id.clone(), runs[2].id.clone())
    };
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage)[0].1, third);
    let first = rewinds(state(&mut stage), &third);
    seen_at_once(&mut stage, first, |ahead| rewinds(ahead, &second));
    assert_eq!(composer(&stage), "");
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
}

#[test]
fn a_rewind_undone_elsewhere_before_it_was_drawn_does_not_lock_the_buttons() {
    let mut stage = Stage::new();
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
    let first = rewinds(state(&mut stage), &second);
    seen_at_once(&mut stage, first, undoes);
    assert_eq!(composer(&stage), "");
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
}

fn type_message(stage: &mut Stage, text: &str) {
    let composer = stage.window.get_by_role(Role::MultilineTextInput);
    composer.focus();
    composer.type_text(text);
    steps(&mut stage.window, 4);
}

#[test]
fn typing_after_a_rewind_goes_after_the_restored_message() {
    let mut stage = Stage::new();
    stage.window.get_by_role(Role::MultilineTextInput).focus();
    steps(&mut stage.window, 2);
    let second = stage.runs[1].clone();
    choose(&mut stage, "Rewind conversation");
    server_rewinds(&mut stage, &second);
    type_message(&mut stage, "!");
    assert_eq!(composer(&stage), "two!");
}

#[test]
fn nothing_can_be_rewound_while_a_message_is_still_sending() {
    let mut stage = Stage::new();
    type_message(&mut stage, "next");
    stage.window.key_press(egui::Key::Enter);
    steps(&mut stage.window, 4);
    let commands = stage.window.state_mut().take_commands();
    assert!(
        matches!(&commands[..], [ClientCommand::SendMessage { .. }]),
        "{commands:?}"
    );
    stage.click_last("Rewind to here");
    assert!(stage.window.query_by_label("Rewind conversation").is_none());
}

#[test]
fn a_resync_does_not_leave_the_buttons_locked() {
    let mut stage = Stage::new();
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
    stage.apply(ClientUpdate::ResyncRequired);
    choose(&mut stage, "Rewind conversation");
    assert_eq!(asked(&mut stage).len(), 1);
}

#[test]
fn files_left_behind_by_a_rewind_are_said_so() {
    let mut stage = with_changes();
    review_rewind(&mut stage);
    let (run_id, files) = confirm_rewind(&mut stage);
    let checkpoint_id = files.checkpoint_id.clone();
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        run_id,
        files: Some(files),
    };
    carry_out(&mut stage, command);
    let settled = OrchestrationCommand::CheckpointRevertSettled {
        command_id: CommandId::new(),
        thread_id: stage.thread.id.clone(),
        checkpoint_id,
        result: RevertResult::Finished {
            files: vec!["a.rs".into()],
            kept: vec![KeptFile {
                path: "b.rs".into(),
                reason: KeptReason::ChangedSince,
            }],
        },
    };
    carry_out(&mut stage, settled);
    stage
        .window
        .get_by_label_contains("1 file was left as it is.");
}
