use super::{OrchestrationCommand, RunId, RunStatus, Thread, ThreadState, conversation};
use meridian_core::domain::Run;
use meridian_core::handoff::{Conversation, SessionCut, SessionFork};
use meridian_core::ids::CommandId;

fn request(state: &ThreadState, run: &RunId) -> Conversation {
    conversation(state, run, "agent", "/work", &Default::default())
}

fn retained() -> Thread {
    let mut thread = Thread::new();
    let kept = thread.send();
    thread.start(&kept);
    let mut cmd = thread.bind_command(&kept);
    if let OrchestrationCommand::ProviderSessionBound { session, .. } = &mut cmd {
        session.turn_id = Some("kept".into());
    }
    thread.apply(cmd);
    thread.steer(&kept);
    thread.finish(&kept, &["first"]);
    thread
}

fn turn_in(thread: &mut Thread, session_id: &str, before: Option<&str>) -> RunId {
    let run = thread.send();
    thread.start(&run);
    let mut command = thread.bind_command(&run);
    if let OrchestrationCommand::ProviderSessionBound { session, .. } = &mut command {
        session.session_id = session_id.into();
        session.before = before.map(Into::into);
    }
    thread.apply(command);
    thread.finish(&run, &[]);
    run
}

fn forks_before(cursor: &str) -> Option<SessionFork> {
    Some(SessionFork {
        session_id: "session".into(),
        cut: SessionCut::Before(cursor.into()),
    })
}

#[test]
fn rewinding_forks_before_the_first_prompt_that_was_removed() {
    let mut thread = Thread::new();
    turn_in(&mut thread, "session", None);
    let gone = turn_in(&mut thread, "session", Some("before:gone"));
    turn_in(&mut thread, "session", Some("before:later"));
    thread.rewind(&gone);
    let next = thread.send();
    let mut state = thread.state;
    assert_eq!(request(&state, &next).fork, forks_before("before:gone"));
    for (provider, cwd) in [("other", "/work"), ("agent", "/elsewhere")] {
        let handoff = conversation(&state, &next, provider, cwd, &Default::default());
        assert_eq!(handoff.fork, None);
    }
    state.runs[0].status = RunStatus::Interrupted;
    assert_eq!(request(&state, &next).fork, forks_before("before:gone"));
}

#[test]
fn an_earlier_rewind_and_an_unsent_message_do_not_move_the_cut() {
    let mut thread = Thread::new();
    turn_in(&mut thread, "session", None);
    let retried = turn_in(&mut thread, "session", Some("before:retried"));
    thread.rewind(&retried);
    turn_in(&mut thread, "session", Some("before:kept"));
    let unsent = thread.send();
    thread.cancel(&unsent);
    turn_in(&mut thread, "session", Some("before:gone"));
    thread.rewind(&unsent);
    let next = thread.send();
    assert_eq!(
        request(&thread.state, &next).fork,
        forks_before("before:gone")
    );
}

#[test]
fn a_turn_the_session_never_held_stops_a_fork_before_the_removed_prompt() {
    for elsewhere in [None, Some("another")] {
        let mut thread = Thread::new();
        turn_in(&mut thread, "session", None);
        match elsewhere {
            Some(session_id) => turn_in(&mut thread, session_id, None),
            None => thread.turn(&[]),
        };
        let gone = turn_in(&mut thread, "session", Some("before:gone"));
        thread.rewind(&gone);
        let next = thread.send();
        assert_eq!(request(&thread.state, &next).fork, None);
    }
}

#[test]
fn an_empty_cursor_falls_back_to_the_last_completed_turn() {
    let mut thread = retained();
    let gone = turn_in(&mut thread, "session", Some(""));
    thread.rewind(&gone);
    let next = thread.send();
    let fork = request(&thread.state, &next).fork.unwrap();
    assert_eq!(fork.cut, SessionCut::Through("kept".into()));
}

#[test]
fn replay_forks_at_the_last_visible_agent_turn_and_preserves_the_file_warning() {
    let mut thread = retained();
    let gone = thread.send();
    assert_eq!(request(&thread.state, &gone).fork, None);
    thread.start(&gone);
    thread.finish(&gone, &["file"]);
    thread.rewind(&gone);
    let next = thread.send();
    let mut state = ThreadState::default();
    for event in &thread.events {
        state.apply(event);
    }
    let handoff = request(&state, &next);
    assert_eq!(handoff.session_id, None);
    assert_eq!(
        handoff.fork,
        Some(SessionFork {
            session_id: "session".into(),
            cut: SessionCut::Through("kept".into())
        })
    );
    assert!(handoff.catch_up.unwrap().contains("removed turns"));
    for (provider, cwd) in [("other", "/work"), ("agent", "/elsewhere")] {
        assert_eq!(
            conversation(&state, &next, provider, cwd, &Default::default()).fork,
            None
        );
    }
    state.runs[0].status = RunStatus::Interrupted;
    assert_eq!(request(&state, &next).fork, None);
    state.runs[0].status = RunStatus::Completed;
    state.runs[0]
        .metadata
        .insert(Run::INHERITED.into(), true.into());
    assert_eq!(request(&state, &next).fork, None);
}

#[test]
fn undo_and_legacy_or_incomplete_positions_do_not_authorize_a_native_fork() {
    let mut thread = retained();
    let gone = thread.turn(&["hidden"]);
    thread.rewind(&gone);
    thread.undo_rewind();
    let next = thread.send();
    assert_eq!(request(&thread.state, &next).fork, None);
    let mut thread = retained();
    let gone = thread.turn(&["hidden"]);
    thread.rewind(&gone);
    let next = thread.send();
    let state = &mut thread.state;
    for field in ["session_id", "turn_id", "run_id"] {
        let mut damaged = state.clone();
        damaged.runs[0]
            .metadata
            .get_mut("session_position")
            .unwrap()[field] = "".into();
        assert_eq!(request(&damaged, &next).fork, None);
    }
    state.runs[0].metadata.remove("session_position");
    assert_eq!(request(state, &next).fork, None);
    let mut thread = Thread::new();
    let first = thread.turn(&[]);
    thread.rewind(&first);
    let next = thread.send();
    assert_eq!(request(&thread.state, &next).fork, None);
}

#[test]
fn a_message_cancelled_before_it_was_sent_does_not_hide_the_position_to_fork_from() {
    let mut thread = retained();
    let unsent = thread.send();
    thread.apply(OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread.id.clone(),
        run_id: unsent.clone(),
    });
    let gone = thread.turn(&["hidden"]);
    thread.rewind(&gone);
    let next = thread.send();
    let fork = request(&thread.state, &next).fork.unwrap();
    assert_eq!(fork.cut, SessionCut::Through("kept".into()));
    let mut started = thread.state.clone();
    let run = started.runs.iter_mut().find(|run| run.id == unsent);
    run.unwrap().started_at = Some(thread.now);
    assert_eq!(request(&started, &next).fork, None);
}
