use super::*;

#[test]
fn a_fork_holds_everything_up_to_the_turn_and_nothing_after_it() {
    let mut chat = Chat::new();
    chat.turn("one");
    let second = chat.turn("two");
    chat.turn("three");
    let before = chat.state.clone();
    let fork = chat.after(&second);
    assert_eq!(
        texts(&fork),
        ["one", "answer to one", "two", "answer to two"]
    );
    assert_eq!(fork.messages.len(), 4);
    assert_eq!(chat.state, before);

    let origin = thread(&fork).forked_from.clone().unwrap();
    assert_eq!(origin.thread_id, chat.id);
    assert_eq!(origin.title, "Fix the parser");
    assert_eq!(origin.run_id.as_ref(), Some(&second));
    assert!(origin.own_worktree);
    assert!(fork.runs.iter().all(Run::is_inherited));
    for (copied, original) in fork.turn_items.iter().zip(&chat.state.turn_items) {
        assert_eq!(copied.created_at, original.created_at);
    }
}

#[test]
fn a_fork_keeps_the_settings_but_not_what_belongs_to_the_original() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    let state = chat.state.thread.as_mut().unwrap();
    state.agent_session = Some(AgentSession {
        turn_id: None,
        before: None,
        provider_instance_id: "codex".into(),
        session_id: "session".into(),
        cwd: "/worktrees/original".into(),
        run_id: run.clone(),
    });
    state.context_usage = Some(ContextUsage::new(10, Some(100)));
    state.queue_paused = true;
    state.archived_at = Some(at(9));
    state.runtime_mode = RuntimeMode::FullAccess;
    state.interaction_mode = InteractionMode::Default;
    let fork = chat.after(&run);
    let (fork, source) = (thread(&fork), thread(&chat.state));
    assert_eq!(fork.project_id, source.project_id);
    assert_eq!(fork.model_selection, source.model_selection);
    assert_eq!(fork.runtime_mode, RuntimeMode::FullAccess);
    assert_eq!(fork.interaction_mode, InteractionMode::Default);
    assert!(
        fork.worktree_isolation,
        "the fork gets a worktree of its own"
    );
    assert_eq!((&fork.branch, &fork.worktree_path), (&None, &None));
    assert_eq!((&fork.agent_session, &fork.context_usage), (&None, &None));
    assert!(!fork.queue_paused && fork.archived_at.is_none());
    assert!(fork.created_at > source.created_at);
}

#[test]
fn a_fork_before_a_message_leaves_the_message_out() {
    let mut chat = Chat::new();
    let first = chat.turn("one");
    let second = chat.queue("two", vec![]);
    chat.start(&second);
    let before = |run_id: &RunId| {
        let run_id = run_id.clone();
        chat.try_fork(ForkPoint::Before { run_id })
    };
    let (fork, _) = before(&second).unwrap();
    assert_eq!(texts(&fork), ["one", "answer to one"]);
    assert_eq!(chat.state.last_finished_turn().unwrap().id, first);
    let (empty, _) = before(&first).unwrap();
    assert!(empty.runs.is_empty() && empty.turn_items.is_empty());
    assert!(thread(&empty).forked_from.is_some());
    assert_eq!(thread(&empty).forked_from.as_ref().unwrap().run_id, None);
    assert!(empty.last_finished_turn().is_none());
}

#[test]
fn an_unfinished_or_unknown_turn_cannot_be_forked() {
    let mut chat = Chat::new();
    let first = chat.queue("one", vec![]);
    let second = chat.queue("two", vec![]);
    let refusal = |chat: &Chat, point| chat.try_fork(point).unwrap_err();
    let after = |run: &RunId| ForkPoint::After {
        run_id: run.clone(),
    };
    assert_eq!(
        refusal(&chat, after(&first)),
        CommandRejection::TurnUnfinished
    );
    chat.start(&first);
    assert_eq!(
        refusal(&chat, after(&first)),
        CommandRejection::TurnUnfinished
    );
    let behind = ForkPoint::Before {
        run_id: second.clone(),
    };
    assert_eq!(refusal(&chat, behind), CommandRejection::TurnUnfinished);
    assert_eq!(
        refusal(&chat, after(&RunId::new())),
        CommandRejection::RunMissing
    );
    chat.finish(&first, TerminalRunStatus::Completed);
    chat.after(&first);

    let onto_itself = Command::ThreadFork {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
        fork_id: chat.id.clone(),
        point: after(&first),
    };
    assert_eq!(
        chat.decide(&onto_itself).unwrap_err(),
        CommandRejection::ThreadAlreadyExists
    );
    let missing = Orchestrator::decide(&ThreadState::default(), &onto_itself, at(0));
    assert_eq!(missing.unwrap_err(), CommandRejection::ThreadMissing);
}

#[test]
fn a_fork_goes_on_by_itself_and_can_be_forked_again() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    let fork = chat.after(&run);
    let mut branch = Chat {
        id: thread(&fork).id.clone(),
        state: fork,
        minute: chat.minute,
    };
    let own = branch.turn("two");
    assert!(!branch.state.is_inherited(&own));
    assert_eq!(texts(&chat.state), ["one", "answer to one"]);
    let again = branch.after(&own);
    let origin = thread(&again).forked_from.as_ref().unwrap();
    assert_eq!(origin.thread_id, branch.id);
    assert!(again.runs.iter().all(Run::is_inherited));
}

#[test]
fn a_fork_names_itself_only_if_the_original_did() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    assert_eq!(
        thread(&chat.after(&run)).title_state.origin,
        ThreadTitleOrigin::Manual
    );
    for origin in [ThreadTitleOrigin::Automatic, ThreadTitleOrigin::Legacy] {
        let state = chat.state.thread.as_mut().unwrap();
        state.title_state.origin = origin;
        state.title = "one".into();
        let fork = chat.after(&run);
        let title = &thread(&fork).title_state;
        assert_eq!(title.origin, ThreadTitleOrigin::Automatic);
        assert_eq!((title.scheduled_revision, title.generated_revision), (1, 1));
    }
}

#[test]
fn a_thread_saved_before_forks_existed_still_loads() {
    let chat = Chat::new();
    let json = serde_json::to_value(thread(&chat.state)).unwrap();
    assert!(json.get("forked_from").is_none());
    assert_eq!(
        serde_json::from_value::<Thread>(json).unwrap(),
        *thread(&chat.state)
    );
}

#[test]
fn a_fork_is_named_again_after_its_first_own_turn_and_then_as_usual() {
    let mut chat = Chat::new();
    chat.state.thread.as_mut().unwrap().title_state.origin = ThreadTitleOrigin::Automatic;
    for text in ["one", "two", "three", "four"] {
        chat.turn(text);
    }
    let last = chat.state.runs[3].id.clone();
    let fork = chat.after(&last);
    let mut branch = Chat {
        id: thread(&fork).id.clone(),
        state: fork,
        minute: chat.minute,
    };
    let scheduled = |chat: &Chat| thread(&chat.state).title_state.scheduled_revision;
    assert_eq!(scheduled(&branch), 4);
    let failed = branch.queue("breaks", vec![]);
    branch.start(&failed);
    branch.finish(&failed, TerminalRunStatus::Failed);
    assert_eq!(scheduled(&branch), 4);
    branch.turn("five");
    assert_eq!(scheduled(&branch), 5);
    branch.turn("six");
    assert_eq!(
        scheduled(&branch),
        6,
        "the sixth turn is a checkpoint anyway"
    );
    branch.turn("seven");
    assert_eq!(scheduled(&branch), 6);
}

#[test]
fn a_turn_cancelled_at_work_is_history_and_one_cancelled_before_is_not() {
    let mut chat = Chat::new();
    let stopped = chat.queue("stopped midway", vec![]);
    chat.start(&stopped);
    chat.finish(&stopped, TerminalRunStatus::Cancelled);
    assert_eq!(chat.state.last_finished_turn().unwrap().id, stopped);
    let fork = chat.after(&stopped);
    assert_eq!(texts(&fork), ["stopped midway"]);
    assert_eq!(fork.runs[0].status, RunStatus::Cancelled);

    let dropped = chat.queue("never started", vec![]);
    chat.run(Command::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
        run_id: dropped,
    });
    assert_eq!(chat.state.last_finished_turn().unwrap().id, stopped);
}

#[test]
fn a_message_steered_into_a_turn_is_not_a_place_to_branch() {
    let mut chat = Chat::new();
    let first = chat.turn("one");
    let turn = chat.queue("start", vec![]);
    chat.start(&turn);
    let steered = chat.queue("also this", vec![]);
    chat.run(Command::ProviderSteerStarted {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
        run_id: steered.clone(),
        target_run_id: turn.clone(),
    });
    chat.run(Command::ProviderSteerSettled {
        command_id: CommandId::new(),
        thread_id: chat.id.clone(),
        run_id: steered.clone(),
        target_run_id: turn.clone(),
        outcome: SteerOutcome::Delivered,
    });
    chat.finish(&turn, TerminalRunStatus::Completed);
    for point in [
        ForkPoint::Before {
            run_id: steered.clone(),
        },
        ForkPoint::After { run_id: steered },
    ] {
        let refused = chat.try_fork(point).unwrap_err();
        assert_eq!(refused, CommandRejection::MessageSteered);
    }
    assert_eq!(texts(&chat.after(&first)), ["one", "answer to one"]);
    let (before, _) = chat.try_fork(ForkPoint::Before { run_id: turn }).unwrap();
    assert_eq!(texts(&before), ["one", "answer to one"]);
}

#[test]
fn a_fork_is_new_and_settled_whatever_state_the_original_is_in() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    let source = chat.state.thread.as_mut().unwrap();
    source.settled_at = Some(at(9));
    chat.state.runs[0].root_node_id = Some(Default::default());
    chat.state.messages[1].status = MessageStatus::Streaming;
    chat.state.turn_items[1].status = TurnItemStatus::Streaming;
    let fork = chat.after(&run);
    assert_eq!(thread(&fork).updated_at, at(chat.minute));
    assert_eq!(thread(&fork).settled_at, None);
    assert_eq!(fork.runs[0].root_node_id, None);
    assert_eq!(fork.messages[1].status, MessageStatus::Cancelled);
    assert_eq!(fork.turn_items[1].status, TurnItemStatus::Cancelled);
}

#[test]
fn a_fork_numbers_its_checkpoints_from_one_and_keeps_no_snapshot() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    chat.checkpoint(&run);
    chat.state.checkpoints[0].ordinal = 7;
    let fork = chat.after(&run);
    let [checkpoint] = &fork.checkpoints[..] else {
        panic!("one checkpoint: {:?}", fork.checkpoints);
    };
    assert_eq!(checkpoint.ordinal, 1);
    assert_eq!(checkpoint.commit_id, None);
    assert_eq!(checkpoint.parent_commit_id, None);
    assert_eq!(checkpoint.repositories, []);
}

#[test]
fn a_fork_of_a_thread_in_the_project_folder_works_there_too() {
    let mut chat = Chat::new();
    let run = chat.turn("one");
    let source = chat.state.thread.as_mut().unwrap();
    source.worktree_isolation = false;
    (source.branch, source.worktree_path) = (None, None);
    let fork = chat.after(&run);
    let fork = thread(&fork);
    assert!(!fork.worktree_isolation);
    assert!(!fork.forked_from.as_ref().unwrap().own_worktree);
}
