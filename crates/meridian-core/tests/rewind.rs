#[path = "rewind/continuity.rs"]
mod continuity;
#[path = "rewind/files.rs"]
mod files;
#[path = "support/thread.rs"]
mod harness;
#[path = "rewind/thread.rs"]
mod thread;

use harness::Thread;
use meridian_core::domain::{RewindPhase, RunStatus, ThreadState};
use meridian_core::handoff::conversation;
use meridian_core::ids::{CommandId, RunId};
use meridian_core::orchestration::{
    CommandRejection, EffectIntent, OrchestrationCommand, Orchestrator,
};

fn shown(state: &ThreadState) -> Vec<u32> {
    state.runs.iter().map(|run| run.ordinal).collect()
}

fn hidden(state: &ThreadState) -> Vec<u32> {
    state.rewound.runs.iter().map(|run| run.ordinal).collect()
}

fn three_turns() -> (Thread, Vec<RunId>) {
    let mut thread = Thread::new();
    let runs = (1..=3)
        .map(|turn| thread.turn(&[&format!("{turn}.txt")]))
        .collect();
    (thread, runs)
}

#[test]
fn rewinding_hides_the_turn_and_everything_after_it_and_forgets_the_agent() {
    let (mut thread, runs) = three_turns();
    thread.bind(&runs[2]);
    let decision = thread.rewind(&runs[1]);
    assert_eq!(shown(&thread.state), [1]);
    assert_eq!(hidden(&thread.state), [2, 3]);
    let state = &thread.state;
    assert!(!state.rewound.is_empty());
    let visible = state.clone().without_rewound();
    assert!(visible.rewound.is_empty());
    assert_eq!(visible.thread, state.thread);
    assert_eq!(visible.runs, state.runs);
    assert_eq!(visible.messages, state.messages);
    assert_eq!(state.messages.len(), 1);
    assert_eq!(state.turn_items.len(), 1);
    assert_eq!(state.checkpoints.len(), 1);
    assert_eq!(state.rewound.messages.len(), 2);
    assert_eq!(state.rewound.turn_items.len(), 2);
    assert_eq!(state.rewound.checkpoints.len(), 2);
    let record = state.thread.as_ref().unwrap();
    assert_eq!(record.agent_session, None);
    assert_eq!(record.context_usage, None);
    let rewind = record.rewind.as_ref().unwrap();
    assert_eq!(
        (&rewind.run_id, rewind.phase),
        (&runs[1], RewindPhase::Rewound)
    );
    assert!(!state.is_rewinding());
    assert!(matches!(
        decision.effects[..],
        [EffectIntent::CloseProviderSession { .. }]
    ));
}

#[test]
fn undo_brings_the_turns_back_in_the_order_they_happened() {
    let (mut thread, runs) = three_turns();
    let before = thread.state.clone();
    thread.rewind(&runs[1]);
    thread.undo_rewind();
    let state = &thread.state;
    assert_eq!(state.runs, before.runs);
    assert_eq!(state.messages, before.messages);
    assert_eq!(state.turn_items, before.turn_items);
    assert_eq!(state.checkpoints, before.checkpoints);
    assert!(state.rewound.is_empty());
    assert_eq!(state.thread.as_ref().unwrap().rewind, None);
    let again = thread.undo_command();
    assert_eq!(
        thread.decide(&again),
        Err(CommandRejection::NothingToUndoRewind)
    );
}

#[test]
fn the_next_message_makes_a_rewind_final_and_never_reuses_a_hidden_place() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    let next = thread.turn(&["4.txt"]);
    let state = &thread.state;
    assert_eq!(state.thread.as_ref().unwrap().rewind, None);
    assert_eq!(shown(state), [1, 4]);
    assert_eq!(hidden(state), [2, 3]);
    assert_eq!(state.runs.last().unwrap().id, next);
    let mut places = state
        .every_turn_item()
        .map(|item| item.ordinal)
        .collect::<Vec<_>>();
    let all = places.len();
    places.sort_unstable();
    places.dedup();
    assert_eq!(places.len(), all, "turn items keep distinct places");
    let mut places = state
        .every_checkpoint()
        .map(|checkpoint| checkpoint.ordinal)
        .collect::<Vec<_>>();
    places.sort_unstable();
    assert_eq!(places, [1, 2, 3, 4]);
    let undo = thread.undo_command();
    assert_eq!(
        thread.decide(&undo),
        Err(CommandRejection::NothingToUndoRewind)
    );
}

#[test]
fn rewinding_again_before_sending_leaves_only_the_last_step_undoable() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[2]);
    let stale = thread.undo_command();
    thread.rewind(&runs[0]);
    assert_eq!(
        thread.decide(&stale),
        Err(CommandRejection::NothingToUndoRewind)
    );
    assert!(
        thread
            .state
            .thread
            .as_ref()
            .unwrap()
            .rewind
            .as_ref()
            .unwrap()
            .replaces
            .is_none()
    );
    assert_eq!(hidden(&thread.state), [1, 2, 3]);
    thread.undo_rewind();
    assert_eq!(shown(&thread.state), [1, 2]);
    assert_eq!(hidden(&thread.state), [3]);
}

#[test]
fn a_message_steered_into_a_turn_rewinds_with_that_turn() {
    let mut thread = Thread::new();
    thread.turn(&[]);
    let working = thread.send();
    thread.start(&working);
    let steered = thread.steer(&working);
    thread.finish(&working, &[]);
    thread.turn(&[]);
    let message = thread.state.runs[2].trigger_message_id.as_ref().unwrap();
    let item = thread
        .state
        .turn_items
        .iter()
        .find(|item| item.text.as_deref() == Some("also"))
        .unwrap();
    assert_eq!(
        item.payload.as_ref().unwrap()["message_id"],
        message.as_str()
    );
    thread.rewind(&steered);
    assert_eq!(shown(&thread.state), [1]);
    assert_eq!(hidden(&thread.state), [2, 3, 4]);
    let rewind = thread.state.thread.as_ref().unwrap().rewind.as_ref();
    assert_eq!(rewind.unwrap().run_id, working);
}

#[test]
fn a_message_steered_into_an_earlier_turn_stays_with_it() {
    let mut thread = Thread::new();
    let working = thread.send();
    thread.start(&working);
    let queued = thread.send();
    let steered = thread.steer(&working);
    thread.finish(&working, &[]);
    thread.start(&queued);
    thread.finish(&queued, &[]);
    thread.rewind(&queued);
    assert_eq!(shown(&thread.state), [1, 3]);
    assert_eq!(hidden(&thread.state), [2]);
    assert_eq!(thread.state.runs[1].id, steered);
}

#[test]
fn a_rewind_is_refused_while_anything_is_still_moving() {
    let refused = |thread: &mut Thread, run: &RunId| {
        let command = thread.rewind_command(run, None);
        thread.decide(&command).unwrap_err()
    };
    let (mut thread, runs) = three_turns();
    assert_eq!(
        refused(&mut thread, &RunId::new()),
        CommandRejection::RunMissing
    );

    let working = thread.send();
    thread.start(&working);
    assert_eq!(
        refused(&mut thread, &runs[0]),
        CommandRejection::AgentWorking
    );
    let queued = thread.send();
    thread.finish(&working, &[]);
    assert_eq!(thread.state.runs.last().unwrap().status, RunStatus::Queued);
    assert_eq!(
        refused(&mut thread, &runs[0]),
        CommandRejection::AgentWorking
    );
    thread.cancel(&queued);

    thread.commit_in_flight();
    assert_eq!(
        refused(&mut thread, &runs[0]),
        CommandRejection::GitOperationInFlight
    );

    let (mut thread, runs) = three_turns();
    let checkpoint = thread.state.checkpoints[0].id.clone();
    thread.request_revert(&checkpoint);
    assert_eq!(
        refused(&mut thread, &runs[0]),
        CommandRejection::RevertInFlight
    );

    let (mut thread, runs) = three_turns();
    thread.archive();
    assert_eq!(
        refused(&mut thread, &runs[0]),
        CommandRejection::ThreadArchived
    );

    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    assert_eq!(refused(&mut thread, &runs[2]), CommandRejection::RunMissing);
}

#[test]
fn a_rewind_to_the_first_message_leaves_an_empty_thread_that_takes_new_work() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[0]);
    assert!(thread.state.runs.is_empty());
    assert!(thread.state.messages.is_empty());
    assert!(thread.state.turn_items.is_empty());
    thread.turn(&[]);
    assert_eq!(shown(&thread.state), [4]);
}

#[test]
fn an_automatic_title_is_free_to_change_after_its_turns_are_hidden() {
    let (mut thread, runs) = three_turns();
    thread.title_generated_through(3);
    thread.rewind(&runs[1]);
    let title = &thread.state.thread.as_ref().unwrap().title_state;
    assert_eq!((title.scheduled_revision, title.generated_revision), (1, 1));
    thread.undo_rewind();
    let title = &thread.state.thread.as_ref().unwrap().title_state;
    assert_eq!((title.scheduled_revision, title.generated_revision), (3, 3));
}

#[test]
fn a_snapshot_that_arrives_after_its_turn_was_hidden_is_still_recorded() {
    let mut thread = Thread::new();
    thread.turn(&["a.txt"]);
    let last = thread.send();
    thread.start(&last);
    thread.end(&last);
    thread.rewind(&last);
    thread.record(&last, &["b.txt"]);
    assert_eq!(thread.state.checkpoints.len(), 1);
    assert_eq!(thread.state.rewound.checkpoints.len(), 1);
    thread.undo_rewind();
    let start = thread.state.rewind_files_start(&last).unwrap();
    assert_eq!(start.files[0].path, "b.txt");
}

#[test]
fn a_late_word_from_the_old_agent_cannot_bring_its_memory_back() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    let late = thread.bind_command(&runs[2]);
    assert_eq!(thread.decide(&late), Err(CommandRejection::RunMissing));
    assert_eq!(thread.state.thread.as_ref().unwrap().agent_session, None);
}

#[test]
fn a_new_session_is_told_when_removed_turns_left_files_behind() {
    let told = |thread: &mut Thread| {
        let next = thread.send();
        let cwd = "/work";
        let files = Default::default();
        conversation(&thread.state, &next, "agent", cwd, &files).history
    };
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    let history = told(&mut thread).unwrap();
    assert!(history.contains("rewound this conversation"), "{history}");
    assert!(history.contains("may still hold"), "{history}");

    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[0]);
    let history = told(&mut thread).unwrap();
    assert!(history.contains("may still hold"), "{history}");

    let (mut thread, runs) = three_turns();
    let checkpoint = thread.state.checkpoints[0].id.clone();
    thread.request_revert(&checkpoint);
    thread.settle(&checkpoint, Thread::finished(&["1.txt"]));
    thread.rewind(&runs[0]);
    let history = told(&mut thread);
    assert!(
        history
            .as_deref()
            .is_none_or(|text| !text.contains("may still hold")),
        "{history:?}"
    );
}

#[test]
fn a_client_that_replays_the_events_sees_the_same_thread() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    thread.undo_rewind();
    thread.rewind(&runs[2]);
    let mut replayed = ThreadState::default();
    for event in &thread.events {
        replayed.apply(event);
    }
    assert_eq!(replayed, thread.state);
    let mut reloaded = thread.state.clone();
    reloaded.runs.append(&mut reloaded.rewound.runs);
    reloaded.messages.append(&mut reloaded.rewound.messages);
    reloaded.turn_items.append(&mut reloaded.rewound.turn_items);
    reloaded
        .checkpoints
        .append(&mut reloaded.rewound.checkpoints);
    reloaded.settle_rewound();
    assert_eq!(reloaded, thread.state);
}

#[test]
fn a_hidden_run_is_no_longer_a_valid_rewind_target() {
    let (mut thread, runs) = three_turns();
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        run_id: runs[1].clone(),
        files: None,
    };
    thread.apply(command.clone());
    assert_eq!(
        Orchestrator::decide(&thread.state, &command, thread.now),
        Err(CommandRejection::RunMissing),
        "a second decision cannot hide the same run again"
    );
}

#[test]
fn an_unknown_capture_cannot_attach_to_a_different_run() {
    let (mut thread, _) = three_turns();
    let command = OrchestrationCommand::CheckpointCaptured {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        run_id: RunId::new(),
        capture: Default::default(),
    };
    assert_eq!(thread.decide(&command), Err(CommandRejection::RunMissing));
}

#[test]
fn a_completed_commit_allows_rewind_and_a_paused_queue_is_released() {
    let (mut thread, runs) = three_turns();
    thread.commit_in_flight();
    thread.state.git_operations[0].status = meridian_core::git::GitOperationStatus::Succeeded;
    thread.state.thread.as_mut().unwrap().queue_paused = true;
    thread.rewind(&runs[1]);
    assert!(!thread.state.thread.as_ref().unwrap().queue_paused);
}

#[test]
fn no_file_warning_for_a_quiet_turn_but_kept_paths_still_need_one() {
    use meridian_core::revert::{KeptFile, KeptReason, RevertResult};
    let mut thread = Thread::new();
    thread.turn(&[]);
    let quiet = thread.turn(&[]);
    thread.rewind(&quiet);
    let next = thread.send();
    let history = conversation(&thread.state, &next, "agent", "/work", &Default::default())
        .history
        .unwrap();
    assert!(!history.contains("may still hold"));
    let (mut thread, runs) = three_turns();
    let first = thread.state.checkpoints[0].id.clone();
    thread.request_revert(&first);
    thread.settle(
        &first,
        RevertResult::Finished {
            files: vec!["1.txt".into(), "3.txt".into()],
            kept: vec![KeptFile {
                path: "2.txt".into(),
                reason: KeptReason::ChangedSince,
            }],
        },
    );
    thread.rewind(&runs[1]);
    let next = thread.send();
    let history = conversation(&thread.state, &next, "agent", "/work", &Default::default())
        .history
        .unwrap();
    assert!(history.contains("may still hold"));
}
