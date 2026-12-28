mod sanitize;
#[cfg(test)]
mod tests;

use crate::domain::{MessageRole, Run, RunStatus, ThreadState};
use crate::ids::RunId;
pub use sanitize::clean_generated_title;
use sanitize::{contextual_text, excerpt, one_line, truncate_chars};

pub const THREAD_TITLE_LIMIT: usize = 56;
const ARC_ITEM_CHARS: usize = 160;
const RECENT_ITEM_CHARS: usize = 700;
const CONTEXT_CHARS: usize = 6_000;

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

pub fn derived_initial_title(text: &str, first_attachment: Option<&str>) -> String {
    if text.is_empty() {
        derive_title(first_attachment.unwrap_or_default())
    } else {
        derive_title(text)
    }
}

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

pub fn completed_user_turns(state: &ThreadState, settling: &RunId) -> u32 {
    completed(&state.runs, Some(settling))
}

pub(crate) fn completed_turns<'a>(runs: impl IntoIterator<Item = &'a Run>) -> u32 {
    completed(runs, None)
}

fn completed<'a>(runs: impl IntoIterator<Item = &'a Run>, settling: Option<&RunId>) -> u32 {
    runs.into_iter()
        .filter(|run| {
            run.trigger_message_id.is_some()
                && (run.status == RunStatus::Completed || Some(&run.id) == settling)
        })
        .count()
        .min(u32::MAX as usize) as u32
}

pub fn title_checkpoint(turns: u32) -> bool {
    turns == 1 || (turns >= 3 && turns.is_multiple_of(3) && (turns / 3).is_power_of_two())
}

pub fn title_checkpoint_crossed(previous: u32, current: u32) -> bool {
    (previous.saturating_add(1)..=current).any(title_checkpoint)
}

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
                            RunStatus::Queued | RunStatus::Preparing | RunStatus::Steering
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
