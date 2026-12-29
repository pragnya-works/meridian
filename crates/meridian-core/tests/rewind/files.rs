use super::{Thread, hidden, shown, three_turns};
use meridian_core::domain::RewindPhase;
use meridian_core::ids::{CheckpointId, RunId};
use meridian_core::orchestration::{CommandRejection, EffectIntent, ForkPoint, RewindFiles};
use meridian_core::revert::{RevertResult, RevertStatus};

fn phase(thread: &Thread) -> Option<RewindPhase> {
    let rewind = thread.state.thread.as_ref().unwrap().rewind.as_ref();
    rewind.map(|rewind| rewind.phase)
}

fn with_files(thread: &mut Thread, run: &RunId, checkpoint: &CheckpointId) -> Vec<EffectIntent> {
    let files = RewindFiles {
        checkpoint_id: checkpoint.clone(),
        plan: "plan".into(),
    };
    let command = thread.rewind_command(run, Some(files));
    thread.apply(command).effects
}

fn checkpoints(thread: &Thread) -> Vec<CheckpointId> {
    thread
        .state
        .every_checkpoint()
        .map(|checkpoint| checkpoint.id.clone())
        .collect()
}

#[test]
fn the_conversation_moves_only_once_the_files_are_back() {
    let (mut thread, runs) = three_turns();
    let turn = checkpoints(&thread)[1].clone();
    let effects = with_files(&mut thread, &runs[1], &turn);
    assert_eq!(
        effects,
        [EffectIntent::RevertFiles {
            thread_id: thread.id.clone(),
            checkpoint_id: turn.clone()
        }]
    );
    assert_eq!(shown(&thread.state), [1, 2, 3]);
    assert_eq!(phase(&thread), Some(RewindPhase::RevertingFiles));
    assert!(thread.state.is_rewinding());
    let send = thread.send_command();
    assert_eq!(thread.decide(&send), Err(CommandRejection::RewindInFlight));
    let again = thread.rewind_command(&runs[0], None);
    assert_eq!(thread.decide(&again), Err(CommandRejection::RewindInFlight));

    let decision = thread.settle(&turn, Thread::finished(&["2.txt", "3.txt"]));
    assert!(matches!(
        decision.effects[..],
        [EffectIntent::CloseProviderSession { .. }]
    ));
    assert_eq!(shown(&thread.state), [1]);
    assert_eq!(hidden(&thread.state), [2, 3]);
    assert_eq!(phase(&thread), Some(RewindPhase::Rewound));
}

#[test]
fn files_that_cannot_go_back_leave_the_conversation_where_it_was() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[2]);
    let kept = thread.state.thread.as_ref().unwrap().rewind.clone();
    let turn = checkpoints(&thread)[1].clone();
    with_files(&mut thread, &runs[1], &turn);
    let failed = RevertResult::Failed {
        message: "review it again".into(),
    };
    thread.settle(&turn, failed);
    assert_eq!(shown(&thread.state), [1, 2]);
    assert_eq!(thread.state.thread.as_ref().unwrap().rewind, kept);
    assert_eq!(thread.revert_status(&turn), Some(RevertStatus::Failed));
    let send = thread.send_command();
    thread.apply(send);
}

#[test]
fn undoing_a_rewind_puts_the_files_back_before_the_conversation() {
    let (mut thread, runs) = three_turns();
    let turn = checkpoints(&thread)[1].clone();
    with_files(&mut thread, &runs[1], &turn);
    thread.settle(&turn, Thread::finished(&["2.txt"]));
    let effects = thread.undo_rewind().effects;
    assert!(matches!(effects[..], [EffectIntent::RevertFiles { .. }]));
    assert_eq!(phase(&thread), Some(RewindPhase::RestoringFiles));
    assert_eq!(shown(&thread.state), [1]);

    let failed = RevertResult::Failed {
        message: "the branch changed".into(),
    };
    thread.settle(&turn, failed);
    assert_eq!(phase(&thread), Some(RewindPhase::Rewound));
    assert_eq!(shown(&thread.state), [1]);

    thread.undo_rewind();
    thread.settle(&turn, Thread::finished(&["2.txt"]));
    assert_eq!(phase(&thread), None);
    assert_eq!(shown(&thread.state), [1, 2, 3]);
    assert_eq!(thread.revert_status(&turn), Some(RevertStatus::Undone));
}

#[test]
fn a_file_rewind_starts_at_the_first_turn_that_still_has_changes_to_take_back() {
    let mut thread = Thread::new();
    let quiet = thread.turn(&[]);
    thread.turn(&["a.txt"]);
    let later = thread.turn(&["b.txt"]);
    let ids = checkpoints(&thread);
    let starts = |thread: &Thread, run: &RunId| {
        let start = thread.state.rewind_files_start(run);
        start.map(|checkpoint| checkpoint.id.clone())
    };
    assert_eq!(starts(&thread, &quiet), Some(ids[1].clone()));
    let wrong = thread.rewind_command(
        &quiet,
        Some(RewindFiles {
            checkpoint_id: ids[2].clone(),
            plan: "plan".into(),
        }),
    );
    assert_eq!(
        thread.decide(&wrong),
        Err(CommandRejection::NothingToRevert)
    );
    thread.request_revert(&ids[2]);
    thread.settle(&ids[2], Thread::finished(&["b.txt"]));
    assert_eq!(starts(&thread, &later), None);
    assert_eq!(starts(&thread, &quiet), Some(ids[1].clone()));
}

#[test]
fn a_branch_rewinds_its_copied_conversation_but_not_the_originals_files() {
    let (mut thread, runs) = three_turns();
    let mut branch = thread.branch(ForkPoint::After {
        run_id: runs[2].clone(),
    });
    let copied = branch.state.runs[1].id.clone();
    assert_eq!(branch.state.rewind_files_start(&copied), None);
    branch.rewind(&copied);
    assert_eq!(shown(&branch.state), [1]);
    assert_eq!(shown(&thread.state), [1, 2, 3]);
    thread.rewind(&runs[1]);
    let after = thread.branch(ForkPoint::After {
        run_id: runs[0].clone(),
    });
    assert!(after.state.rewound.is_empty());
    assert_eq!(after.state.thread.unwrap().rewind, None);
}

#[test]
fn reverting_an_earlier_turn_later_is_still_allowed_and_sees_the_hidden_one() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[1]);
    let first = thread.state.checkpoints[0].id.clone();
    thread.request_revert(&first);
    assert!(thread.state.is_reverting());
}
