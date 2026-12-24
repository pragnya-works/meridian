use super::{DEADLINE, Recorded, Spec, assistant_text, provider, request, run_turn, try_turn};
use meridian_core::domain::PermissionDecision;
use meridian_core::ids::ThreadId;
use meridian_provider::{IsolatedPrompt, ModelOption, ProviderDriver};
use std::sync::{Arc, Mutex};
use tokio::time::timeout;

#[tokio::test]
async fn models_are_paginated_without_hidden_entries_and_selection_is_sent() {
    let provider = provider();
    let models = timeout(DEADLINE, provider.list_models("/tmp"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        models,
        vec![
            ModelOption {
                id: "gpt-fast".to_owned(),
                name: "GPT Fast".to_owned(),
                ..ModelOption::default()
            },
            ModelOption {
                id: "gpt-smart".to_owned(),
                name: "GPT Smart".to_owned(),
                description: "Deep work".to_owned(),
                reasoning_efforts: vec![
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "low".to_owned(),
                        description: "Light reasoning".to_owned(),
                    },
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "medium".to_owned(),
                        description: "Balanced reasoning".to_owned(),
                    },
                    meridian_provider::ReasoningEffortOption {
                        name: None,
                        id: "high".to_owned(),
                        description: "Deep reasoning".to_owned(),
                    },
                ],
                default_reasoning_effort: Some("medium".to_owned()),
                is_default: true,
                reasoning_discovery_pending: false,
            },
        ]
    );
    let outcome = run_turn(
        &provider,
        Spec {
            model: Some("gpt-smart"),
            effort: Some("high"),
            ..Spec::new("hi")
        },
    )
    .await;
    assert!(assistant_text(&outcome.events).contains("model=gpt-smart effort=high"));
}

#[tokio::test]
async fn threads_share_one_app_server_and_keep_their_codex_thread() {
    let provider = provider();
    let first = ThreadId::new();
    let second = ThreadId::new();
    let (a, b) = tokio::join!(
        try_turn(&provider, Spec::new("one"), first.clone()),
        try_turn(&provider, Spec::new("two"), second.clone()),
    );
    let a = assistant_text(&a.unwrap().events);
    let b = assistant_text(&b.unwrap().events);
    let thread_of = |text: &str| {
        text.rsplit("thread=")
            .next()
            .unwrap()
            .trim_end_matches(']')
            .to_owned()
    };
    assert_ne!(thread_of(&a), thread_of(&b));
    assert!(!a.contains("LEAK") && !b.contains("LEAK"));
    let again = try_turn(&provider, Spec::new("three"), first)
        .await
        .unwrap();
    assert_eq!(thread_of(&assistant_text(&again.events)), thread_of(&a));
}

#[tokio::test]
async fn crashed_app_server_is_restarted_and_the_thread_resumed() {
    let provider = provider();
    let thread_id = ThreadId::new();
    let error = try_turn(&provider, Spec::new("crash"), thread_id.clone())
        .await
        .err()
        .expect("crash should fail the turn");
    assert!(error.to_string().contains("app-server exited"), "{error}");
    let outcome = try_turn(&provider, Spec::new("after"), thread_id)
        .await
        .unwrap();
    let text = assistant_text(&outcome.events);
    assert!(text.contains("resumed thread=thr-1"), "{text}");
}

#[tokio::test]
async fn codex_title_generation_uses_a_hidden_read_only_thread() {
    let provider = provider();
    let handler = Arc::new(Recorded {
        decision: PermissionDecision::Accept,
        seen: Mutex::default(),
    });
    let seed = request(&Spec::new("title seed"), ThreadId::new(), handler);
    let result = timeout(
        DEADLINE,
        provider.answer_isolated_prompt(IsolatedPrompt {
            thread: seed.thread,
            prompt: "Create a concise title for this software-engineering conversation.".to_owned(),
            limit: meridian_provider::OutputLimit::Line,
        }),
    )
    .await
    .expect("codex title generation timed out")
    .expect("codex title generation failed");
    assert_eq!(
        result,
        Some(
            "codex title [approval=never sandbox=readOnly effort=low ephemeral thread=thr-1]"
                .to_owned()
        )
    );
}
