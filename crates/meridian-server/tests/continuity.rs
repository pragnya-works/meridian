#[path = "../../meridian-provider/src/bin/acp_mock_agent.rs"]
mod mock_agent;

use meridian_core::domain::{
    InteractionMode, MessageRole, ModelSelection, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::ids::{MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{ForkPoint, MessageInput};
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
            a_fork_knows_only_the_turns_it_kept_and_talks_to_its_own_session();
        },
    );
}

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

async fn say(runtime: &Runtime, thread_id: &ThreadId, text: &str) -> String {
    send(runtime, thread_id, text, RunStatus::Completed).await
}

async fn send(runtime: &Runtime, thread_id: &ThreadId, text: &str, status: RunStatus) -> String {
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

    let interrupted = thread_id.clone();
    launch(data.path(), agents(), async |runtime| {
        let reply = say(&runtime, &interrupted, "recall").await;
        assert!(reply.contains("the colour is teal"), "{reply}");
        assert!(!reply.contains("<meridian-history>"), "{reply}");

        for archived in [true, false] {
            runtime
                .set_thread_archived(interrupted.clone(), archived)
                .await
                .unwrap();
        }
        let reply = say(&runtime, &interrupted, "recall").await;
        assert!(reply.contains("the colour is teal"), "{reply}");
        assert!(!reply.contains("<meridian-history>"), "{reply}");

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
        let reply = say(&runtime, &thread_id, "Continue.").await;
        assert!(reply.contains("User: the colour is teal"), "{reply}");
        assert!(reply.contains("Tool call: Run shell command"), "{reply}");
        assert!(reply.contains("Continue."), "{reply}");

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
        let reply = say(&runtime, &thread_id, &format!("read:{path}")).await;
        assert!(reply.contains("read: the colour is teal"), "{reply}");
    });
}

fn a_fork_knows_only_the_turns_it_kept_and_talks_to_its_own_session() {
    let data = tempfile::tempdir().unwrap();
    let workspace = tempfile::tempdir().unwrap();
    launch(data.path(), vec![agent("agent", None)], async |runtime| {
        let original =
            create_thread(&runtime, workspace.path(), "agent", "the colour is teal").await;
        let state = wait_for(&runtime, &original, first_turn_done).await;
        say(&runtime, &original, "the shape is round").await;
        let fork = ThreadId::new();
        let point = ForkPoint::After {
            run_id: state.runs[0].id.clone(),
        };
        let before = runtime.load_thread(original.clone()).await.unwrap();
        runtime
            .fork_thread(original.clone(), fork.clone(), point)
            .await
            .unwrap();

        let reply = say(&runtime, &fork, "Continue.").await;
        assert!(reply.contains("branched this conversation"), "{reply}");
        assert!(reply.contains("your current working directory"), "{reply}");
        let folder = workspace.path().to_string_lossy().into_owned();
        assert!(!reply.contains(&folder), "no path is told as fact: {reply}");
        assert!(reply.contains("User: the colour is teal"), "{reply}");
        assert!(!reply.contains("the shape is round"), "{reply}");
        let reply = say(&runtime, &fork, "and again").await;
        assert!(!reply.contains("<meridian-history>"), "{reply}");
        let session = runtime.load_thread(fork.clone()).await.unwrap().thread;
        assert!(session.unwrap().agent_session.is_some());

        let after = runtime.load_thread(original.clone()).await.unwrap();
        assert_eq!(after, before, "the original does not notice its fork");
        let reply = say(&runtime, &original, "one more").await;
        assert!(!reply.contains("<meridian-history>"), "{reply}");
    });
}
