use super::{Thread, hidden, shown, three_turns};
use meridian_core::domain::{Checkpoint, CheckpointStatus, RewindPhase};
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
        [
            EffectIntent::RevertFiles {
                thread_id: thread.id.clone(),
                checkpoint_id: turn.clone()
            },
            EffectIntent::CloseProviderSession {
                thread_id: thread.id.clone(),
                provider_instance_id: "agent".into()
            },
        ]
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
    thread.settle(&first, Thread::finished(&["1.txt", "2.txt", "3.txt"]));
    for hidden in &thread.state.rewound.checkpoints {
        assert_eq!(thread.state.reverted_by(hidden).unwrap().id, first);
        assert_eq!(
            thread.state.files_taken_back(hidden).collect::<Vec<_>>(),
            [hidden.files[0].path.as_str()]
        );
    }
}

#[test]
fn a_missing_failed_or_unusable_record_cannot_shift_the_restore_boundary() {
    let unusable: [fn(&mut Vec<Checkpoint>); 4] = [
        |checkpoints| checkpoints[0].parent_commit_id = None,
        |checkpoints| checkpoints[0].status = CheckpointStatus::Failed,
        |checkpoints| {
            checkpoints[0].status = CheckpointStatus::Failed;
            checkpoints[0].files.clear();
        },
        |checkpoints| {
            checkpoints.remove(0);
        },
    ];
    for spoil in unusable {
        let (mut thread, runs) = three_turns();
        spoil(&mut thread.state.checkpoints);
        assert!(thread.state.rewind_files_start(&runs[0]).is_none());
        let later = thread.state.rewind_files_start(&runs[1]);
        assert_eq!(later.map(|entry| &entry.run_id), Some(&runs[1]));
    }
}

#[test]
fn a_snapshot_recorded_twice_keeps_the_first_record_as_the_boundary() {
    let (mut thread, runs) = three_turns();
    let first = thread.state.checkpoints[0].clone();
    let mut again = first.clone();
    again.id = CheckpointId::new();
    again.ordinal = 99;
    thread.state.checkpoints.push(again);
    assert_eq!(thread.state.rewind_files_start(&runs[0]), Some(&first));
}

#[test]
fn a_record_with_no_files_passes_the_restore_boundary_to_the_next_turn() {
    let (mut thread, runs) = three_turns();
    thread.state.checkpoints[0].files.clear();
    let next = thread.state.rewind_files_start(&runs[0]);
    assert_eq!(next.map(|entry| &entry.run_id), Some(&runs[1]));
}

#[test]
fn direct_undo_is_for_visible_checkpoints_only() {
    use meridian_core::orchestration::OrchestrationCommand;
    let (mut thread, runs) = three_turns();
    let turn = checkpoints(&thread)[1].clone();
    with_files(&mut thread, &runs[1], &turn);
    thread.settle(&turn, Thread::finished(&["2.txt", "3.txt"]));
    let command = OrchestrationCommand::CheckpointRevertUndo {
        command_id: meridian_core::ids::CommandId::new(),
        thread_id: thread.id.clone(),
        checkpoint_id: turn.clone(),
    };
    assert_eq!(
        thread.decide(&command),
        Err(CommandRejection::CheckpointMissing)
    );
    thread.state.rewound.checkpoints[0].revert = None;
    let undo = thread.undo_command();
    assert_eq!(thread.decide(&undo), Err(CommandRejection::NothingToUndo));
    assert_eq!(shown(&thread.state), [1]);
}

#[test]
fn a_successful_second_rewind_drops_the_old_undo_even_with_files() {
    let (mut thread, runs) = three_turns();
    thread.rewind(&runs[2]);
    let turn = checkpoints(&thread)[1].clone();
    with_files(&mut thread, &runs[1], &turn);
    thread.settle(&turn, Thread::finished(&["2.txt", "3.txt"]));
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
    thread.undo_rewind();
    thread.settle(&turn, Thread::finished(&["2.txt", "3.txt"]));
    assert_eq!(shown(&thread.state), [1, 2]);
    assert_eq!(hidden(&thread.state), [3]);
}

#[test]
fn files_a_hidden_turn_changed_are_still_taken_back_from_an_earlier_message() {
    let mut thread = Thread::new();
    thread.turn(&["1.txt"]);
    let quiet = thread.turn(&[]);
    let gone = thread.turn(&["3.txt"]);
    thread.rewind(&gone);
    let next = thread.send();
    thread.start(&next);
    thread.end(&next);
    thread.record(&next, &[]);
    let anchor = thread.state.rewind_files_start(&quiet).unwrap().clone();
    assert_eq!(anchor.run_id, quiet);
    assert!(anchor.files.is_empty());
    let effects = with_files(&mut thread, &quiet, &anchor.id);
    assert!(matches!(effects[0], EffectIntent::RevertFiles { .. }));
}

#[test]
fn undo_brings_the_chat_back_when_every_restored_file_was_edited_since() {
    use meridian_core::revert::{KeptFile, KeptReason};
    for (reason, shown_after) in [
        (KeptReason::ChangedSince, vec![1, 2, 3]),
        (KeptReason::HistoryChanged, vec![1]),
    ] {
        let (mut thread, runs) = three_turns();
        let turn = checkpoints(&thread)[1].clone();
        with_files(&mut thread, &runs[1], &turn);
        thread.settle(&turn, Thread::finished(&["2.txt", "3.txt"]));
        thread.undo_rewind();
        let nothing = RevertResult::Finished {
            files: vec![],
            kept: vec![KeptFile {
                path: "2.txt".into(),
                reason,
            }],
        };
        thread.settle(&turn, nothing);
        assert_eq!(shown(&thread.state), shown_after);
        assert_eq!(thread.revert_status(&turn), Some(RevertStatus::Reverted));
    }
}
