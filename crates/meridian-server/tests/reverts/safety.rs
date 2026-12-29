use super::app::App;
use super::{append, settled};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::OrchestrationCommand;
use meridian_core::revert::RevertWarning;
use meridian_server::UpdateThreadInput;
use meridian_server::checkpoint::evidence::Evidence;
use meridian_server::checkpoint::{CheckpointStore, Turn};
use serde_json::json;
use tokio::fs;

fn changed(state: &ThreadState) -> Vec<Vec<&str>> {
    state
        .checkpoints
        .iter()
        .map(|turn| turn.files.iter().map(|file| file.path.as_str()).collect())
        .collect()
}

async fn isolate(app: &App, thread: &ThreadId, isolation: bool) {
    app.runtime
        .update_thread(UpdateThreadInput {
            thread_id: thread.clone(),
            title: None,
            model_selection: None,
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: Some(isolation),
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_turn_that_never_reached_its_agent_is_not_given_the_users_changes() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    app.turn(&thread, json!({"a.txt": "two\n"})).await;
    fs::write(app.repo.join("b.txt"), "typed between turns\n")
        .await
        .unwrap();
    isolate(&app, &thread, true).await;
    fs::write(app.temp.path().join("data/worktrees"), "in the way")
        .await
        .unwrap();
    app.send(&thread, json!({"a.txt": "never\n"})).await;
    app.wait(&thread, |state| {
        state.runs.len() == 2 && state.runs[1].status == RunStatus::Failed
    })
    .await;
    isolate(&app, &thread, false).await;
    app.send(&thread, json!({"c.txt": "three\n"})).await;
    let state = app
        .wait(&thread, |state| {
            state.runs.len() == 3
                && state.runs[2].status == RunStatus::Completed
                && state
                    .checkpoints
                    .iter()
                    .any(|turn| turn.run_id == state.runs[2].id)
        })
        .await;
    assert_eq!(changed(&state), [vec!["a.txt"], vec!["c.txt"]]);
}

#[tokio::test]
async fn a_turn_cut_off_by_quitting_says_what_it_may_include() {
    let app = App::new().await;
    let thread = app.thread(false).await;
    app.turn(&thread, json!({"a.txt": "two\n"})).await;
    let project = app.runtime.load_thread(thread.clone()).await.unwrap();
    let project = project.thread.unwrap().project_id;
    let (repo, data) = (app.repo.clone(), app.temp.path().join("data"));
    let app = app
        .restart(true, async |store| {
            let message_id = MessageId::new();
            append(
                store,
                OrchestrationCommand::MessageDispatch {
                    command_id: CommandId::new(),
                    thread_id: thread.clone(),
                    message_id,
                    text: "{}".into(),
                    attachments: vec![],
                    output_schema: None,
                },
            )
            .await;
            let state = store.load_thread(thread.clone()).await.unwrap();
            let run_id = state.runs.last().unwrap().id.clone();
            append(
                store,
                OrchestrationCommand::ProviderTurnPreparing {
                    command_id: CommandId::new(),
                    thread_id: thread.clone(),
                    run_id: run_id.clone(),
                },
            )
            .await;
            let evidence = Evidence::default();
            let turn = Turn {
                project_id: &project,
                workspace_root: repo.to_str().unwrap(),
                thread_id: &thread,
                run_id: &run_id,
                evidence: &evidence,
                managed_worktrees: None,
            };
            CheckpointStore::new(data.join("checkpoints")).capture_baseline(&turn);
            append(
                store,
                OrchestrationCommand::ProviderTurnStarted {
                    command_id: CommandId::new(),
                    thread_id: thread.clone(),
                    run_id,
                },
            )
            .await;
            fs::write(repo.join("b.txt"), "typed while closed\n")
                .await
                .unwrap();
        })
        .await;
    let state = app.wait(&thread, settled).await;
    assert_eq!(state.runs[1].status, RunStatus::Interrupted);
    let preview = app.preview(&thread, &state.checkpoints[1]).await;
    assert_eq!(preview.warnings, [RevertWarning::Interrupted]);
    assert_eq!(preview.files.len(), 1);
    assert_eq!(preview.files[0].path, "b.txt");
}
