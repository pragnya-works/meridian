use super::{Thread, finished};
use meridian_core::domain::CheckpointStatus;
use meridian_core::ids::{CheckpointId, CommandId};
use meridian_core::orchestration::OrchestrationCommand;

fn change(thread: &mut Thread, files: &[&str]) -> CheckpointId {
    let id = thread.checkpointed(files);
    let turn = thread.state.checkpoints.last_mut().unwrap();
    turn.parent_commit_id = Some(format!("before-{}", turn.ordinal));
    turn.commit_id = Some(format!("after-{}", turn.ordinal));
    id
}

fn rewind(thread: &mut Thread, turn: usize) {
    let run_id = thread.state.runs[turn].id.clone();
    thread.apply(OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        run_id,
        files: None,
    });
}

#[test]
fn a_thread_keeps_its_last_change_and_the_turns_after_it() {
    let mut thread = Thread::new();
    assert!(thread.state.kept_snapshots().is_empty());
    change(&mut thread, &["a.txt"]);
    change(&mut thread, &["a.txt"]);
    change(&mut thread, &[]);
    assert_eq!(thread.state.kept_snapshots(), ["before-2", "before-3"]);
}

#[test]
fn a_failed_turn_is_not_the_last_change_but_is_kept_after_it() {
    let mut thread = Thread::new();
    change(&mut thread, &["a.txt"]);
    change(&mut thread, &["a.txt"]);
    thread.state.checkpoints[1].status = CheckpointStatus::Failed;
    assert_eq!(thread.state.kept_snapshots(), ["before-1", "before-2"]);
}

#[test]
fn taking_the_last_change_back_keeps_the_one_before_it_and_the_revert() {
    let mut thread = Thread::new();
    change(&mut thread, &["a.txt"]);
    let second = change(&mut thread, &["a.txt"]);
    thread.revert(&second, &["a.txt"]);
    assert_eq!(
        thread.state.kept_snapshots(),
        ["before-1", "before-2", "found"]
    );
}

#[test]
fn an_undone_revert_makes_its_turn_the_last_change_again() {
    let mut thread = Thread::new();
    change(&mut thread, &["a.txt"]);
    let second = change(&mut thread, &["a.txt"]);
    thread.revert(&second, &["a.txt"]);
    thread.apply(thread.undo(&second));
    thread.apply(thread.settled(&second, finished(&["a.txt"])));
    assert_eq!(thread.state.kept_snapshots(), ["before-2", "found"]);
}

#[test]
fn a_thread_with_every_change_taken_back_keeps_from_the_latest_revert() {
    let mut thread = Thread::new();
    let first = change(&mut thread, &["a.txt"]);
    let second = change(&mut thread, &["a.txt"]);
    thread.revert(&second, &["a.txt"]);
    thread.revert(&first, &["a.txt"]);
    assert_eq!(
        thread.state.kept_snapshots(),
        ["before-1", "found", "before-2", "found"]
    );
}

#[test]
fn a_change_made_after_a_revert_forgets_it() {
    let mut thread = Thread::new();
    let first = change(&mut thread, &["a.txt"]);
    thread.revert(&first, &["a.txt"]);
    change(&mut thread, &["a.txt"]);
    assert_eq!(thread.state.kept_snapshots(), ["before-2"]);
}

#[test]
fn a_rewound_turn_is_the_last_change_only_when_no_shown_turn_changed_anything() {
    let mut thread = Thread::new();
    change(&mut thread, &["a.txt"]);
    change(&mut thread, &["a.txt"]);
    rewind(&mut thread, 1);
    assert_eq!(thread.state.kept_snapshots(), ["before-1", "before-2"]);
    rewind(&mut thread, 0);
    assert_eq!(thread.state.kept_snapshots(), ["before-2"]);
}
