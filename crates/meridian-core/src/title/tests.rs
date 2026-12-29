use super::sanitize::{
    clean_generated_title, contextual_text, excerpt, one_line, scrub_secret_like_text,
    secret_shaped_word, truncate_chars, truncate_words,
};
use super::{
    THREAD_TITLE_LIMIT, completed_user_turns, derive_title, title_checkpoint,
    title_checkpoint_crossed, title_context, title_generation_due, title_prompt,
};
use crate::domain::MessageRole;
#[test]
fn checkpoints_are_early_then_exponential() {
    let due = (1..=49)
        .filter(|turn| title_checkpoint(*turn))
        .collect::<Vec<_>>();
    assert_eq!(due, vec![1, 3, 6, 12, 24, 48]);
    assert!(title_checkpoint_crossed(0, 4));
    assert!(title_checkpoint_crossed(1, 4));
    assert!(!title_checkpoint_crossed(3, 5));
}

#[test]
fn generated_titles_are_plain_single_lines() {
    assert_eq!(
        clean_generated_title("  \"Title: Fix OAuth callback regression.\"\nignored"),
        Some("Fix OAuth callback regression".to_owned())
    );
    assert_eq!(
        clean_generated_title("{\"title\":\"Refactor store projections\"}"),
        Some("Refactor store projections".to_owned())
    );
    assert_eq!(clean_generated_title(" \n"), None);
    // rust-doctor: allow(rust_doctor::repo::hardcoded_credential) -- documented fake input proving generated titles never retain credential-shaped text.
    assert_eq!(clean_generated_title("sk-1234567890abcdefghijklmnop"), None);
}

#[test]
fn generated_titles_in_any_script_are_kept_whole() {
    for title in [
        "日本語のタイトルを付ける",
        "Исправить вход через OAuth",
        "Corrigé la régression",
        "abcde🚀 launch the rocket",
        "abcdefghij🚀 launch the rocket",
        "abcdefghijklmnopqr🚀 launch",
    ] {
        assert_eq!(clean_generated_title(title).as_deref(), Some(title));
        for label in ["Title:", "CHAT TITLE: ", "conversation title:"] {
            assert_eq!(
                clean_generated_title(&format!("{label}{title}")).as_deref(),
                Some(title)
            );
        }
    }
}

fn thread(title: &str) -> crate::domain::Thread {
    let now = chrono::Utc::now();
    crate::domain::Thread {
        id: crate::ids::ThreadId::new(),
        project_id: crate::ids::ProjectId::new(),
        title: title.to_owned(),
        title_state: crate::domain::ThreadTitleState::default(),
        model_selection: crate::domain::ModelSelection {
            provider_instance_id: "test".to_owned(),
            model: None,
            options: Default::default(),
        },
        runtime_mode: crate::domain::RuntimeMode::FullAccess,
        interaction_mode: crate::domain::InteractionMode::Default,
        branch: None,
        worktree_path: None,
        worktree_isolation: false,
        queue_paused: false,
        created_at: now,
        updated_at: now,
        archived_at: None,
        settled_at: None,
        context_usage: None,
        last_provider_instance_id: None,
        agent_session: None,
        forked_from: None,
        rewind: None,
    }
}

fn run(
    thread_id: crate::ids::ThreadId,
    status: crate::domain::RunStatus,
    triggered: bool,
) -> crate::domain::Run {
    crate::domain::Run {
        id: crate::ids::RunId::new(),
        thread_id,
        ordinal: 1,
        status,
        trigger_message_id: triggered.then(crate::ids::MessageId::new),
        root_node_id: None,
        created_at: chrono::Utc::now(),
        started_at: None,
        completed_at: None,
        error: None,
        metadata: Default::default(),
    }
}

#[test]
fn derived_titles_use_the_first_line_and_exact_word_boundaries() {
    assert_eq!(
        derive_title(
            "
  	"
        ),
        "New thread"
    );
    assert_eq!(
        derive_title(
            "  Fix   the
next line"
        ),
        "Fix the"
    );
    let exact = "a".repeat(THREAD_TITLE_LIMIT);
    assert_eq!(derive_title(&exact), exact);
    let long_words = format!("{} {}", "a".repeat(30), "b".repeat(30));
    assert_eq!(derive_title(&long_words), format!("{}…", "a".repeat(30)));
    assert_eq!(
        derive_title(&"x".repeat(90)).chars().count(),
        THREAD_TITLE_LIMIT
    );
}

#[test]
fn generated_titles_cut_at_word_boundaries_without_an_ellipsis() {
    let input = format!("{} {}", "a".repeat(30), "b".repeat(30));
    assert_eq!(clean_generated_title(&input), Some("a".repeat(30)));
    let exact = "a".repeat(THREAD_TITLE_LIMIT);
    assert_eq!(clean_generated_title(&exact), Some(exact));
    assert_eq!(clean_generated_title("x"), None);
}

#[test]
fn title_generation_is_due_only_for_the_newest_scheduled_automatic_revision() {
    let mut state = crate::domain::ThreadState {
        thread: Some(thread("Investigate login regression")),
        ..Default::default()
    };
    state.thread.as_mut().unwrap().title_state = crate::domain::ThreadTitleState {
        origin: crate::domain::ThreadTitleOrigin::Automatic,
        scheduled_revision: 3,
        generated_revision: 1,
    };
    assert!(title_generation_due(&state, 3));
    assert!(!title_generation_due(&state, 2));
    assert!(!title_generation_due(&state, 4));
    state
        .thread
        .as_mut()
        .unwrap()
        .title_state
        .generated_revision = 3;
    assert!(!title_generation_due(&state, 3));
    state
        .thread
        .as_mut()
        .unwrap()
        .title_state
        .generated_revision = 1;
    state.thread.as_mut().unwrap().title_state.origin = crate::domain::ThreadTitleOrigin::Manual;
    assert!(!title_generation_due(&state, 3));
    state.thread.as_mut().unwrap().title_state.origin = crate::domain::ThreadTitleOrigin::Automatic;
    state.thread.as_mut().unwrap().archived_at = Some(chrono::Utc::now());
    assert!(!title_generation_due(&state, 3));
    assert!(!title_generation_due(
        &crate::domain::ThreadState::default(),
        1
    ));
}

#[test]
fn completed_user_turns_count_triggered_completed_runs_and_the_settling_run() {
    let thread_id = crate::ids::ThreadId::new();
    let settling = run(thread_id.clone(), crate::domain::RunStatus::Running, true);
    let settling_id = settling.id.clone();
    let state = crate::domain::ThreadState {
        runs: vec![
            run(thread_id.clone(), crate::domain::RunStatus::Completed, true),
            run(thread_id.clone(), crate::domain::RunStatus::Completed, true),
            run(
                thread_id.clone(),
                crate::domain::RunStatus::Completed,
                false,
            ),
            run(thread_id.clone(), crate::domain::RunStatus::Failed, true),
            settling,
        ],
        ..Default::default()
    };
    assert_eq!(completed_user_turns(&state, &settling_id), 3);
}

#[test]
fn attachment_names_contribute_to_title_context() {
    let now = chrono::Utc::now();
    let message = crate::domain::Message {
        id: crate::ids::MessageId::new(),
        thread_id: crate::ids::ThreadId::new(),
        run_id: None,
        role: MessageRole::User,
        text: String::new(),
        attachments: vec![crate::domain::Attachment {
            name: "oauth-reproduction.zip".to_owned(),
            media_type: "application/zip".to_owned(),
            size: 12,
            sha256: "fixture".to_owned(),
        }],
        status: crate::domain::MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    };
    assert_eq!(
        contextual_text(&message),
        "[attachment: oauth-reproduction.zip]"
    );
}

fn message(
    thread_id: &crate::ids::ThreadId,
    role: MessageRole,
    text: &str,
    run_id: Option<crate::ids::RunId>,
) -> crate::domain::Message {
    let now = chrono::Utc::now();
    crate::domain::Message {
        id: crate::ids::MessageId::new(),
        thread_id: thread_id.clone(),
        run_id,
        role,
        text: text.to_owned(),
        attachments: vec![],
        status: crate::domain::MessageStatus::Completed,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn title_context_includes_settled_user_turns_and_assistant_context_only() {
    let thread_id = crate::ids::ThreadId::new();
    let settled_run = run(thread_id.clone(), crate::domain::RunStatus::Completed, true);
    let settled_id = settled_run.id.clone();
    let active_run = run(thread_id.clone(), crate::domain::RunStatus::Queued, true);
    let active_id = active_run.id.clone();
    let state = crate::domain::ThreadState {
        messages: vec![
            message(
                &thread_id,
                MessageRole::User,
                "settled request",
                Some(settled_id),
            ),
            message(&thread_id, MessageRole::Assistant, "assistant answer", None),
            message(
                &thread_id,
                MessageRole::User,
                "active request",
                Some(active_id),
            ),
            message(&thread_id, MessageRole::System, "system note", None),
            message(&thread_id, MessageRole::User, "unlinked request", None),
        ],
        runs: vec![settled_run, active_run],
        ..Default::default()
    };
    let context = title_context(&state);
    assert!(context.contains(
        "First user request:
settled request"
    ));
    assert!(context.contains("1. settled request"));
    assert!(context.contains("User: settled request"));
    assert!(context.contains("Assistant: assistant answer"));
    assert!(!context.contains("active request"));
    assert!(!context.contains("system note"));
    assert!(!context.contains("unlinked request"));
}

#[test]
fn long_title_contexts_keep_the_first_three_and_last_nine_requests() {
    let thread_id = crate::ids::ThreadId::new();
    let mut state = crate::domain::ThreadState::default();
    for index in 0..13 {
        let run = run(thread_id.clone(), crate::domain::RunStatus::Completed, true);
        let run_id = run.id.clone();
        state.runs.push(run);
        state.messages.push(message(
            &thread_id,
            MessageRole::User,
            &format!("request-{index}"),
            Some(run_id),
        ));
    }
    let context = title_context(&state);
    assert!(context.contains("1. request-0"));
    assert!(context.contains("3. request-2"));
    assert!(!context.contains(
        "request-3
"
    ));
    assert_eq!(
        context
            .matches("- … 1 earlier requests omitted …\n")
            .count(),
        1
    );
    assert!(context.contains("5. request-4"));
    assert!(context.contains("13. request-12"));
}

#[test]
fn title_prompt_and_text_helpers_preserve_bounded_content() {
    let prompt = title_prompt("conversation body");
    assert!(prompt.starts_with("Create a concise title"));
    assert!(prompt.contains("Never include passwords, tokens, keys, or other secrets."));
    assert!(prompt.ends_with(
        "Conversation context:
conversation body"
    ));

    assert_eq!(
        one_line(
            "  alpha
 beta	 gamma  ",
            100
        ),
        "alpha beta gamma"
    );
    assert_eq!(excerpt("abcdef", 4), "abc…");
    assert_eq!(truncate_chars("abc", 3), "abc");
    assert_eq!(truncate_chars("abcdef", 4), "abc…");
    assert_eq!(truncate_chars("éééé", 3), "éé…");
}

#[test]
fn secret_detection_uses_prefix_length_and_character_class_boundaries() {
    assert!(secret_shaped_word("sk-1234567890abcdef"));
    assert!(!secret_shaped_word("sk-short"));
    assert!(secret_shaped_word("aA1aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(secret_shaped_word("a1!aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(!secret_shaped_word("aa11aaaaaaaaaaaaaaaaaaaaaaaaaaaaa"));
    assert!(!secret_shaped_word("short"));
}

#[test]
fn long_contexts_omit_nothing_at_the_twelve_request_boundary() {
    let thread_id = crate::ids::ThreadId::new();
    let mut state = crate::domain::ThreadState::default();
    for index in 0..12 {
        let run = run(thread_id.clone(), crate::domain::RunStatus::Completed, true);
        let run_id = run.id.clone();
        state.runs.push(run);
        state.messages.push(message(
            &thread_id,
            MessageRole::User,
            &format!("request-{index}"),
            Some(run_id),
        ));
    }
    let context = title_context(&state);
    assert!(!context.contains("earlier requests omitted"));
    assert!(context.contains("12. request-11"));
}

#[test]
fn derived_titles_hit_the_exact_word_boundary_before_cutting() {
    let first = "a".repeat(27);
    let accepted_second = "b".repeat(27);
    let rejected_second = "b".repeat(28);
    let extra = "c".repeat(10);
    assert_eq!(
        derive_title(&format!("{first} {accepted_second} {extra}")),
        format!("{first} {accepted_second}…")
    );
    assert_eq!(
        derive_title(&format!("{first} {rejected_second} {extra}")),
        format!("{first}…")
    );
}

#[test]
fn truncate_words_uses_the_space_in_word_boundary_arithmetic() {
    assert_eq!(truncate_words("aaaa bbbb", 9), "aaaa bbbb");
    assert_eq!(truncate_words("aaaa bbbb", 8), "aaaa");
    assert_eq!(truncate_words("aaaaaaaaaa", 4), "aaaa");
}

#[test]
fn generated_title_cleaning_hits_prefix_control_and_length_boundaries() {
    assert_eq!(clean_generated_title("ab"), Some("ab".to_owned()));
    assert_eq!(clean_generated_title("title:"), Some("title:".to_owned()));
    assert_eq!(clean_generated_title("a\\b\u{7}c"), Some("abc".to_owned()));
}

#[test]
fn title_context_redacts_common_secret_shapes() {
    assert_eq!(
        scrub_secret_like_text("token secret password: hunter2 sk-1234567890abcdefghijklmnop"),
        "token [redacted] [redacted] [redacted] [redacted]"
    );
    assert_eq!(
        scrub_secret_like_text("password=hunter2 authorization: bearer ordinary"),
        "[redacted] [redacted] [redacted] ordinary"
    );
    assert_eq!(
        scrub_secret_like_text("--token-- hunter2 ordinary"),
        "token [redacted] ordinary"
    );
}
