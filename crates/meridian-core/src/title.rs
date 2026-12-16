//! deterministic preparation for thread titles.
//!
//! Title generation is a background task. These helpers bound its input,
//! decide the rare checkpoints worth a model call, and clean every candidate
//! before it can reach the event log.

use crate::domain::{MessageRole, ThreadState};
use crate::ids::RunId;

pub const THREAD_TITLE_LIMIT: usize = 56;
const ARC_ITEM_CHARS: usize = 160;
const RECENT_ITEM_CHARS: usize = 700;
const CONTEXT_CHARS: usize = 6_000;

/// First line of text, trimmed to a sidebar-friendly title.
pub fn derive_title(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("New thread");
    let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() <= THREAD_TITLE_LIMIT {
        return words;
    }
    let mut title = String::new();
    for word in words.split(' ') {
        if title.chars().count() + word.chars().count() + 1 > THREAD_TITLE_LIMIT - 1 {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    if title.is_empty() {
        title = crate::text::prefix(&words, THREAD_TITLE_LIMIT - 1).to_owned();
    }
    title.push('…');
    title
}

/// The placeholder the desktop client would have made for this message.
pub fn derived_initial_title(text: &str, first_attachment: Option<&str>) -> String {
    if text.is_empty() {
        derive_title(first_attachment.unwrap_or_default())
    } else {
        derive_title(text)
    }
}

/// Whether a thread saved before title provenance existed still carries the
/// automatic placeholder rather than a name a user chose.
pub fn legacy_title_is_automatic(state: &ThreadState) -> bool {
    let Some(thread) = &state.thread else {
        return false;
    };
    let Some(first) = state
        .messages
        .iter()
        .find(|message| message.role == MessageRole::User)
    else {
        return false;
    };
    thread.title
        == derived_initial_title(
            &first.text,
            first.attachments.first().map(|file| file.name.as_str()),
        )
}

/// Whether a generated result for `revision` may still be applied. This is
/// evaluated both before an expensive provider call and inside the serialized
/// command decision. Only the newest scheduled revision remains due, which
/// closes the manual-rename and overlapping-job races.
pub fn title_generation_due(state: &ThreadState, revision: u32) -> bool {
    let Some(thread) = &state.thread else {
        return false;
    };
    if thread.archived_at.is_some()
        || thread.title_state.origin == crate::domain::ThreadTitleOrigin::Manual
        || revision <= thread.title_state.generated_revision
        || revision != thread.title_state.scheduled_revision
    {
        return false;
    }
    thread.title_state.origin != crate::domain::ThreadTitleOrigin::Legacy
        || legacy_title_is_automatic(state)
}

/// Completed user-triggered turns, counting the turn that is settling now.
pub fn completed_user_turns(state: &ThreadState, settling: &RunId) -> u32 {
    state
        .runs
        .iter()
        .filter(|run| {
            run.trigger_message_id.is_some()
                && (run.status == crate::domain::RunStatus::Completed || run.id == *settling)
        })
        .count()
        .min(u32::MAX as usize) as u32
}

/// Title checkpoints: with the first turn, again once the conversation has
/// settled at turn three, then at doubling intervals. The logarithmic schedule
/// keeps renames responsive early without a recurring per-turn model cost.
pub fn title_checkpoint(turns: u32) -> bool {
    turns == 1 || (turns >= 3 && turns.is_multiple_of(3) && (turns / 3).is_power_of_two())
}

/// Whether any checkpoint was crossed since `previous`. Steered turns can add
/// several completed user inputs before their target finishes, so testing only
/// the final revision would skip the first title altogether.
pub fn title_checkpoint_crossed(previous: u32, current: u32) -> bool {
    (previous.saturating_add(1)..=current).any(title_checkpoint)
}

/// Cleans a model-produced candidate. The model is untrusted input here:
/// markdown, JSON wrappers, control characters, extra lines and excess length
/// never reach the projection.
pub fn clean_generated_title(raw: &str) -> Option<String> {
    let mut line = raw
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?
        .to_owned();
    if let Some(rest) = line
        .strip_prefix('{')
        .and_then(|_| serde_json::from_str::<serde_json::Value>(&line).ok())
        .and_then(|value| value.get("title")?.as_str().map(str::to_owned))
    {
        line = rest;
    }
    line = line
        .trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | '*' | '_' | '#'))
        .trim()
        .to_owned();
    for prefix in ["title:", "chat title:", "conversation title:"] {
        // The length can fall inside a character, which then is no label.
        if let Some((label, rest)) = line.split_at_checked(prefix.len())
            && !rest.is_empty()
            && label.eq_ignore_ascii_case(prefix)
        {
            line = rest.trim().to_owned();
            break;
        }
    }
    let line = line
        .trim_matches(|ch| matches!(ch, '"' | '\'' | '`' | '*' | '_' | '#'))
        .trim_end_matches(['.', '。'])
        .trim();
    let mut cleaned = String::new();
    let mut whitespace = false;
    for ch in line.chars() {
        if ch.is_control() || ch == '\\' {
            continue;
        }
        if ch.is_whitespace() {
            whitespace = !cleaned.is_empty();
            continue;
        }
        if whitespace {
            cleaned.push(' ');
            whitespace = false;
        }
        cleaned.push(ch);
    }
    let cleaned = cleaned.trim().to_owned();
    if cleaned.chars().count() < 2 || contains_secret_like_token(&cleaned) {
        return None;
    }
    Some(if cleaned.chars().count() <= THREAD_TITLE_LIMIT {
        cleaned
    } else {
        truncate_words(&cleaned, THREAD_TITLE_LIMIT)
    })
}

fn truncate_words(text: &str, limit: usize) -> String {
    let mut title = String::new();
    for word in text.split_whitespace() {
        let next = title.chars().count() + word.chars().count() + usize::from(!title.is_empty());
        if next > limit {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    if title.is_empty() {
        title = crate::text::prefix(text, limit).to_owned();
    }
    title
}

/// Text plus attachment names. Attachment-only prompts otherwise produce an
/// empty context even though their file names often carry the user's intent.
fn contextual_text(message: &crate::domain::Message) -> String {
    let mut parts = Vec::new();
    if !message.text.trim().is_empty() {
        parts.push(message.text.trim().to_owned());
    }
    for attachment in message.attachments.iter().take(4) {
        parts.push(format!("[attachment: {}]", attachment.name));
    }
    parts.join(" ")
}

/// A bounded transcript for title generation. The user-request arc covers
/// topic changes across the whole thread; recent assistant context disambiguates
/// what the current objective means. Long histories are represented by their
/// first and latest requests rather than silently dropping the ending.
pub fn title_context(state: &ThreadState) -> String {
    let messages = state
        .messages
        .iter()
        .filter(|message| {
            if contextual_text(message).is_empty() {
                return false;
            }
            match message.role {
                MessageRole::Assistant => true,
                MessageRole::User => message
                    .run_id
                    .as_ref()
                    .and_then(|run_id| state.runs.iter().find(|run| run.id == *run_id))
                    .is_some_and(|run| {
                        !matches!(
                            run.status,
                            crate::domain::RunStatus::Queued
                                | crate::domain::RunStatus::Preparing
                                | crate::domain::RunStatus::Steering
                        )
                    }),
                _ => false,
            }
        })
        .collect::<Vec<_>>();
    let users = messages
        .iter()
        .filter(|message| message.role == MessageRole::User)
        .copied()
        .collect::<Vec<_>>();
    let mut context = String::new();
    if let Some(first) = users.first() {
        context.push_str("First user request:\n");
        context.push_str(&excerpt(&contextual_text(first), RECENT_ITEM_CHARS));
        context.push_str("\n\nUser request arc:\n");
        let indexes: Box<dyn Iterator<Item = usize>> = if users.len() <= 12 {
            Box::new(0..users.len())
        } else {
            Box::new((0..3).chain(users.len() - 9..users.len()))
        };
        let mut shown = 0;
        for (position, index) in indexes.enumerate() {
            if users.len() > 12 && position == 3 {
                context.push_str(&format!(
                    "- … {} earlier requests omitted …\n",
                    users.len() - 12
                ));
            }
            shown += 1;
            context.push_str(&format!(
                "{}. {}\n",
                index + 1,
                one_line(&contextual_text(users[index]), ARC_ITEM_CHARS)
            ));
        }
        debug_assert!(shown > 0);
    }
    if !messages.is_empty() {
        context.push_str("\nRecent conversation:\n");
        let start = messages.len().saturating_sub(6);
        for message in &messages[start..] {
            let role = match message.role {
                MessageRole::User => "User",
                MessageRole::Assistant => "Assistant",
                _ => continue,
            };
            context.push_str(role);
            context.push_str(": ");
            context.push_str(&one_line(&contextual_text(message), RECENT_ITEM_CHARS));
            context.push('\n');
        }
    }
    truncate_chars(&context, CONTEXT_CHARS)
}

pub fn title_prompt(context: &str) -> String {
    format!(
        "Create a concise title for this software-engineering conversation.\n\
         Rules:\n\
         - Use 3 to 7 words and at most {THREAD_TITLE_LIMIT} characters.\n\
         - Represent the main objective across the whole conversation. If the topic changed, use the current objective.\n\
         - Use the user's language.\n\
         - Do not use tools, read files, quote the text, use markdown or emoji, or end with a period.\n\
         - Never include passwords, tokens, keys, or other secrets.\n\
         - Reply with only the title.\n\n\
         Conversation context:\n{context}"
    )
}

fn excerpt(text: &str, limit: usize) -> String {
    truncate_chars(&scrub_secret_like_text(text), limit)
}

/// Removes common credential shapes before conversation text is sent to a
/// title model. This is deliberately conservative: losing an identifier from
/// the title prompt is cheap compared with persisting a secret in a sidebar.
fn scrub_secret_like_text(text: &str) -> String {
    let mut scrubbed: Vec<String> = Vec::new();
    let mut redact_next = false;
    for word in text.split_whitespace() {
        if redact_next {
            scrubbed.push("[redacted]".to_owned());
            redact_next = false;
            continue;
        }
        let lower = word
            .trim_matches(|ch: char| "\"'`.,;()[]{}".contains(ch))
            .to_ascii_lowercase();
        let key = lower
            .split(['=', ':'])
            .next()
            .unwrap_or("")
            .trim_matches(|ch: char| ch == '-' || ch == '_');
        let keyed_secret = matches!(
            key,
            "password"
                | "passwd"
                | "secret"
                | "token"
                | "apikey"
                | "api-key"
                | "api_key"
                | "authorization"
                | "auth"
                | "credential"
                | "credentials"
                | "private-key"
                | "private_key"
                | "access-key"
                | "access_key"
        );
        if keyed_secret && lower.contains(['=', ':']) {
            scrubbed.push("[redacted]".to_owned());
            redact_next = lower.ends_with('=') || lower.ends_with(':');
        } else if keyed_secret {
            scrubbed.push(key.to_owned());
            redact_next = true;
        } else if secret_shaped_word(word) {
            scrubbed.push("[redacted]".to_owned());
        } else {
            scrubbed.push(word.to_owned());
        }
    }
    scrubbed.join(" ")
}

fn contains_secret_like_token(text: &str) -> bool {
    text.split_whitespace().any(secret_shaped_word)
}

fn secret_shaped_word(word: &str) -> bool {
    let word = word.trim_matches(|ch: char| "\"'`.,;()[]{}".contains(ch));
    let lower = word.to_ascii_lowercase();
    if ["sk-", "xox", "ghp_", "github_pat_", "akia", "eyj"]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        && word.len() >= 16
    {
        return true;
    }
    if word.len() < 32 {
        return false;
    }
    let mut lower_case = false;
    let mut upper_case = false;
    let mut digit = false;
    let mut symbol = false;
    for ch in word.chars() {
        lower_case |= ch.is_ascii_lowercase();
        upper_case |= ch.is_ascii_uppercase();
        digit |= ch.is_ascii_digit();
        symbol |= ch.is_ascii_punctuation();
    }
    [lower_case, upper_case, digit, symbol]
        .into_iter()
        .filter(|present| *present)
        .count()
        >= 3
}

fn one_line(text: &str, limit: usize) -> String {
    excerpt(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        limit,
    )
}

fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut truncated = crate::text::prefix(text, limit.saturating_sub(1)).to_owned();
    truncated.push('…');
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A label is matched by bytes, and its length falls inside a character
    /// of most titles that are not English.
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
        state.thread.as_mut().unwrap().title_state.origin =
            crate::domain::ThreadTitleOrigin::Manual;
        assert!(!title_generation_due(&state, 3));
        state.thread.as_mut().unwrap().title_state.origin =
            crate::domain::ThreadTitleOrigin::Automatic;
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
}
