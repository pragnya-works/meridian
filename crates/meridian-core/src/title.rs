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
        title = words.chars().take(THREAD_TITLE_LIMIT - 1).collect();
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

/// Title checkpoints: after the first answer, again once the conversation has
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
        if line.len() > prefix.len() && line[..prefix.len()].eq_ignore_ascii_case(prefix) {
            line = line[prefix.len()..].trim().to_owned();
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
        title = text.chars().take(limit).collect();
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
    let mut truncated: String = text.chars().take(limit.saturating_sub(1)).collect();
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
        assert_eq!(clean_generated_title("sk-1234567890abcdefghijklmnop"), None);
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

    #[test]
    fn title_context_redacts_common_secret_shapes() {
        assert_eq!(
            scrub_secret_like_text("token secret password: hunter2 sk-1234567890abcdefghijklmnop"),
            "token [redacted] [redacted] [redacted] [redacted]"
        );
    }
}
