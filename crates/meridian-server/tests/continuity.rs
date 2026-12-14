//! End to end: the conversation survives Meridian quitting, crashing mid-turn
//! and switching agents.
//!
//! Everything is real except the agent's script: the runtime, the database on
//! disk, the ACP provider and a child agent process. Each "launch" is its own
//! Tokio runtime that is shut down like the app's, which drops every task and
//! kills the agent. This binary is also the agent when started with
//! `MERIDIAN_ACP_MOCK_AGENT`, which is why it has no test harness: stdout
//! must carry only JSON-RPC.

#[path = "../../meridian-provider/src/bin/acp_mock_agent.rs"]
mod mock_agent;

use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::MessageInput;
use meridian_provider::ProviderRegistry;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_server::attachments::AttachmentUpload;
use meridian_server::{
    CreateProjectInput, CreateThreadInput, DispatchMessageInput, Runtime, UpdateThreadInput,
};
use meridian_store::Store;
use std::future::Future;
use std::path::Path;
use std::sync::Arc;
use tokio::time::{Duration, timeout};

fn main() {
    meridian_testkit::agent_or_test(
        "a_conversation_survives_restarts_crashes_and_agent_switches",
        "MERIDIAN_ACP_MOCK_AGENT",
        mock_agent::main,
        || {
            a_session_is_reloaded_after_quitting_and_after_a_crash();
            an_agent_without_session_loading_gets_the_record_back();
            switching_agents_carries_the_conversation();
            an_earlier_attachment_can_be_read_by_a_new_session();
        },
    );
}

/// An agent that keeps its session on disk when `sessions` is given.
fn agent(id: &str, sessions: Option<&Path>) -> Arc<AcpProvider> {
    let mut env = vec![("MERIDIAN_ACP_MOCK_AGENT".to_owned(), "1".to_owned())];
    if let Some(dir) = sessions {
        env.push(("MOCK_SESSION_STORE".to_owned(), dir.display().to_string()));
    }
    Arc::new(AcpProvider::new(AcpProviderConfig {
        instance_id: id.to_owned(),
        display_name: id.to_owned(),
        program: std::env::current_exe().unwrap().display().to_string(),
        args: vec![],
        env,
        mcp_servers: serde_json::json!([]),
    }))
}

/// Runs `work` against the database as one run of the app, then quits it.
fn launch<T, F: Future<Output = T>>(
    data: &Path,
    agents: Vec<Arc<AcpProvider>>,
    work: impl FnOnce(Runtime) -> F,
) -> T {
    let tokio = tokio::runtime::Runtime::new().unwrap();
    let result = tokio.block_on(async {
        let store = Store::open(data.join("state.sqlite")).await.unwrap();
        let mut providers = ProviderRegistry::default();
        for agent in agents {
            providers.register(agent);
        }
        let runtime = Runtime::new(store, providers).await.unwrap();
        timeout(Duration::from_secs(30), work(runtime))
            .await
            .expect("the scenario timed out")
    });
    tokio.shutdown_timeout(Duration::from_secs(5));
    result
}

/// Waits for the committed state to satisfy `done`.
async fn wait_for(
    runtime: &Runtime,
    thread_id: &ThreadId,
    done: impl Fn(&ThreadState) -> bool,
) -> ThreadState {
    let mut events = runtime.subscribe_events();
    loop {
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        if done(&state) {
            return state;
        }
        events.recv().await.unwrap();
    }
}

/// Sends `text` and returns the agent's reply once the turn completes.
async fn say(runtime: &Runtime, thread_id: &ThreadId, text: &str) -> String {
    send(runtime, thread_id, text, RunStatus::Completed).await
}

/// Sends `text`, waits for its turn to end as `status`, and returns the reply.
async fn send(runtime: &Runtime, thread_id: &ThreadId, text: &str, status: RunStatus) -> String {
    // A turn that failed leaves later messages queued until resumed.
    runtime.resume_queue(thread_id.clone()).await.unwrap();
    let message_id = MessageId::new();
    runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread_id.clone(),
            message_id: message_id.clone(),
            text: text.to_owned(),
        })
        .await
        .unwrap();
    let run_of = |state: &ThreadState| {
        state
            .runs
            .iter()
            .find(|run| run.trigger_message_id.as_ref() == Some(&message_id))
            .cloned()
    };
    let state = wait_for(runtime, thread_id, |state| {
        run_of(state).is_some_and(|run| run.status.is_terminal())
    })
    .await;
    let run = run_of(&state).unwrap();
    assert_eq!(run.status, status, "{:?}", run.error);
    state
        .messages
        .iter()
        .filter(|message| {
            message.run_id.as_ref() == Some(&run.id) && message.role == MessageRole::Assistant
        })
        .map(|message| message.text.as_str())
        .collect()
}

async fn create_thread(runtime: &Runtime, workspace: &Path, agent: &str, text: &str) -> ThreadId {
    let project_id = ProjectId::new();
    runtime
        .create_project(CreateProjectInput {
            project_id: project_id.clone(),
            title: "Continuity".to_owned(),
            workspace_root: workspace.display().to_string(),
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    runtime
        .create_thread(CreateThreadInput {
            thread_id: thread_id.clone(),
            project_id,
            title: "Continuity".to_owned(),
            model_selection: selection(agent),
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: text.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        })
        .await
        .unwrap();
    thread_id
}

fn selection(agent: &str) -> ModelSelection {
    ModelSelection {
        provider_instance_id: agent.to_owned(),
        model: None,
        options: Default::default(),
    }
}

fn first_turn_done(state: &ThreadState) -> bool {
    state
        .runs
        .first()
        .is_some_and(|run| run.status.is_terminal())
}

fn a_session_is_reloaded_after_quitting_and_after_a_crash() {
    let data = tempfile::tempdir().unwrap();
    let sessions = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let agents = || vec![agent("agent", Some(sessions.path()))];

    let thread_id = launch(data.path(), agents(), async |runtime| {
        let thread_id =
            create_thread(&runtime, workspace.path(), "agent", "the colour is teal").await;
        wait_for(&runtime, &thread_id, |state| {
            first_turn_done(state)
                && state
                    .thread
                    .as_ref()
                    .is_some_and(|thread| thread.agent_session.is_some())
        })
        .await;
        thread_id
    });

    // Quit and reopen, then quit again while a turn is running.
    let interrupted = thread_id.clone();
    launch(data.path(), agents(), async |runtime| {
        let reply = say(&runtime, &interrupted, "recall").await;
        assert!(reply.contains("the colour is teal"), "{reply}");
        assert!(!reply.contains("<meridian-history>"), "{reply}");

        // Archiving closes the agent; unarchiving reloads the same session.
        for archived in [true, false] {
            runtime
                .set_thread_archived(interrupted.clone(), archived)
                .await
                .unwrap();
        }
        let reply = say(&runtime, &interrupted, "recall").await;
        assert!(reply.contains("the colour is teal"), "{reply}");
        assert!(!reply.contains("<meridian-history>"), "{reply}");

        // A request the running agent never accepts still reaches it next turn.
        send(
            &runtime,
            &interrupted,
            "add magenta, then reject",
            RunStatus::Failed,
        )
        .await;
        let reply = say(&runtime, &interrupted, "recall").await;
        assert!(reply.contains("never reached you"), "{reply}");
        assert!(reply.contains("User: add magenta, then reject"), "{reply}");

        runtime
            .dispatch_message(DispatchMessageInput {
                thread_id: interrupted.clone(),
                message_id: MessageId::new(),
                text: "run the tool and wait".to_owned(),
            })
            .await
            .unwrap();
        let mut events = runtime.subscribe_events();
        // The agent has started answering and will not finish by itself.
        while !runtime
            .load_thread(interrupted.clone())
            .await
            .unwrap()
            .messages
            .iter()
            .any(|message| message.text == "waiting")
        {
            events.recv().await.unwrap();
        }
    });

    launch(data.path(), agents(), async |runtime| {
        let state = wait_for(&runtime, &thread_id, |state| {
            state.runs.iter().all(|run| run.status.is_terminal())
        })
        .await;
        let crashed = state.runs.last().unwrap();
        assert_eq!(crashed.status, RunStatus::Interrupted);
        assert_eq!(
            crashed.error.as_deref(),
            Some("Meridian stopped before the turn finished.")
        );

        let reply = say(&runtime, &thread_id, "recall").await;
        assert!(reply.contains("the colour is teal"), "{reply}");
        // The reloaded session is also told how the cut-off turn ended.
        assert!(reply.contains("may be missing the end"), "{reply}");
        assert!(reply.contains("User: run the tool and wait"), "{reply}");
        assert!(
            reply.contains("Tool call (did not finish): Run long command"),
            "{reply}"
        );
    });
}

fn an_agent_without_session_loading_gets_the_record_back() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let agents = || vec![agent("agent", None)];
    let thread_id = launch(data.path(), agents(), async |runtime| {
        let thread_id =
            create_thread(&runtime, workspace.path(), "agent", "the colour is teal").await;
        wait_for(&runtime, &thread_id, first_turn_done).await;
        thread_id
    });
    launch(data.path(), agents(), async |runtime| {
        // This agent repeats the prompt it received.
        let reply = say(&runtime, &thread_id, "Continue.").await;
        assert!(reply.contains("User: the colour is teal"), "{reply}");
        assert!(reply.contains("Tool call: Run shell command"), "{reply}");
        assert!(reply.contains("Continue."), "{reply}");

        // Its new session has the record now, so it is not sent twice.
        let reply = say(&runtime, &thread_id, "and again").await;
        assert!(!reply.contains("<meridian-history>"), "{reply}");
    });
}

fn switching_agents_carries_the_conversation() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let agents = vec![agent("first", None), agent("second", None)];
    launch(data.path(), agents, async |runtime| {
        let thread_id =
            create_thread(&runtime, workspace.path(), "first", "the colour is teal").await;
        wait_for(&runtime, &thread_id, first_turn_done).await;
        runtime
            .update_thread(UpdateThreadInput {
                thread_id: thread_id.clone(),
                title: None,
                model_selection: Some(selection("second")),
                runtime_mode: None,
                interaction_mode: None,
                worktree_isolation: None,
            })
            .await
            .unwrap();
        let reply = say(&runtime, &thread_id, "Continue.").await;
        assert!(reply.contains("User: the colour is teal"), "{reply}");
        let state = runtime.load_thread(thread_id.clone()).await.unwrap();
        let session = state.thread.unwrap().agent_session.unwrap();
        assert_eq!(session.provider_instance_id, "second");
    });
}

fn an_earlier_attachment_can_be_read_by_a_new_session() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    let agents = || vec![agent("agent", None)];
    let thread_id = launch(data.path(), agents(), async |runtime| {
        let thread_id = create_thread(&runtime, workspace.path(), "agent", "hello").await;
        wait_for(&runtime, &thread_id, first_turn_done).await;
        let (upload, _) =
            AttachmentUpload::from_bytes("notes.txt", b"the colour is teal", 1024).unwrap();
        runtime
            .dispatch_message_with_attachments(
                DispatchMessageInput {
                    thread_id: thread_id.clone(),
                    message_id: MessageId::new(),
                    text: "keep these notes".to_owned(),
                },
                None,
                vec![upload],
            )
            .await
            .unwrap();
        wait_for(&runtime, &thread_id, |state| {
            state.runs.len() == 2 && state.runs[1].status.is_terminal()
        })
        .await;
        thread_id
    });
    launch(data.path(), agents(), async |runtime| {
        let reply = say(&runtime, &thread_id, "Continue.").await;
        let named = reply
            .lines()
            .find_map(|line| line.strip_prefix("Attached: \"notes.txt\" at "))
            .unwrap_or_else(|| panic!("no path for the file: {reply}"));
        let path = named.trim_matches('"');
        assert_eq!(std::fs::read_to_string(path).unwrap(), "the colour is teal");
        // The agent reads it through Meridian, outside its workspace.
        let reply = say(&runtime, &thread_id, &format!("read:{path}")).await;
        assert!(reply.contains("read: the colour is teal"), "{reply}");
    });
}
