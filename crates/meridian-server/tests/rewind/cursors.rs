use super::{App, Threaded};
use meridian_core::handoff::{SessionCut, SessionFork};
use serde_json::json;
use std::sync::atomic::Ordering;

#[tokio::test]
async fn an_agent_with_cursors_forks_before_the_removed_message() {
    let app = App::new().await;
    app.agent.cursors.store(true, Ordering::SeqCst);
    let thread = app.thread(false).await;
    for text in ["first\n", "second\n"] {
        app.turn(&thread, json!({"a.txt": text})).await;
    }
    let state = app.runtime.load_thread(thread.clone()).await.unwrap();
    let runs = state.runs.iter().map(|run| run.id.clone()).collect();
    let threaded = Threaded { app, thread, runs };
    let removed = &threaded.runs[1];
    threaded.rewind(removed, None).await;
    let next = json!({"c.txt": "third\n"});
    threaded.app.turn(&threaded.thread, next).await;
    let forks = threaded.app.agent.forks.lock().unwrap().clone();
    let expected = SessionFork {
        session_id: "scripted-session".into(),
        cut: SessionCut::Before(format!("before:{removed}")),
    };
    assert_eq!(forks.last(), Some(&Some(expected)));
}
