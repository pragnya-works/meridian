use super::THREAD_TITLE_LIMIT;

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

pub(super) fn truncate_words(text: &str, limit: usize) -> String {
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

pub(super) fn contextual_text(message: &crate::domain::Message) -> String {
    let mut parts = Vec::new();
    if !message.text.trim().is_empty() {
        parts.push(message.text.trim().to_owned());
    }
    for attachment in message.attachments.iter().take(4) {
        parts.push(format!("[attachment: {}]", attachment.name));
    }
    parts.join(" ")
}

pub(super) fn excerpt(text: &str, limit: usize) -> String {
    truncate_chars(&scrub_secret_like_text(text), limit)
}

pub(super) fn scrub_secret_like_text(text: &str) -> String {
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

pub(super) fn secret_shaped_word(word: &str) -> bool {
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

pub(super) fn one_line(text: &str, limit: usize) -> String {
    excerpt(
        &text.split_whitespace().collect::<Vec<_>>().join(" "),
        limit,
    )
}

pub(super) fn truncate_chars(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut truncated = crate::text::prefix(text, limit.saturating_sub(1)).to_owned();
    truncated.push('…');
    truncated
}
