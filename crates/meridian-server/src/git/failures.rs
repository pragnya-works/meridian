use meridian_core::git::{GitFailure, GitFailureKind};

pub(super) fn same_message(committed: &str, message: &str) -> bool {
    let normalize = |text: &str| {
        text.lines()
            .map(str::trim_end)
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    };
    normalize(committed) == normalize(message)
}

pub(super) fn strip_credentials(url: &str) -> String {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://")
        && let Some((authority, path)) = rest.split_once('/').or(Some((rest, "")))
        && let Some((_, host)) = authority.rsplit_once('@')
        && scheme.starts_with("http")
    {
        return if path.is_empty() {
            format!("{scheme}://{host}")
        } else {
            format!("{scheme}://{host}/{path}")
        };
    }
    url.to_owned()
}

pub(super) fn classify_commit_failure(detail: &str) -> GitFailure {
    let lower = detail.to_lowercase();
    let kind = if lower.contains("nothing to commit") || lower.contains("no changes added") {
        GitFailureKind::NothingToCommit
    } else if lower.contains("please tell me who you are")
        || lower.contains("author identity unknown")
        || lower.contains("unable to auto-detect email")
    {
        GitFailureKind::IdentityMissing
    } else {
        GitFailureKind::CommitRejected
    };
    let message = match kind {
        GitFailureKind::IdentityMissing => {
            "Git needs your name and email. Set user.name and user.email, then commit again."
                .to_owned()
        }
        _ => failure_text(detail, "Git refused the commit."),
    };
    GitFailure::new(kind, message)
}

pub(super) fn classify_push_failure(detail: &str) -> GitFailure {
    let lower = detail.to_lowercase();
    let kind = if lower.contains("[rejected]")
        || lower.contains("non-fast-forward")
        || lower.contains("fetch first")
    {
        GitFailureKind::Diverged
    } else if lower.contains("authentication failed")
        || lower.contains("could not read username")
        || lower.contains("could not read password")
        || lower.contains("terminal prompts disabled")
        || lower.contains("permission denied")
        || lower.contains("invalid username or password")
        || lower.contains("403")
    {
        GitFailureKind::AuthRequired
    } else if lower.contains("[remote rejected]") || lower.contains("pre-push hook") {
        GitFailureKind::PushRejected
    } else if lower.contains("does not appear to be a git repository")
        || lower.contains("no such remote")
    {
        GitFailureKind::NoRemote
    } else if lower.contains("could not resolve host")
        || lower.contains("connection refused")
        || lower.contains("connection timed out")
        || lower.contains("network is unreachable")
        || lower.contains("unable to access")
    {
        GitFailureKind::Network
    } else {
        GitFailureKind::PushRejected
    };
    let message = match kind {
        GitFailureKind::Diverged => "The remote branch has commits this branch doesn’t. \
             Pull or rebase onto it, then push again."
            .to_owned(),
        GitFailureKind::AuthRequired => "Git couldn’t sign in to the remote. \
             Check your credentials or SSH key, then push again."
            .to_owned(),
        _ => failure_text(detail, "The remote refused the push."),
    };
    GitFailure::new(kind, message)
}

pub(super) fn failure_text(detail: &str, fallback: &str) -> String {
    let text = detail
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("hint:"))
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() {
        return fallback.to_owned();
    }
    let cut = text.floor_char_boundary(2000);
    text[..cut].to_owned()
}
