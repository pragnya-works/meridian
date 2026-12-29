use chrono::Utc;
use meridian_core::domain::{
    InteractionMode, Message, MessageRole, MessageStatus, ModelSelection, Run, RunStatus,
    RuntimeMode, Thread,
};
use meridian_core::handoff::Conversation;
use meridian_core::ids::{MessageId, ProjectId, RunId, ThreadId};
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::codex::{CodexConfig, CodexProvider};
use meridian_provider::{
    AutoPermissionHandler, ProviderDriver, ProviderError, ProviderEvent, ProviderTurnRequest,
};
use std::path::Path;
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

fn acp(env: &[(&str, &Path)]) -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        instance_id: "agent".to_owned(),
        display_name: "Agent".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        env: env
            .iter()
            .map(|(key, value)| ((*key).to_owned(), value.display().to_string()))
            .collect(),
        mcp_servers: serde_json::json!([]),
    })
}

fn codex(env: &[&str]) -> CodexProvider {
    CodexProvider::new(CodexConfig {
        instance_id: "agent".to_owned(),
        display_name: "Agent".to_owned(),
        program: env!("CARGO_BIN_EXE_codex_mock_server").to_owned(),
        args: vec![],
        env: env
            .iter()
            .map(|key| ((*key).to_owned(), "1".to_owned()))
            .collect(),
    })
}

fn record(session_id: Option<&str>) -> Conversation {
    Conversation {
        fork: None,
        session_id: session_id.map(str::to_owned),
        history: Some("<history: we picked teal>".to_owned()),
        missed: None,
        catch_up: session_id.map(|_| "<catch-up: the last turn was cut off>".to_owned()),
        files: vec![],
    }
}

fn request(thread_id: &ThreadId, prompt: &str, conversation: Conversation) -> ProviderTurnRequest {
    let now = Utc::now();
    let run_id = RunId::new();
    let message_id = MessageId::new();
    ProviderTurnRequest {
        thread: Thread {
            id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Continuity".to_owned(),
            title_state: Default::default(),
            model_selection: ModelSelection {
                provider_instance_id: "agent".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            created_at: now,
            updated_at: now,
            archived_at: None,
            queue_paused: false,
            settled_at: None,
            context_usage: None,
            last_provider_instance_id: None,
            agent_session: None,
            forked_from: None,
            rewind: None,
        },
        run: Run {
            id: run_id.clone(),
            thread_id: thread_id.clone(),
            ordinal: 2,
            status: RunStatus::Queued,
            trigger_message_id: Some(message_id.clone()),
            root_node_id: None,
            created_at: now,
            started_at: None,
            completed_at: None,
            error: None,
            metadata: Default::default(),
        },
        prompt: Message {
            id: message_id,
            thread_id: thread_id.clone(),
            run_id: Some(run_id),
            role: MessageRole::User,
            text: prompt.to_owned(),
            attachments: vec![],
            status: MessageStatus::Completed,
            created_at: now,
            updated_at: now,
        },
        attachments: vec![],
        workspace_root: std::env::temp_dir().display().to_string(),
        permission_handler: Arc::new(AutoPermissionHandler),
        conversation,
        tool_servers: Vec::new(),
    }
}

struct Turn {
    result: Result<(), ProviderError>,
    reply: String,
    bound: Vec<String>,
    positions: Vec<String>,
    cuts: Vec<String>,
}

async fn turn(provider: &dyn ProviderDriver, request: ProviderTurnRequest) -> Turn {
    let (events, mut received) = mpsc::channel(512);
    let result = timeout(
        Duration::from_secs(20),
        provider.start_turn(request, events),
    )
    .await
    .expect("turn timed out");
    let mut reply = String::new();
    let mut bound = Vec::new();
    let mut positions = Vec::new();
    let mut cuts = Vec::new();
    while let Ok(event) = received.try_recv() {
        match event {
            ProviderEvent::AssistantDelta { text, .. } => reply.push_str(&text),
            ProviderEvent::SessionBound {
                session_id,
                turn_id,
                before,
                ..
            } => {
                bound.push(session_id);
                positions.extend(turn_id);
                cuts.extend(before);
            }
            _ => {}
        }
    }
    Turn {
        result,
        reply,
        bound,
        positions,
        cuts,
    }
}

async fn say(
    provider: &dyn ProviderDriver,
    thread_id: &ThreadId,
    prompt: &str,
    conversation: Conversation,
) -> Turn {
    turn(provider, request(thread_id, prompt, conversation)).await
}

#[tokio::test]
async fn a_restarted_app_reloads_the_agents_own_session() {
    let store = tempfile::tempdir().unwrap();
    let env = [("MOCK_SESSION_STORE", store.path())];
    let thread = ThreadId::new();
    let first = say(
        &acp(&env),
        &thread,
        "the colour is teal",
        Default::default(),
    )
    .await;
    assert_eq!(first.bound, ["mock-session"]);

    let restarted = acp(&env);
    let second = say(&restarted, &thread, "recall", record(Some("mock-session"))).await;
    assert!(
        second.reply.contains("the colour is teal"),
        "{}",
        second.reply
    );
    assert!(second.reply.contains("<catch-up:"), "{}", second.reply);
    assert!(!second.reply.contains("<history:"), "{}", second.reply);
    assert!(
        !second.reply.contains("replayed history"),
        "the agent's replay reached the timeline: {}",
        second.reply
    );
    assert_eq!(second.bound, ["mock-session"]);

    let third = say(&restarted, &thread, "recall", record(Some("mock-session"))).await;
    assert_eq!(third.reply.matches("<catch-up:").count(), 1);
}

#[tokio::test]
async fn a_thread_without_a_recorded_session_carries_its_history() {
    let store = tempfile::tempdir().unwrap();
    let provider = acp(&[("MOCK_SESSION_STORE", store.path())]);
    let turn = say(&provider, &ThreadId::new(), "recall", record(None)).await;
    assert!(
        turn.reply.contains("<history: we picked teal>\n\nrecall"),
        "{}",
        turn.reply
    );
    assert_eq!(turn.bound, ["mock-session"]);
}

#[tokio::test]
async fn a_session_the_agent_cannot_load_is_replaced_and_told_the_history() {
    let store = tempfile::tempdir().unwrap();
    let provider = acp(&[
        ("MOCK_SESSION_STORE", store.path()),
        ("MOCK_LOAD_FAILS", Path::new("1")),
    ]);
    let turn = say(
        &provider,
        &ThreadId::new(),
        "recall",
        record(Some("deleted-session")),
    )
    .await;
    turn.result.unwrap();
    assert!(turn.reply.contains("<history:"), "{}", turn.reply);
    assert_eq!(turn.bound, ["mock-session"]);
}

#[tokio::test]
async fn an_agent_that_cannot_load_sessions_is_told_the_history() {
    let turn = say(
        &acp(&[]),
        &ThreadId::new(),
        "continue",
        record(Some("earlier-session")),
    )
    .await;
    assert!(
        turn.reply.contains("<history: we picked teal>\n\ncontinue"),
        "{}",
        turn.reply
    );
}

#[tokio::test]
async fn a_prompt_refused_before_any_answer_does_not_count_as_delivered() {
    let store = tempfile::tempdir().unwrap();
    let provider = acp(&[("MOCK_SESSION_STORE", store.path())]);
    let thread = ThreadId::new();
    let refused = say(&provider, &thread, "please reject", record(None)).await;
    assert!(refused.bound.is_empty(), "an empty session was recorded");

    let retried = say(&provider, &thread, "recall", record(None)).await;
    assert!(retried.reply.contains("<history:"), "{}", retried.reply);
}

#[tokio::test]
async fn a_running_session_is_told_what_never_reached_it() {
    let store = tempfile::tempdir().unwrap();
    let provider = acp(&[("MOCK_SESSION_STORE", store.path())]);
    let thread = ThreadId::new();
    say(&provider, &thread, "the colour is teal", Default::default())
        .await
        .result
        .unwrap();
    let mut conversation = record(Some("mock-session"));
    conversation.missed = Some("<missed: a request that failed>".to_owned());
    let next = say(&provider, &thread, "recall", conversation).await;
    assert!(
        next.reply
            .contains("<missed: a request that failed>\n\nrecall"),
        "{}",
        next.reply
    );
    assert!(!next.reply.contains("<history:"), "{}", next.reply);
}

#[tokio::test]
async fn an_agent_that_exits_mid_turn_is_reloaded() {
    let store = tempfile::tempdir().unwrap();
    let provider = acp(&[("MOCK_SESSION_STORE", store.path())]);
    let thread = ThreadId::new();
    say(&provider, &thread, "the colour is teal", Default::default())
        .await
        .result
        .unwrap();
    let crashed = say(&provider, &thread, "exit now", Default::default()).await;
    assert!(crashed.result.is_err());

    let next = say(&provider, &thread, "recall", record(Some("mock-session"))).await;
    assert!(next.reply.contains("the colour is teal"), "{}", next.reply);
    assert!(next.reply.contains("<catch-up:"), "{}", next.reply);
}

#[tokio::test]
async fn a_restarted_app_resumes_the_codex_thread() {
    let thread = ThreadId::new();
    let turn = say(&codex(&[]), &thread, "continue", record(Some("thr-9"))).await;
    assert!(
        turn.reply.contains("resumed thread=thr-9"),
        "{}",
        turn.reply
    );
    assert!(turn.reply.contains("<catch-up:"), "{}", turn.reply);
    assert!(!turn.reply.contains("<history:"), "{}", turn.reply);
    assert_eq!(turn.bound, ["thr-9"]);
}

#[tokio::test]
async fn a_codex_thread_that_cannot_resume_is_replaced_and_told_the_history() {
    let provider = codex(&["MOCK_RESUME_FAILS"]);
    let thread = ThreadId::new();
    let first = say(&provider, &thread, "continue", record(Some("thr-9"))).await;
    assert!(first.reply.contains("<history:"), "{}", first.reply);
    assert_eq!(first.bound, ["thr-1"]);

    let second = say(&provider, &thread, "again", record(Some("thr-1"))).await;
    assert!(!second.reply.contains("<history:"), "{}", second.reply);
}

fn rewound() -> Conversation {
    let mut request = record(None);
    request.fork = Some(meridian_core::handoff::SessionFork {
        session_id: "thr-9".into(),
        cut: meridian_core::handoff::SessionCut::Through("turn-2".into()),
    });
    request.catch_up = Some("check the files again".into());
    request
}

#[tokio::test]
async fn rewind_forks_at_the_retained_turn_even_if_the_original_is_open() {
    let provider = codex(&[]);
    let thread = ThreadId::new();
    let original = say(&provider, &thread, "removed", record(Some("thr-9"))).await;
    assert_eq!(original.bound, ["thr-9"]);
    assert_eq!(original.positions, ["turn-1"]);
    let next = say(&provider, &thread, "continue", rewound()).await;
    next.result.unwrap();
    assert_eq!(next.bound, ["forked-9"]);
    assert_eq!(next.positions, ["turn-2"]);
    assert!(next.reply.contains("check the files again"));
    assert!(!next.reply.contains("we picked teal"));
    let further = say(&provider, &thread, "again", record(Some("forked-9"))).await;
    assert_eq!(further.bound, ["forked-9"]);
    assert_eq!(further.positions, ["turn-3"]);
}

#[tokio::test]
async fn invalid_or_unsupported_forks_get_only_the_visible_transcript_in_a_new_thread() {
    for problem in [
        "MOCK_FORK_FAILS",
        "MOCK_FORK_EXTRA",
        "MOCK_FORK_ORIGINAL",
        "MOCK_FORK_RUNNING",
        "MOCK_FORK_EMPTY",
    ] {
        let next = say(&codex(&[problem]), &ThreadId::new(), "continue", rewound()).await;
        next.result.unwrap();
        assert_eq!(next.bound, ["thr-1"], "{problem}");
        assert!(next.reply.contains("we picked teal"), "{problem}");
        assert!(!next.reply.contains("check the files again"), "{problem}");
    }
}

fn cut_before(session_id: &str, cursor: &str) -> Conversation {
    let mut request = record(None);
    request.fork = Some(meridian_core::handoff::SessionFork {
        session_id: session_id.into(),
        cut: meridian_core::handoff::SessionCut::Before(cursor.into()),
    });
    request
}

#[tokio::test]
async fn an_acp_rewind_forks_the_agents_own_session_before_the_removed_message() {
    for fails in [false, true] {
        let store = tempfile::tempdir().unwrap();
        let mut env = vec![("MOCK_SESSION_STORE", store.path())];
        if fails {
            env.push(("MOCK_FORK_FAILS", store.path()));
        }
        let provider = acp(&env);
        let thread = ThreadId::new();
        let kept = say(&provider, &thread, "APPLE recall", Conversation::default()).await;
        assert_eq!(kept.cuts, ["before:0"]);
        let gone = say(
            &provider,
            &thread,
            "BANANA recall",
            record(Some(&kept.bound[0])),
        )
        .await;
        assert_eq!(gone.cuts, ["before:1"]);
        let cut = cut_before(&kept.bound[0], &gone.cuts[0]);
        let next = say(&provider, &thread, "CHERRY recall", cut).await;
        next.result.unwrap();
        assert!(!next.reply.contains("BANANA"), "{}", next.reply);
        if fails {
            assert!(next.reply.contains("we picked teal"), "{}", next.reply);
            assert_eq!(next.bound, ["mock-session"]);
        } else {
            assert!(next.reply.contains("APPLE"), "{}", next.reply);
            assert!(!next.reply.contains("we picked teal"), "{}", next.reply);
            assert_eq!(next.bound, ["mock-session-fork"]);
        }
    }
}
