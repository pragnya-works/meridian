//! Where a thread's agent worked, read from what its tool calls were asked to
//! do. Output is never read: `git worktree list` names every worktree without
//! anyone having worked there.

use meridian_core::domain::{TurnItem, TurnItemStatus};
use meridian_core::ids::RunId;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// The folders an agent worked in and the commands it ran.
#[derive(Clone, Debug, Default)]
pub struct Evidence {
    folders: Vec<PathBuf>,
    commands: Vec<String>,
}

impl Evidence {
    /// Everything the thread's agent has done so far.
    pub fn of_thread(items: &[TurnItem], root: &Path) -> Self {
        Self::collect(items.iter(), root)
    }

    /// What the agent did in one turn. An agent whose shell keeps its folder
    /// between commands may not say where it is, so a turn with such a
    /// command also counts where the thread worked before.
    pub fn of_turn(items: &[TurnItem], run: &RunId, root: &Path) -> Self {
        let turn = || {
            items
                .iter()
                .filter(|item| item.run_id.as_ref() == Some(run))
        };
        let unstated = turn()
            .filter(|item| item.status != TurnItemStatus::Cancelled)
            .filter_map(|item| item.payload.as_ref())
            .any(|payload| is_command(payload) && stated_folder(payload).is_none());
        if unstated {
            Self::of_thread(items, root)
        } else {
            Self::collect(turn(), root)
        }
    }

    fn collect<'a>(items: impl Iterator<Item = &'a TurnItem>, root: &Path) -> Self {
        let mut evidence = Self::default();
        for item in items {
            // A declined call never ran. A failed one may have done part.
            if item.status == TurnItemStatus::Cancelled {
                continue;
            }
            let Some(payload) = &item.payload else {
                continue;
            };
            for folder in command_folders(payload, root)
                .into_iter()
                .chain(edited_folders(payload, root))
            {
                if !evidence.folders.contains(&folder) {
                    evidence.folders.push(folder);
                }
            }
            if is_command(payload) {
                evidence.commands.extend(command_text(payload));
            }
        }
        evidence
    }

    pub(super) fn folders(&self) -> &[PathBuf] {
        &self.folders
    }

    pub(super) fn worked_in(&self, repository: &Path) -> bool {
        self.folders
            .iter()
            .any(|folder| same_spelling(folder).starts_with(same_spelling(repository)))
    }

    /// Whether a command names `repository`, as `git worktree add ../fix` or
    /// `sed -i … /tmp/fix/a.rs` do without working in it.
    pub(super) fn names(&self, repository: &Path, root: &Path) -> bool {
        let repository = same_spelling(repository);
        let mut spellings = vec![repository.to_string_lossy().into_owned()];
        if let Some(home) = std::env::home_dir()
            && let Ok(below) = repository.strip_prefix(same_spelling(&home))
        {
            spellings.push(format!("~/{}", below.display()));
            spellings.push(format!("$HOME/{}", below.display()));
        }
        if let Some(parent) = same_spelling(root).parent()
            && let Ok(beside) = repository.strip_prefix(parent)
        {
            spellings.push(format!("../{}", beside.display()));
        }
        self.commands.iter().any(|command| {
            spellings
                .iter()
                .any(|spelling| contains_path(command, spelling))
        })
    }
}

/// macOS reaches `/tmp`, `/var` and `/etc` under `/private` as well, and
/// agents and Git disagree on which to print.
pub fn same_spelling(path: &Path) -> &Path {
    if cfg!(target_os = "macos")
        && ["/private/tmp", "/private/var", "/private/etc"]
            .iter()
            .any(|folder| path.starts_with(folder))
        && let Some(short) = path.to_str().and_then(|path| path.strip_prefix("/private"))
    {
        return Path::new(short);
    }
    path
}

/// The folders a command ran in: the one its agent stated, under whichever
/// name it uses, and those the command changed to.
pub fn command_folders(payload: &Value, root: &Path) -> Vec<PathBuf> {
    if !is_command(payload) {
        return Vec::new();
    }
    let mut folders = Vec::new();
    let mut current = root.to_owned();
    if let Some(stated) = stated_folder(payload).and_then(|folder| resolve(&current, folder)) {
        current.clone_from(&stated);
        folders.push(stated);
    }
    for command in command_text(payload) {
        for (target, stays) in changed_folders(&command) {
            let Some(folder) = resolve(&current, target) else {
                continue;
            };
            if stays {
                current.clone_from(&folder);
            }
            if !folders.contains(&folder) {
                folders.push(folder);
            }
        }
    }
    folders
}

fn is_command(payload: &Value) -> bool {
    payload["kind"] == "execute"
}

/// Codex states the folder on the call; ACP agents in the raw input.
fn stated_folder(payload: &Value) -> Option<&str> {
    let input = &payload["rawInput"];
    [
        &payload["cwd"],
        &input["cwd"],
        &input["workdir"],
        &input["working_directory"],
        &input["workingDirectory"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find(|folder| !folder.is_empty())
}

fn command_text(payload: &Value) -> Vec<String> {
    [&payload["command"], &payload["rawInput"]["command"]]
        .into_iter()
        .filter_map(|command| match command {
            Value::String(text) => Some(text.clone()),
            Value::Array(words) => Some(
                words
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" "),
            ),
            _ => None,
        })
        .collect()
}

/// The folders an edit tool changed files in.
fn edited_folders(payload: &Value, root: &Path) -> Vec<PathBuf> {
    let entries = |value: &'_ Value| value.as_array().cloned().unwrap_or_default();
    let mut paths = Vec::new();
    for change in entries(&payload["changes"]) {
        paths.extend([change["path"].clone(), change["movePath"].clone()]);
    }
    for block in entries(&payload["content"]) {
        if block["type"] == "diff" {
            paths.push(block["path"].clone());
        }
    }
    if matches!(payload["kind"].as_str(), Some("edit" | "delete" | "move")) {
        for location in entries(&payload["locations"]) {
            paths.push(location["path"].clone());
        }
    }
    paths
        .iter()
        .filter_map(Value::as_str)
        .filter_map(|path| resolve(root, path.strip_prefix("file://").unwrap_or(path)))
        .filter_map(|path| path.parent().map(Path::to_owned))
        .collect()
}

/// The targets of `cd` and `git -C` in a command, in order, and whether later
/// commands stay there. Targets only a shell could work out are left out.
fn changed_folders(command: &str) -> Vec<(&str, bool)> {
    let mut found = Vec::new();
    for (marker, stays) in [("cd ", true), ("pushd ", true), ("git -C ", false)] {
        for (at, _) in command.match_indices(marker) {
            let starts_word = command[..at]
                .chars()
                .next_back()
                .is_none_or(|before| !before.is_alphanumeric() && !"-_./".contains(before));
            if !starts_word {
                continue;
            }
            let mut rest = command[at + marker.len()..].trim_start();
            while let Some(after) = ["-- ", "-P ", "-L "]
                .iter()
                .find_map(|option| rest.strip_prefix(option))
            {
                rest = after.trim_start();
            }
            let target = match rest.chars().next() {
                Some(quote @ ('"' | '\'')) => {
                    let inner = &rest[1..];
                    inner.find(quote).map(|end| &inner[..end])
                }
                _ => {
                    let end = rest
                        .find(|c: char| c.is_whitespace() || ";&|)<>'\"`".contains(c))
                        .unwrap_or(rest.len());
                    Some(&rest[..end])
                }
            };
            if let Some(target) = target.filter(|target| !target.is_empty()) {
                found.push((at, target, stays));
            }
        }
    }
    found.sort_by_key(|(at, ..)| *at);
    found
        .into_iter()
        .map(|(_, target, stays)| (target, stays))
        .collect()
}

/// `path` from `folder`, without `.` and `..`. None when it needs a shell.
fn resolve(folder: &Path, path: &str) -> Option<PathBuf> {
    let home = |rest: &str| std::env::home_dir().map(|home| home.join(rest));
    let path = if path == "~" || path == "$HOME" {
        home("")?
    } else if let Some(rest) = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix("$HOME/"))
    {
        home(rest)?
    } else if path.starts_with(['-', '~']) {
        return None;
    } else {
        folder.join(path)
    };
    if path.to_string_lossy().contains(['$', '`', '*']) {
        return None;
    }
    let mut resolved = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                resolved.pop();
            }
            part => resolved.push(part),
        }
    }
    Some(resolved)
}

/// Whether `text` holds `path` as a whole: `/tmp/fix` is not in `/tmp/fixes`.
fn contains_path(text: &str, path: &str) -> bool {
    text.match_indices(path).any(|(at, _)| {
        text[at + path.len()..]
            .chars()
            .next()
            .is_none_or(|next| !next.is_alphanumeric() && !"-_.".contains(next))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Utc;
    use meridian_core::domain::TurnItemKind;
    use meridian_core::ids::{ThreadId, TurnItemId};
    use serde_json::json;

    const ROOT: &str = "/work/app";

    fn item(run: &RunId, status: TurnItemStatus, payload: Value) -> TurnItem {
        TurnItem {
            id: TurnItemId::new(),
            thread_id: ThreadId::new(),
            run_id: Some(run.clone()),
            parent_item_id: None,
            ordinal: 1,
            kind: TurnItemKind::ToolCall,
            status,
            title: None,
            text: None,
            payload: Some(payload),
            created_at: Utc::now(),
            updated_at: Utc::now(),
        }
    }

    fn folders(payload: &Value) -> Vec<String> {
        command_folders(payload, Path::new(ROOT))
            .iter()
            .map(|folder| folder.display().to_string())
            .collect()
    }

    #[test]
    fn every_agents_way_of_stating_its_folder_is_read() {
        for payload in [
            json!({"kind": "execute", "command": "ls", "cwd": "/work/fix/"}),
            json!({"kind": "execute", "rawInput": {"command": "ls", "cwd": "/work/fix"}}),
            json!({"kind": "execute", "rawInput": {"command": "ls", "workdir": "/work/fix"}}),
            json!({"kind": "execute", "rawInput": {"command": "ls", "workdir": "../fix"}}),
            json!({"kind": "execute", "command": ["bash", "-lc", "cd /work/fix && ls"]}),
            json!({"kind": "execute", "command": "/bin/zsh -lc 'cd ../fix; make'"}),
            json!({"kind": "execute", "command": "cd \"/work/fix\" && ls"}),
            json!({"kind": "execute", "command": "git -C /work/fix status"}),
        ] {
            assert_eq!(folders(&payload), ["/work/fix"], "{payload}");
        }
    }

    #[test]
    fn folders_follow_each_other_and_guesses_are_left_out() {
        let run = |command: &str| folders(&json!({"kind": "execute", "command": command}));
        assert_eq!(
            run("cd src && cd ../docs"),
            ["/work/app/src", "/work/app/docs"]
        );
        // `git -C` is for one command only.
        assert_eq!(run("git -C /a status; cd b"), ["/a", "/work/app/b"]);
        assert!(run("cd \"$DIR\" && cd - && abcd /x && echo .cd /y").is_empty());
        assert!(folders(&json!({"kind": "read", "cwd": "/elsewhere"})).is_empty());
    }

    #[test]
    fn evidence_is_what_the_agent_asked_for_not_what_it_read() {
        let run = RunId::new();
        let done = TurnItemStatus::Completed;
        let items = [
            item(
                &run,
                done.clone(),
                json!({"kind": "execute", "cwd": ROOT, "command": "git worktree list",
                    "rawOutput": "/work/listed abc [main]",
                    "content": [{"type": "content", "content": {"text": "/work/listed"}}]}),
            ),
            item(
                &run,
                done.clone(),
                json!({"kind": "execute", "cwd": ROOT, "command": "git worktree add ../fix"}),
            ),
            item(
                &run,
                done,
                json!({"kind": "edit", "changes": [{"path": "/work/edited/src/a.rs"}]}),
            ),
            item(
                &run,
                TurnItemStatus::Cancelled,
                json!({"kind": "execute", "cwd": "/work/declined", "command": "rm -rf ."}),
            ),
        ];
        let root = Path::new(ROOT);
        let evidence = Evidence::of_turn(&items, &run, root);
        assert!(evidence.names(Path::new("/work/fix"), root));
        assert!(!evidence.names(Path::new("/work/fi"), root));
        assert!(evidence.worked_in(Path::new("/work/edited")));
        for path in ["/work/listed", "/work/declined"] {
            let path = Path::new(path);
            assert!(!evidence.names(path, root) && !evidence.worked_in(path));
        }
    }

    #[test]
    fn an_earlier_turn_counts_only_when_this_one_does_not_say_where_it_is() {
        let (first, second) = (RunId::new(), RunId::new());
        let done = TurnItemStatus::Completed;
        let root = Path::new(ROOT);
        let fix = Path::new("/work/fix");
        let mut items = vec![
            item(
                &first,
                done.clone(),
                json!({"kind": "execute", "cwd": "/work/fix"}),
            ),
            item(
                &second,
                done.clone(),
                json!({"kind": "execute", "cwd": ROOT}),
            ),
        ];
        assert!(!Evidence::of_turn(&items, &second, root).worked_in(fix));
        assert!(Evidence::of_thread(&items, root).worked_in(fix));
        items.push(item(
            &second,
            done,
            json!({"kind": "execute", "command": "make"}),
        ));
        assert!(Evidence::of_turn(&items, &second, root).worked_in(fix));
    }

    #[test]
    fn a_declined_command_does_not_widen_the_turn() {
        let (first, second) = (RunId::new(), RunId::new());
        let root = Path::new(ROOT);
        let items = [
            item(
                &first,
                TurnItemStatus::Completed,
                json!({"kind": "execute", "cwd": "/work/fix"}),
            ),
            item(
                &second,
                TurnItemStatus::Cancelled,
                json!({"kind": "execute", "command": "make"}),
            ),
        ];
        assert!(!Evidence::of_turn(&items, &second, root).worked_in(Path::new("/work/fix")));
    }

    #[test]
    fn options_before_a_folder_are_not_the_folder() {
        for command in [
            "cd -- ../fix && ls",
            "cd -P /work/fix",
            "pushd -- /work/fix",
        ] {
            assert_eq!(
                folders(&json!({"kind": "execute", "command": command})),
                ["/work/fix"],
                "{command}"
            );
        }
        assert!(folders(&json!({"kind": "execute", "command": "cd - && ls"})).is_empty());
    }
}
