use super::steering::provider_config;
use super::{
    TurnSpec, assistant_text, finished, provider, request, run_request, run_turn, run_turn_on,
};
use meridian_core::domain::InteractionMode;
use meridian_core::ids::ThreadId;
use meridian_core::orchestration::TerminalRunStatus;
use meridian_provider::acp::{AcpProvider, AcpProviderConfig};
use meridian_provider::{IsolatedPrompt, ProviderDriver, ProviderError};
use std::sync::Arc;
use tokio::sync::mpsc;
use tokio::time::{Duration, timeout};

#[tokio::test]
async fn acp_moves_an_existing_thread_to_its_worktree_and_reuses_the_new_session() {
    let project = tempfile::tempdir().unwrap();
    let worktree = tempfile::tempdir().unwrap();
    let provider = provider();
    let thread_id = ThreadId::new();
    let mut spec = TurnSpec::new("write cwd fixture:local");
    spec.workspace_root = project.path().to_str().unwrap().to_owned();
    let local = run_request(&provider, request(&spec, thread_id.clone())).await;
    assert_eq!(finished(&local), Some(TerminalRunStatus::Completed));
    assert_eq!(assistant_text(&local), "1");

    for (name, writes) in [("isolated", "1"), ("follow-up", "2")] {
        let mut request = request(&spec, thread_id.clone());
        request.prompt.text = format!("write cwd fixture:{name}");
        request.thread.worktree_isolation = true;
        request.thread.worktree_path = Some(worktree.path().to_str().unwrap().to_owned());
        let events = run_request(&provider, request).await;
        assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
        assert_eq!(
            std::fs::read_to_string(project.path().join("cwd-fixture.txt")).unwrap(),
            "local\n",
            "an isolated turn wrote to the original checkout",
        );
        assert_eq!(assistant_text(&events), writes);
    }
    assert_eq!(
        std::fs::read_to_string(worktree.path().join("cwd-fixture.txt")).unwrap(),
        "isolated\nfollow-up\n",
    );
}

#[tokio::test]
async fn model_and_plan_mode_are_applied_before_the_prompt() {
    let spec = TurnSpec {
        model: Some("smart"),
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let events = run_turn(&provider(), spec).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=smart] [mode=plan]"
    );
}

#[tokio::test]
async fn config_option_agents_discover_apply_and_reset_model_specific_reasoning() {
    let provider = AcpProvider::new(AcpProviderConfig {
        instance_id: "acp-mock".to_owned(),
        display_name: "ACP mock".to_owned(),
        program: env!("CARGO_BIN_EXE_acp_mock_agent").to_owned(),
        args: vec![],
        env: vec![("MOCK_CONFIG_OPTIONS".to_owned(), "1".to_owned())],
        mcp_servers: serde_json::json!([]),
    });
    let cwd = std::env::temp_dir().display().to_string();
    let models = timeout(Duration::from_secs(60), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    assert!(models[0].is_default);
    assert_eq!(models[0].default_reasoning_effort.as_deref(), Some("quick"));
    assert!(models[1].reasoning_discovery_pending);
    assert!(provider.descriptor().capabilities.reasoning_effort);
    let models = timeout(
        Duration::from_secs(60),
        provider.models_for_selection(&cwd, "smart"),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(models[1].reasoning_efforts[1].label(), "Deep thinking");
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("balanced")
    );

    let spec = TurnSpec {
        model: Some("smart"),
        effort: Some("deep"),
        interaction_mode: InteractionMode::Plan,
        ..TurnSpec::new("hi")
    };
    let thread = ThreadId::new();
    let events = run_turn_on(&provider, spec, thread.clone()).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=smart] [mode=plan] [effort=deep]"
    );
    let reset = TurnSpec {
        model: Some("smart"),
        ..TurnSpec::new("reset")
    };
    let events = run_turn_on(&provider, reset, thread).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: reset [model=smart] [effort=balanced]"
    );
}

#[tokio::test]
async fn session_is_reused_across_turns_on_the_same_thread() {
    let provider = provider();
    let thread_id = ThreadId::new();
    let spec = TurnSpec {
        model: Some("smart"),
        ..TurnSpec::new("first")
    };
    run_turn_on(&provider, spec, thread_id.clone()).await;
    let events = run_turn_on(&provider, TurnSpec::new("second"), thread_id).await;
    assert_eq!(assistant_text(&events), "acp mock: second [model=smart]");
}

#[tokio::test]
async fn missing_agent_binary_reports_program_name() {
    let provider = AcpProvider::new(AcpProviderConfig {
        instance_id: "ghost".to_owned(),
        display_name: "Ghost".to_owned(),
        program: "/nonexistent/meridian-agent".to_owned(),
        args: vec![],
        env: vec![],
        mcp_servers: serde_json::json!([]),
    });
    let (events, _rx) = mpsc::channel(8);
    let error = provider
        .start_turn(request(&TurnSpec::new("hi"), ThreadId::new()), events)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("/nonexistent/meridian-agent"));
}

#[tokio::test]
async fn list_models_probes_the_agent_and_updates_capabilities() {
    let provider = provider();
    assert!(!provider.descriptor().capabilities.model_selection);
    let models = provider
        .list_models(&std::env::temp_dir().display().to_string())
        .await
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (model.id.as_str(), model.name.as_str()))
            .collect::<Vec<_>>(),
        vec![("fast", "Fast"), ("smart", "Smart")]
    );
    let descriptor = provider.descriptor();
    assert_eq!(descriptor.display_name, "ACP mock");
    assert!(descriptor.capabilities.model_selection);
    assert!(descriptor.capabilities.plan_mode);
}

fn late_config_provider() -> AcpProvider {
    AcpProvider::new(AcpProviderConfig {
        env: vec![("MOCK_LATE_CONFIG".to_owned(), "1".to_owned())],
        ..provider_config()
    })
}

#[tokio::test]
async fn models_reported_after_the_session_reply_reach_the_picker() {
    let provider = late_config_provider();
    let cwd = std::env::temp_dir().display().to_string();
    let models = timeout(Duration::from_secs(60), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| (model.id.as_str(), model.is_default))
            .collect::<Vec<_>>(),
        [("fast", false), ("smart", true)],
        "the last report before the session settles is the default"
    );
    assert_eq!(
        models[1].default_reasoning_effort.as_deref(),
        Some("balanced")
    );
    assert_eq!(models[1].reasoning_efforts.len(), 2);
    let capabilities = provider.descriptor().capabilities;
    assert!(capabilities.model_selection);
    assert!(capabilities.reasoning_effort);
    assert!(capabilities.plan_mode);

    let models = timeout(
        Duration::from_secs(60),
        provider.models_for_selection(&cwd, "fast"),
    )
    .await
    .unwrap()
    .unwrap();
    let fast = models.iter().find(|model| model.id == "fast").unwrap();
    assert_eq!(fast.default_reasoning_effort.as_deref(), Some("quick"));
    assert_eq!(fast.reasoning_efforts[1].label(), "Extra thinking");
}

#[tokio::test]
async fn a_turn_selects_a_model_the_agent_reports_after_the_session_reply() {
    let provider = late_config_provider();
    let thread = ThreadId::new();
    let spec = TurnSpec {
        model: Some("fast"),
        effort: Some("extra"),
        ..TurnSpec::new("hi")
    };
    let events = run_turn_on(&provider, spec, thread.clone()).await;
    assert_eq!(
        assistant_text(&events),
        "acp mock: hi [model=fast] [effort=extra]"
    );
    let events = run_turn_on(&provider, TurnSpec::new("back"), thread).await;
    assert_eq!(assistant_text(&events), "acp mock: back [model=smart]");
}

#[tokio::test]
async fn a_model_the_agent_does_not_offer_fails_the_turn_instead_of_being_ignored() {
    let provider = late_config_provider();
    let spec = TurnSpec {
        model: Some("retired"),
        ..TurnSpec::new("hi")
    };
    let (tx, _rx) = mpsc::channel(64);
    let error = timeout(
        Duration::from_secs(60),
        provider.start_turn(request(&spec, ThreadId::new()), tx),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not offer the model retired"),
        "{error}"
    );
}

#[tokio::test]
async fn a_model_list_change_mid_session_reaches_clients() {
    let provider = Arc::new(late_config_provider());
    let mut registry = meridian_provider::ProviderRegistry::default();
    registry.register(provider.clone());
    let cwd = std::env::temp_dir().display().to_string();
    timeout(Duration::from_secs(60), provider.list_models(&cwd))
        .await
        .unwrap()
        .unwrap();
    let mut changes = registry.subscribe_changes();

    let events = run_turn(&provider, TurnSpec::new("add model")).await;
    assert_eq!(finished(&events), Some(TerminalRunStatus::Completed));
    let changed = timeout(Duration::from_secs(60), changes.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(changed, "acp-mock");
    let models = provider.list_models(&cwd).await.unwrap();
    assert_eq!(
        models
            .iter()
            .map(|model| model.id.as_str())
            .collect::<Vec<_>>(),
        ["fast", "smart", "huge"]
    );
    assert!(
        models[1].is_default,
        "a session's chosen model is not the default"
    );
}

#[tokio::test]
async fn title_generation_finds_a_late_reported_plan_mode_and_model() {
    let provider = late_config_provider();
    let cwd = std::env::temp_dir().display().to_string();
    provider.list_models(&cwd).await.unwrap();
    let turn = request(
        &TurnSpec {
            model: Some("fast"),
            ..TurnSpec::new("hi")
        },
        ThreadId::new(),
    );
    let title = timeout(
        Duration::from_secs(60),
        provider.answer_isolated_prompt(IsolatedPrompt {
            thread: turn.thread,
            prompt: "Create a concise title for: hi".to_owned(),
            limit: meridian_provider::OutputLimit::Line,
        }),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        title.as_deref(),
        Some("Mock conversation title [mode=plan]")
    );
}

#[tokio::test]
async fn launch_errors_distinguish_a_missing_agent_from_an_invalid_folder() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("absent-agent").display().to_string();
    let provider = AcpProvider::new(AcpProviderConfig {
        program: program.clone(),
        ..provider_config()
    });
    let error = provider
        .list_models(dir.path().to_str().unwrap())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Runtime(message) if message.contains(&program)));

    let file = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
    let provider = AcpProvider::new(provider_config());
    for path in [file.path().to_owned(), file.path().join("child")] {
        let cwd = path.to_str().unwrap();
        let error = provider.list_models(cwd).await.unwrap_err();
        assert!(
            matches!(error, ProviderError::Workspace(message) if message.contains(cwd) && message.contains("folder"))
        );
    }
}
