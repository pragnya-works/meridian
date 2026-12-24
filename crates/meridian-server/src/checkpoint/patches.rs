use super::join_relative;
use std::path::Path;

pub(super) fn join_patches(patches: impl IntoIterator<Item = String>) -> String {
    patches
        .into_iter()
        .filter(|patch| !patch.trim().is_empty())
        .map(|patch| patch.trim_end_matches('\n').to_owned())
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn prefix_diff(diff: &str, prefix: &str) -> String {
    let side = |line: &str, marker: &str, side: &str| {
        let quoted = format!("{marker}\"{side}");
        if let Some(path) = line.strip_prefix(quoted.as_str()) {
            return Some(format!("{quoted}{}", join_relative(prefix, path)));
        }
        line.strip_prefix(format!("{marker}{side}").as_str())
            .map(|path| format!("{marker}{side}{}", join_relative(prefix, path)))
    };
    let mut header = false;
    diff.lines()
        .map(|line| {
            if let Some(rest) = line.strip_prefix("diff --git ") {
                header = true;
                let half = rest.len().saturating_sub(1) / 2;
                if let (Some(left), Some(right)) = (rest.get(..half), rest.get(half + 1..))
                    && rest.as_bytes().get(half) == Some(&b' ')
                {
                    let left = side(left, "", "a/").unwrap_or_else(|| left.to_owned());
                    let right = side(right, "", "b/").unwrap_or_else(|| right.to_owned());
                    return format!("diff --git {left} {right}");
                }
                return line.to_owned();
            }
            if line.starts_with("@@") {
                header = false;
            }
            if header
                && let Some(line) = side(line, "--- ", "a/").or_else(|| side(line, "+++ ", "b/"))
            {
                return line;
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(super) fn display_path(path: &Path) -> String {
    path.components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
