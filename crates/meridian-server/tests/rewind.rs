#![expect(clippy::disallowed_methods)]

#[path = "reverts/app.rs"]
mod app;
#[path = "rewind/cursors.rs"]
mod cursors;

use app::{App, git};
use chrono::Utc;
use futures_util::{SinkExt, StreamExt};
use meridian_core::domain::{RewindPhase, ThreadState};
use meridian_core::handoff::SessionCut;
use meridian_core::ids::{CommandId, RunId, ThreadId};
use meridian_core::orchestration::{ForkPoint, OrchestrationCommand, Orchestrator, RewindFiles};
use meridian_core::revert::{KeptReason, RevertStatus};
use meridian_server::transport::{ServerEnvelope, TransportConfig, serve};
use meridian_store::Store;
use serde_json::{Value, json};
use tokio::fs;
use tokio::time::{Duration, timeout};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

fn settled(state: &ThreadState) -> bool {
    state.runs.iter().all(|run| run.status.is_terminal())
        && state.checkpoints.len() == state.runs.len()
        && !state.is_rewinding()
}

fn still(state: &ThreadState) -> bool {
    !state.is_rewinding() && !state.is_reverting()
}

struct Threaded {
    app: App,
    thread: ThreadId,
    runs: Vec<RunId>,
}

async fn three_turns(isolated: bool) -> Threaded {
    let app = App::new().await;
    let thread = app.thread(isolated).await;
    for work in [
        json!({"a.txt": "first\n"}),
        json!({"a.txt": "second\n", "new.txt": "second\n"}),
        json!({"b.txt": "third\n"}),
    ] {
        app.turn(&thread, work).await;
    }
    let state = app.runtime.load_thread(thread.clone()).await.unwrap();
    let runs = state.runs.iter().map(|run| run.id.clone()).collect();
    Threaded { app, thread, runs }
}

impl Threaded {
    async fn state(&self) -> ThreadState {
        self.app
            .runtime
            .load_thread(self.thread.clone())
            .await
            .unwrap()
    }

    async fn found(&self, text: &str) -> Vec<ThreadId> {
        let found = self.app.runtime.search_messages(text, Some(20)).await;
        let found = found.unwrap();
        found.matches.into_iter().map(|hit| hit.thread_id).collect()
    }

    async fn with_files(&self, run: &RunId) -> RewindFiles {
        let state = self.state().await;
        let checkpoint = state.rewind_files_start(run).unwrap();
        let preview = self.app.preview(&self.thread, checkpoint).await;
        RewindFiles {
            checkpoint_id: checkpoint.id.clone(),
            plan: preview.plan,
        }
    }

    async fn rewind(&self, run: &RunId, files: Option<RewindFiles>) -> ThreadState {
        self.app
            .runtime
            .rewind_thread(self.thread.clone(), run.clone(), files)
            .await
            .unwrap();
        self.app.wait(&self.thread, still).await
    }

    async fn undo(&self) -> ThreadState {
        self.app
            .runtime
            .undo_rewind(
                self.thread.clone(),
                self.state().await.thread.unwrap().rewind.unwrap().id,
            )
            .await
            .unwrap();
        self.app.wait(&self.thread, still).await
    }

    async fn exists(&self, name: &str) -> bool {
        fs::try_exists(self.app.repo.join(name)).await.unwrap()
    }
}

#[tokio::test]
async fn a_rewound_turn_reaches_neither_the_agent_nor_search_until_it_is_undone() {
    let threaded = three_turns(false).await;
    let second = r#"new.txt"#;
    assert_eq!(
        threaded.found(second).await,
        std::slice::from_ref(&threaded.thread)
    );
    let state = threaded.rewind(&threaded.runs[1], None).await;
    assert_eq!(state.runs.len(), 1);
    assert_eq!(state.rewound.runs.len(), 2);
    assert_eq!(threaded.found(second).await, []);
    assert_eq!(threaded.app.read("b.txt").await, "third\n", "files stay");

    timeout(
        Duration::from_secs(60),
        threaded.app.agent.on_close.notified(),
    )
    .await
    .expect("first rewind did not close the session");
    let state = threaded.undo().await;
    assert_eq!(state.runs.len(), 3);
    assert!(state.rewound.is_empty());
    assert_eq!(
        threaded.found(second).await,
        std::slice::from_ref(&threaded.thread)
    );
    let before = threaded.app.agent.closed.lock().unwrap().len();
    threaded.rewind(&threaded.runs[1], None).await;
    threaded
        .app
        .turn(&threaded.thread, json!({"d.txt": "fourth\n"}))
        .await;
    let told = threaded.app.agent.told.lock().unwrap().last().cloned();
    let told = told.unwrap().unwrap();
    assert!(told.contains("first"), "{told}");
    assert!(
        !told.contains("second") && !told.contains("third"),
        "{told}"
    );
    let resumed = threaded.app.agent.resumed.lock().unwrap().last().cloned();
    assert_eq!(resumed.unwrap(), None, "a fresh session, not the old one");
    let forks = threaded.app.agent.forks.lock().unwrap().clone();
    let fork = forks.last().unwrap().as_ref().unwrap();
    assert_eq!(fork.session_id, "scripted-session");
    assert_eq!(fork.cut, SessionCut::Through(threaded.runs[0].to_string()));
    assert!(before >= 1, "the first session was closed");
    assert_eq!(threaded.app.agent.closed.lock().unwrap().len(), before + 1);
    let state = threaded.state().await;
    assert_eq!(state.thread.unwrap().rewind, None);
}

#[tokio::test]
async fn files_and_conversation_go_back_together_and_come_back_together() {
    let threaded = three_turns(false).await;
    let files = threaded.with_files(&threaded.runs[1]).await;
    let state = threaded.rewind(&threaded.runs[1], Some(files)).await;
    assert_eq!(state.runs.len(), 1);
    assert_eq!(threaded.app.read("a.txt").await, "first\n");
    assert_eq!(threaded.app.read("b.txt").await, "one\n");
    assert!(!threaded.exists("new.txt").await);

    let state = threaded.undo().await;
    assert_eq!(state.runs.len(), 3);
    assert_eq!(threaded.app.read("a.txt").await, "second\n");
    assert_eq!(threaded.app.read("b.txt").await, "third\n");
    assert_eq!(threaded.app.read("new.txt").await, "second\n");
    assert!(threaded.exists("new.txt").await);
}

#[tokio::test]
async fn a_worktree_thread_rewinds_only_its_worktree() {
    let threaded = three_turns(true).await;
    let state = threaded.state().await;
    let folder = state.thread.unwrap().worktree_path.unwrap();
    let folder = std::path::PathBuf::from(folder);
    let files = threaded.with_files(&threaded.runs[0]).await;
    threaded.rewind(&threaded.runs[0], Some(files)).await;
    assert_eq!(
        fs::read_to_string(folder.join("a.txt")).await.unwrap(),
        "one\n"
    );
    assert!(!fs::try_exists(folder.join("new.txt")).await.unwrap());
    assert_eq!(
        git(&threaded.app.repo, &["status", "--porcelain"]).await,
        ""
    );
}

#[tokio::test]
async fn a_rewind_whose_files_cannot_go_back_leaves_the_conversation() {
    let threaded = three_turns(false).await;
    let files = threaded.with_files(&threaded.runs[1]).await;
    fs::write(threaded.app.repo.join("a.txt"), "typed just now\n")
        .await
        .unwrap();
    let state = threaded.rewind(&threaded.runs[1], Some(files)).await;
    assert_eq!(state.runs.len(), 3);
    assert_eq!(state.thread.as_ref().unwrap().rewind, None);
    let checkpoint = &state.checkpoints[1];
    assert_eq!(
        checkpoint.revert.as_ref().unwrap().status,
        RevertStatus::Failed
    );
    assert_eq!(threaded.app.read("a.txt").await, "typed just now\n");
}

#[tokio::test]
async fn a_branch_change_stops_an_undo_and_the_conversation_stays_rewound() {
    let threaded = three_turns(false).await;
    git(&threaded.app.repo, &["branch", "old"]).await;
    git(&threaded.app.repo, &["commit", "-qam", "kept"]).await;
    let files = threaded.with_files(&threaded.runs[2]).await;
    threaded.rewind(&threaded.runs[2], Some(files)).await;
    git(&threaded.app.repo, &["stash", "push", "-qu"]).await;
    git(&threaded.app.repo, &["switch", "-q", "old"]).await;
    let state = threaded.undo().await;
    assert_eq!(state.runs.len(), 2, "still rewound");
    let rewind = state.thread.as_ref().unwrap().rewind.as_ref().unwrap();
    assert_eq!(rewind.phase, RewindPhase::Rewound);
    let reverted = state.rewound.checkpoints[0].revert.as_ref().unwrap();
    assert_eq!(reverted.status, RevertStatus::Reverted);
    assert!(
        reverted
            .kept
            .iter()
            .any(|file| file.reason == KeptReason::HistoryChanged),
        "{reverted:?}"
    );
}

#[tokio::test]
async fn reverting_an_earlier_turn_also_takes_back_what_hidden_turns_changed() {
    let threaded = three_turns(false).await;
    threaded.rewind(&threaded.runs[1], None).await;
    let state = threaded.state().await;
    let reverted = threaded
        .app
        .revert(&threaded.thread, &state.checkpoints[0])
        .await;
    assert_eq!(
        reverted.revert.unwrap().files,
        ["a.txt", "b.txt", "new.txt"]
    );
    assert_eq!(
        git(&threaded.app.repo, &["status", "--porcelain"]).await,
        ""
    );
    threaded
        .app
        .undo(&threaded.thread, &state.checkpoints[0])
        .await;
    assert_eq!(threaded.app.read("a.txt").await, "second\n");
    assert_eq!(threaded.app.read("b.txt").await, "third\n");
}

#[tokio::test]
async fn a_copy_in_a_branch_is_found_once_its_original_is_hidden() {
    let threaded = three_turns(false).await;
    let fork = ThreadId::new();
    threaded
        .app
        .runtime
        .fork_thread(
            threaded.thread.clone(),
            fork.clone(),
            ForkPoint::After {
                run_id: threaded.runs[2].clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        threaded.found("third").await,
        std::slice::from_ref(&threaded.thread)
    );
    threaded.rewind(&threaded.runs[2], None).await;
    assert_eq!(threaded.found("third").await, [fork]);
}

async fn append(store: &Store, command: OrchestrationCommand) {
    let state = store
        .load_thread(command.thread_id().clone())
        .await
        .unwrap();
    let decision = Orchestrator::decide(&state, &command, Utc::now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}

#[tokio::test]
async fn a_rewind_cut_off_by_quitting_finishes_on_the_next_launch_and_survives_another() {
    let threaded = three_turns(false).await;
    let files = threaded.with_files(&threaded.runs[1]).await;
    let Threaded { app, thread, runs } = threaded;
    let command = OrchestrationCommand::ThreadRewind {
        command_id: CommandId::new(),
        thread_id: thread.clone(),
        run_id: runs[1].clone(),
        files: Some(files),
    };
    let app = app
        .restart(true, async |store| append(store, command).await)
        .await;
    let state = app.wait(&thread, still).await;
    assert_eq!(state.runs.len(), 1);
    assert_eq!(app.read("a.txt").await, "first\n");

    let app = app.restart(true, async |_| {}).await;
    let threaded = Threaded { app, thread, runs };
    let state = threaded.state().await;
    assert_eq!((state.runs.len(), state.rewound.runs.len()), (1, 2));
    let state = threaded.undo().await;
    assert_eq!(state.runs.len(), 3);
    assert_eq!(threaded.app.read("a.txt").await, "second\n");
}

#[tokio::test]
async fn a_removed_queued_message_does_not_stall_the_rewound_thread() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    app.send(&thread, json!({"a.txt": "two\n", "wait": true}))
        .await;
    app.agent.working.notified().await;
    app.send(&thread, json!({"b.txt": "queued\n"})).await;
    let state = app.runtime.load_thread(thread.clone()).await.unwrap();
    let (first, queued) = (state.runs[0].id.clone(), state.runs[1].id.clone());
    app.runtime
        .cancel_queued_run(thread.clone(), queued)
        .await
        .unwrap();
    let mut events = app.runtime.subscribe_events();
    app.agent.release.notify_one();
    timeout(Duration::from_secs(60), async {
        loop {
            let state = app.runtime.load_thread(thread.clone()).await.unwrap();
            if state.runs[0].status.is_terminal() {
                break;
            }
            events.recv().await.unwrap();
        }
    })
    .await
    .unwrap();
    app.runtime
        .rewind_thread(thread.clone(), first, None)
        .await
        .unwrap();
    app.send(&thread, json!({"c.txt": "after\n"})).await;
    let state = app
        .wait(&thread, |state| {
            settled(state) && state.runs.len() == 1 && state.checkpoints.len() == 1
        })
        .await;
    assert_eq!(state.checkpoints[0].files[0].path, "c.txt");
}

#[tokio::test]
async fn clients_rewind_and_undo_over_the_websocket() {
    let threaded = three_turns(false).await;
    let config = TransportConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        auth_token: Some("test-token".into()),
    };
    let server = serve(threaded.app.runtime.clone(), config).await.unwrap();
    let mut request = format!("ws://{}/ws", server.local_addr())
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("authorization", "Bearer test-token".parse().unwrap());
    let (mut socket, _) = tokio_tungstenite::connect_async(request).await.unwrap();
    let mut call = async |method: &str, params: Value| -> Value {
        let request = json!({"id": method, "method": method, "params": params});
        let request = Message::Text(request.to_string().into());
        socket.send(request).await.unwrap();
        timeout(Duration::from_secs(60), async {
            loop {
                let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
                    continue;
                };
                if let ServerEnvelope::Response { id, result, error } =
                    serde_json::from_str(&text).unwrap()
                    && id == method
                {
                    assert!(error.is_none(), "{method}: {:?}", error.map(|e| e.message));
                    return result.unwrap_or_default();
                }
            }
        })
        .await
        .expect("no answer")
    };
    let whole = json!({"thread_id": threaded.thread});
    let rewind = json!({"thread_id": threaded.thread, "run_id": threaded.runs[1]});
    call("thread.rewind", rewind).await;
    let state: ThreadState =
        serde_json::from_value(call("thread.get", whole.clone()).await).unwrap();
    assert_eq!((state.runs.len(), state.rewound.runs.len()), (1, 2));
    let rewind_id = state.thread.unwrap().rewind.unwrap().id;
    call(
        "thread.undo-rewind",
        json!({"thread_id":threaded.thread,"rewind_id":rewind_id}),
    )
    .await;
    let state: ThreadState = serde_json::from_value(call("thread.get", whole).await).unwrap();
    assert_eq!(state.runs.len(), 3);
}

#[tokio::test]
async fn duplicate_rewind_after_restart_and_stale_undo_cannot_move_a_newer_rewind() {
    let threaded = three_turns(false).await;
    let Threaded { app, thread, runs } = threaded;
    let old = CommandId::new();
    let command = OrchestrationCommand::ThreadRewind {
        command_id: old.clone(),
        thread_id: thread.clone(),
        run_id: runs[2].clone(),
        files: None,
    };
    let accepted = app.runtime.submit(command.clone()).await.unwrap();
    assert!(!accepted.duplicate);
    let app = app.restart(true, async |_| {}).await;
    let threaded = Threaded { app, thread, runs };
    let newer = threaded.rewind(&threaded.runs[1], None).await;
    let runtime = &threaded.app.runtime;
    let duplicate = runtime.submit(command).await.unwrap();
    assert!(duplicate.duplicate);
    assert_eq!(duplicate.first_sequence, accepted.first_sequence);
    assert_eq!(duplicate.last_sequence, accepted.last_sequence);
    assert!(
        runtime
            .undo_rewind(threaded.thread.clone(), old)
            .await
            .is_err()
    );
    let hidden = &newer.rewound.checkpoints[0].id;
    assert!(
        runtime
            .preview_revert(threaded.thread.clone(), hidden.clone())
            .await
            .is_err()
    );
    assert!(
        runtime
            .revert_files(threaded.thread.clone(), hidden.clone(), "old".into())
            .await
            .is_err()
    );
    assert!(
        runtime
            .undo_revert(threaded.thread.clone(), hidden.clone())
            .await
            .is_err()
    );
    assert_eq!(threaded.state().await, newer);
    assert_eq!(threaded.undo().await.runs.len(), 2);
    assert_eq!(threaded.app.read("b.txt").await, "third\n");
}

#[tokio::test]
async fn after_restart_the_first_replacement_uses_only_the_last_visible_position() {
    let threaded = three_turns(false).await;
    threaded.rewind(&threaded.runs[2], None).await;
    let Threaded { app, thread, runs } = threaded;
    let app = app.restart(true, async |_| {}).await;
    app.turn(&thread, json!({"after.txt":"after"})).await;
    app.turn(&thread, json!({"more.txt":"more"})).await;
    let forks = app.agent.forks.lock().unwrap();
    let [None, None, None, Some(position), None] = forks.as_slice() else {
        panic!("unexpected positions {forks:?}")
    };
    assert_eq!(position.cut, SessionCut::Through(runs[1].to_string()));
    assert_eq!(position.session_id, "scripted-session");
    let resumed = app.agent.resumed.lock().unwrap();
    assert_eq!(resumed[3], None);
    assert_eq!(resumed[4].as_deref(), Some("scripted-session"));
}
