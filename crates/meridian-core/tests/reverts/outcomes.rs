use super::{Thread, finished};
use meridian_core::domain::{AgentSession, Checkpoint};
use meridian_core::handoff::conversation;
use meridian_core::ids::{CommandId, RunId};
use meridian_core::orchestration::{CommandRejection, OrchestrationCommand};
use meridian_core::revert::{KeptFile, KeptReason, RevertResult, RevertStatus};

#[test]
fn a_failed_revert_says_why_and_can_be_tried_again() {
    let mut thread = Thread::new();
    let turn = thread.checkpointed(&["a.txt"]);
    thread.apply(thread.request(&turn, "plan"));
    let failed = RevertResult::Failed {
        message: "review it again".into(),
    };
    thread.apply(thread.settled(&turn, failed.clone()));
    let revert = thread.revert_of(&turn);
    assert_eq!(revert.status, RevertStatus::Failed);
    assert_eq!(revert.error.as_deref(), Some("review it again"));
    assert!(!thread.state.is_reverting());
    assert_eq!(thread.state.reverted_by(thread.checkpoint(&turn)), None);
    let undo = thread.undo(&turn);
    assert_eq!(thread.decide(&undo), Err(CommandRejection::NothingToUndo));

    assert_eq!(thread.apply(thread.request(&turn, "plan")).effects.len(), 1);
    assert_eq!(thread.revert_of(&turn).error, None);
    thread.apply(thread.started(&turn));
    let kept = KeptFile {
        path: "a.txt".into(),
        reason: KeptReason::ChangedSince,
    };
    thread.apply(thread.settled(
        &turn,
        RevertResult::Finished {
            files: vec![],
            kept: vec![kept.clone()],
        },
    ));
    assert_eq!(thread.revert_of(&turn).status, RevertStatus::Failed);
    assert_eq!(thread.revert_of(&turn).kept, [kept]);

    thread.revert(&turn, &["a.txt"]);
    thread.apply(thread.undo(&turn));
    thread.apply(thread.settled(&turn, failed));
    assert_eq!(thread.revert_of(&turn).status, RevertStatus::Reverted);
    assert!(thread.revert_of(&turn).error.is_some());
    assert_eq!(thread.apply(thread.undo(&turn)).effects.len(), 1);
}

#[test]
fn the_agent_hears_once_what_was_taken_back_or_put_back() {
    let mut thread = Thread::new();
    let bind = |thread: &mut Thread, run_id: &RunId| {
        thread.apply(OrchestrationCommand::ProviderSessionBound {
            command_id: CommandId::new(),
            thread_id: thread.id.clone(),
            session: AgentSession {
                turn_id: None,
                before: None,
                provider_instance_id: "agent".into(),
                session_id: "session".into(),
                cwd: "/work".into(),
                run_id: run_id.clone(),
            },
        });
    };
    let told = |thread: &Thread, run_id: &RunId| {
        let told = conversation(&thread.state, run_id, "agent", "/work", &Default::default());
        (told.missed, told.history.unwrap_or_default())
    };
    let first = thread.send();
    thread.start(&first);
    bind(&mut thread, &first);
    let turn = thread.finish(&first, &["a.txt", "odd\n\"name\".txt"]);
    thread.revert(&turn, &["a.txt", "odd\n\"name\".txt"]);

    let second = thread.send();
    let (missed, history) = told(&thread, &second);
    let missed = missed.unwrap();
    assert!(missed.contains("took back your changes"), "{missed}");
    assert!(
        missed.contains(r#""a.txt", "odd\n\"name\".txt""#),
        "{missed}"
    );
    assert!(history.contains("took back your changes"));
    thread.start(&second);
    bind(&mut thread, &second);
    thread.finish(&second, &[]);

    let third = thread.send();
    let (missed, history) = told(&thread, &third);
    assert_eq!(missed, None, "a session that knows is not told again");
    assert!(
        history.contains("took back your changes"),
        "a new session still needs to know"
    );

    thread.apply(thread.undo(&turn));
    thread.apply(thread.settled(&turn, finished(&["a.txt"])));
    let (missed, history) = told(&thread, &third);
    let missed = missed.unwrap();
    assert!(missed.contains("put back your earlier changes"), "{missed}");
    assert!(!missed.contains("took back"));
    assert!(
        !history.contains("meridian-files"),
        "nothing is gone for it"
    );
}

#[test]
fn a_revert_undone_before_the_next_turn_is_not_mentioned() {
    let mut thread = Thread::new();
    let turn = thread.checkpointed(&["a.txt"]);
    thread.revert(&turn, &["a.txt"]);
    thread.apply(thread.undo(&turn));
    thread.apply(thread.settled(&turn, finished(&["a.txt"])));
    let next = thread.send();
    let told = conversation(&thread.state, &next, "agent", "/work", &Default::default());
    assert!(!told.history.unwrap_or_default().contains("meridian-files"));
}

#[test]
fn a_large_revert_is_summed_up() {
    let mut thread = Thread::new();
    let files = (0..45).map(|n| format!("f{n:02}.txt")).collect::<Vec<_>>();
    let files = files.iter().map(String::as_str).collect::<Vec<_>>();
    let turn = thread.checkpointed(&files);
    thread.revert(&turn, &files);
    let next = thread.send();
    let told = conversation(&thread.state, &next, "agent", "/work", &Default::default());
    let history = told.history.unwrap();
    assert!(history.contains("f39.txt\" and 5 more"), "{history}");
    assert!(!history.contains("\"f40.txt\""));
}

#[test]
fn a_snapshot_saved_before_reverts_existed_still_loads() {
    let mut thread = Thread::new();
    let turn = thread.checkpointed(&["a.txt"]);
    let mut saved = serde_json::to_value(thread.checkpoint(&turn)).unwrap();
    let fields = saved.as_object_mut().unwrap();
    for field in ["repositories", "workspace", "revert"] {
        fields.remove(field);
    }
    let loaded: Checkpoint = serde_json::from_value(saved).unwrap();
    assert!(loaded.can_revert());
    assert_eq!(loaded.snapshots().len(), 1);
    assert_eq!(loaded.revert, None);
}

#[test]
fn a_file_that_already_was_as_before_counts_as_taken_back() {
    let mut thread = Thread::new();
    let turn = thread.checkpointed(&["a.txt", "put-back-by-hand.txt"]);
    thread.revert(&turn, &["a.txt"]);
    let files = thread.state.files_taken_back(thread.checkpoint(&turn));
    assert_eq!(files.collect::<Vec<_>>(), ["a.txt", "put-back-by-hand.txt"]);
}

#[test]
fn a_file_counts_as_taken_back_unless_the_revert_left_it() {
    let mut thread = Thread::new();
    let turns = [
        thread.checkpointed(&["a.txt"]),
        thread.checkpointed(&["a.txt", "b.txt"]),
        thread.checkpointed(&["c.txt"]),
    ];
    let taken = |thread: &Thread| {
        turns.each_ref().map(|turn| {
            let files = thread.state.files_taken_back(thread.checkpoint(turn));
            files.map(str::to_owned).collect::<Vec<_>>()
        })
    };
    thread.apply(thread.request(&turns[1], "plan"));
    thread.apply(thread.started(&turns[1]));
    assert_eq!(taken(&thread), [vec![], vec![], vec![]] as [Vec<String>; 3]);

    let left = KeptFile {
        path: "b.txt".into(),
        reason: KeptReason::ChangedSince,
    };
    let result = RevertResult::Finished {
        files: vec!["a.txt".into(), "c.txt".into()],
        kept: vec![left],
    };
    thread.apply(thread.settled(&turns[1], result));
    let reverted = [vec![], vec!["a.txt".to_owned()], vec!["c.txt".to_owned()]];
    assert_eq!(taken(&thread), reverted);

    let later = thread.checkpointed(&["a.txt"]);
    let files = thread.state.files_taken_back(thread.checkpoint(&later));
    assert_eq!(files.count(), 0, "a turn after the revert stands");

    thread.apply(thread.undo(&turns[1]));
    assert_eq!(taken(&thread), reverted, "until the undo is done");
    thread.apply(thread.settled(&turns[1], finished(&["a.txt", "c.txt"])));
    assert_eq!(taken(&thread), [vec![], vec![], vec![]] as [Vec<String>; 3]);
}

#[derive(serde::Deserialize)]
struct OlderKeptFile {
    path: String,
    #[serde(flatten)]
    reason: OlderKeptReason,
}

#[derive(serde::Deserialize)]
#[serde(tag = "reason", rename_all = "kebab-case")]
enum OlderKeptReason {
    ContentNotRecorded,
    NotRecorded,
    ChangedSince,
    Failed { message: String },
}

#[test]
fn kept_files_round_trip_and_older_clients_get_a_readable_failure_reason() {
    for reason in [KeptReason::HistoryChanged, KeptReason::PresentBefore] {
        let file = KeptFile {
            path: "file".into(),
            reason,
        };
        let stored = serde_json::to_value(&file).unwrap();
        assert_eq!(
            serde_json::from_value::<KeptFile>(stored.clone()).unwrap(),
            file
        );
        let older = serde_json::from_value::<OlderKeptFile>(stored).unwrap();
        assert_eq!(older.path, "file");
        assert!(matches!(older.reason, OlderKeptReason::Failed { message } if !message.is_empty()));
    }
    let saved_before = serde_json::json!({"path": "file", "reason": "changed-since"});
    assert_eq!(
        serde_json::from_value::<KeptFile>(saved_before)
            .unwrap()
            .reason,
        KeptReason::ChangedSince
    );
}
