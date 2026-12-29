use super::{OrchestrationCommand, RunId, RunStatus, Thread, ThreadState, conversation};
use meridian_core::domain::Run;
use meridian_core::handoff::{Conversation, SessionFork};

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
            last_turn_id: "kept".into()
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
