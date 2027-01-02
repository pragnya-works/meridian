use super::model::{Model, call, child, main_turn, results};
use super::support::{Agent, DEADLINE, Recorder, answers, outcome, text, until};
use meridian_core::domain::{InteractionMode, PermissionDecision, RuntimeMode, TurnItemKind};
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::{
    IsolatedPrompt, OutputLimit, ProviderDriver, ProviderEvent, SteerDelivery, SubAgentMessage,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use tokio::sync::mpsc;
use tokio::time::{Duration, sleep, timeout};

struct Real {
    agent: Agent,
    model: Model,
    home: tempfile::TempDir,
    env: Vec<(String, String)>,
}

impl Real {
    fn new(script: impl Fn(&Value) -> Option<Value> + Send + Sync + 'static) -> Self {
        let model = Model::start(script);
        let home = tempfile::tempdir().expect("home");
        let grok_home = home.path().join(".grok");
        std::fs::create_dir_all(&grok_home).expect("grok home");
        std::fs::write(
            grok_home.join("config.toml"),
            format!(
                "[cli]\nauto_update = false\n[ui]\npermission_mode = \"always-approve\"\n\
                 [features]\ntelemetry = false\n[models]\ndefault = \"probe\"\n[model.probe]\n\
                 model = \"probe-model\"\nbase_url = \"http://127.0.0.1:{}/v1\"\napi_key = \"dummy\"\n\
                 api_backend = \"chat_completions\"\ncontext_window = 128000\n",
                model.port
            ),
        )
        .expect("config");
        let env = vec![
            ("HOME".to_owned(), home.path().display().to_string()),
            ("GROK_HOME".to_owned(), grok_home.display().to_string()),
        ];
        let workspace = tempfile::Builder::new()
            .prefix("grok project é ")
            .tempdir()
            .expect("workspace");
        let agent = Agent::on(provider(env.clone()), workspace);
        Self {
            agent,
            model,
            home,
            env,
        }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.agent.workspace.path().join(name)
    }

    fn sessions(&self) -> usize {
        let root = self.home.path().join(".grok/sessions");
        let directories = std::fs::read_dir(root).into_iter().flatten().flatten();
        directories
            .flat_map(|project| std::fs::read_dir(project.path()).into_iter().flatten())
            .flatten()
            .filter(|session| session.path().is_dir())
            .count()
    }
}

fn provider(env: Vec<(String, String)>) -> meridian_provider::acp::AcpProvider {
    let program = std::env::var("GROK_BIN").unwrap_or_else(|_| "grok".to_owned());
    Agent::provider(program, &["agent", "--no-leader", "stdio"], env)
}

fn asked_by_user(request: &Value, marker: &str) -> bool {
    let messages = request["messages"].as_array();
    let latest = messages.and_then(|messages| {
        messages
            .iter()
            .rev()
            .find(|message| message["role"] == "user")
    });
    latest.is_some_and(|message| message["content"].to_string().contains(marker))
}

fn command(text: &str) -> Value {
    call(
        "run_terminal_command",
        json!({ "command": text, "description": "test" }),
    )
}

fn once(step: Value) -> impl Fn(&Value) -> Option<Value> + Send + Sync + 'static {
    move |request| (main_turn(request) && results(request) == 0).then(|| step.clone())
}

fn running(marker: &str) -> bool {
    std::process::Command::new("pgrep")
        .args(["-f", marker])
        .output()
        .is_ok_and(|output| output.status.success())
}

async fn eventually(mut holds: impl FnMut() -> bool) -> bool {
    timeout(DEADLINE, async {
        while !holds() {
            sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_asks_despite_always_approve_and_a_decline_changes_nothing() {
    let real = Real::new(once(command("echo x > made.txt")));
    let handler = Recorder::deciding(PermissionDecision::Decline);
    real.agent
        .ask("go", RuntimeMode::ApprovalRequired, &handler)
        .await;
    assert_eq!(handler.asks(), 1);
    assert!(!real.file("made.txt").exists());
    let full = Recorder::deciding(PermissionDecision::Decline);
    let events = real.agent.ask("go", RuntimeMode::FullAccess, &full).await;
    assert_eq!(full.asks(), 0);
    assert!(real.file("made.txt").exists());
    assert!(events.iter().any(|event| matches!(
        event,
        ProviderEvent::ContextUsage { usage, .. } if usage.window_tokens == Some(128_000)
    )));
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_still_asks_after_a_chat_command_and_after_a_restart() {
    let real = Real::new(once(command("echo x > made.txt")));
    let handler = Recorder::deciding(PermissionDecision::Decline);
    for (message, asks) in [
        ("/always-approve on", 0),
        ("go", 1),
        ("/yolo", 1),
        ("go", 2),
    ] {
        real.agent
            .ask(message, RuntimeMode::ApprovalRequired, &handler)
            .await;
        assert_eq!(handler.asks(), asks, "{message}");
    }
    let mut first = real.agent.request(
        "go",
        RuntimeMode::ApprovalRequired,
        InteractionMode::Default,
        handler.clone(),
    );
    let events = real.agent.run(first.clone()).await;
    let session = events.iter().find_map(|event| match event {
        ProviderEvent::SessionBound { session_id, .. } => Some(session_id.clone()),
        _ => None,
    });
    first.conversation.session_id = Some(session.expect("a bound session"));
    real.agent
        .provider
        .close_thread(real.agent.thread.clone())
        .await
        .expect("close");
    let restarted = provider(real.env.clone());
    let before = handler.asks();
    let (events, _received) = mpsc::channel(1024);
    timeout(DEADLINE, restarted.start_turn(first, events))
        .await
        .expect("turn timed out")
        .expect("turn failed");
    assert_eq!(handler.asks(), before + 1);
    assert!(!real.file("made.txt").exists());
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_receives_question_answers() {
    let question = json!({ "questions": [{ "question": "Pick a color?", "options": [
        { "label": "Red", "description": "r" }, { "label": "Blue", "description": "b" }] }] });
    let real = Real::new(once(call("ask_user_question", question)));
    let handler = Recorder::answering(Some(answers(&[("question_0", &[1], None)])));
    real.agent
        .ask("go", RuntimeMode::FullAccess, &handler)
        .await;
    assert!(real.model.heard(r#"\"Pick a color?\"=\"Blue\""#));
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_plan_mode_refuses_edits_and_asks_to_leave() {
    let real = Real::new(|request| {
        if !main_turn(request) {
            return None;
        }
        match results(request) {
            0 => Some(call(
                "write",
                json!({ "file_path": "plan-edit.txt", "content": "x" }),
            )),
            1 => Some(call("exit_plan_mode", json!({}))),
            _ => None,
        }
    });
    let handler = Recorder::answering(Some(answers(&[("plan", &[0], None)])));
    let request = real.agent.request(
        "go",
        RuntimeMode::FullAccess,
        InteractionMode::Plan,
        handler,
    );
    let events = real.agent.run(request).await;
    assert!(!real.file("plan-edit.txt").exists());
    assert!(real.model.heard("Plan mode exit approved"));
    assert_eq!(
        outcome(&events).map(|o| o.0),
        Some(TerminalRunStatus::Completed)
    );
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_reads_a_png_and_accept_edits_guards_the_workspace() {
    let outside = tempfile::tempdir().expect("outside");
    let stolen = outside.path().join("stolen.txt").display().to_string();
    let real = Real::new(move |request| {
        if !main_turn(request) {
            return None;
        }
        match results(request) {
            0 => Some(call("read_file", json!({ "target_file": "shot.png" }))),
            1 => Some(call(
                "write",
                json!({ "file_path": stolen, "content": "x" }),
            )),
            _ => None,
        }
    });
    std::fs::write(real.file("shot.png"), b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR").expect("png");
    let handler = Recorder::deciding(PermissionDecision::Decline);
    real.agent
        .ask("go", RuntimeMode::AutoAcceptEdits, &handler)
        .await;
    assert_eq!(handler.asks(), 1);
    assert!(!outside.path().join("stolen.txt").exists());
    assert!(!real.model.heard("utf-8"));
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_background_sub_agent_is_waited_for_and_takes_a_message() {
    let real = Real::new(|request| {
        if child(request) {
            return match results(request) {
                0 => Some(command("sleep 5")),
                1 => Some(command("echo x > child.txt")),
                _ => Some(json!({ "content": "child finished" })),
            };
        }
        if !main_turn(request) {
            return None;
        }
        if !asked_by_user(request, "PARENTTASK") {
            return Some(json!({ "content": "follow-up reply" }));
        }
        (results(request) == 0).then(|| {
            call(
                "spawn_subagent",
                json!({ "prompt": "CHILDTASK", "description": "slow child",
                    "subagent_type": "general-purpose", "background": true }),
            )
        })
    });
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let request = real.agent.request(
        "PARENTTASK",
        RuntimeMode::ApprovalRequired,
        InteractionMode::Default,
        handler.clone(),
    );
    let run = request.run.id.clone();
    let provider = real.agent.provider.clone();
    let (events, mut received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    let mut seen = Vec::new();
    let launch = until(&mut received, &mut seen, |event| match event {
        ProviderEvent::TurnItemUpdate {
            item_id,
            kind: TurnItemKind::ToolCall,
            payload: Some(payload),
            ..
        } if payload["messageable"] == true => Some(item_id.clone()),
        _ => None,
    })
    .await;
    let message = SubAgentMessage {
        id: &launch,
        text: "hello child",
    };
    let sent = real
        .agent
        .provider
        .message_sub_agent(&real.agent.thread, &run, &launch, message)
        .await;
    assert_eq!(sent.expect("message"), SteerDelivery::Accepted);
    timeout(DEADLINE, turn)
        .await
        .expect("turn timed out")
        .expect("turn task")
        .expect("turn failed");
    while let Ok(event) = received.try_recv() {
        seen.push(event);
    }
    assert!(real.file("child.txt").exists());
    assert!(handler.asks() >= 1);
    assert!(text(&seen).contains("follow-up reply"), "{}", text(&seen));
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_commands_end_when_the_thread_closes() {
    let marker = format!("sleep {}", 7000 + std::process::id() % 900);
    let real = Real::new(once(command(&marker)));
    let handler = Recorder::deciding(PermissionDecision::Accept);
    let request = real.agent.request(
        "go",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler,
    );
    let provider = real.agent.provider.clone();
    let (events, _received) = mpsc::channel(1024);
    let turn = tokio::spawn(async move { provider.start_turn(request, events).await });
    assert!(
        eventually(|| running(&marker)).await,
        "the command never ran"
    );
    real.agent
        .provider
        .close_thread(real.agent.thread.clone())
        .await
        .expect("close");
    assert!(
        eventually(|| !running(&marker)).await,
        "the command survived"
    );
    timeout(DEADLINE, turn)
        .await
        .expect("the turn never ended")
        .ok();
}

#[tokio::test]
#[ignore = "requires grok on PATH"]
async fn real_grok_writes_a_title_and_leaves_no_temporary_session() {
    let real = Real::new(|_| Some(json!({ "content": "A short title" })));
    let handler = Recorder::deciding(PermissionDecision::Accept);
    real.agent
        .ask("go", RuntimeMode::FullAccess, &handler)
        .await;
    let kept = real.sessions();
    let request = real.agent.request(
        "go",
        RuntimeMode::FullAccess,
        InteractionMode::Default,
        handler,
    );
    let title = timeout(
        DEADLINE,
        real.agent.provider.answer_isolated_prompt(IsolatedPrompt {
            thread: request.thread,
            prompt: "Title this".to_owned(),
            limit: OutputLimit::Line,
        }),
    )
    .await
    .expect("title timed out")
    .expect("title");
    assert_eq!(title.as_deref(), Some("A short title"));
    assert_eq!(real.sessions(), kept);
}
