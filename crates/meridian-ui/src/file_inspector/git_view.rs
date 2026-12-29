mod actions;
mod composer;
mod dialogs;
mod file_list;
mod notices;
mod scope;
#[cfg(test)]
mod tests;

use super::git::Git;
pub(super) use composer::{Dock, dock};
pub(super) use dialogs::{confirm_dialog, pull_request_dialog};
pub(super) use file_list::{ListAction, file_list};
pub(super) use scope::scope_bar;

const CHECKBOX: f32 = 14.0;

pub(super) fn header_subtitle(git: &Git) -> String {
    let Some(status) = &git.status.value else {
        return if git.status.error.is_some() {
            "Read-only".to_owned()
        } else {
            String::new()
        };
    };
    let branch = status.branch.as_deref().unwrap_or("detached HEAD");
    match (status.ahead, status.behind) {
        (0, 0) => branch.to_owned(),
        (ahead, 0) => format!("{branch} · ↑{ahead}"),
        (0, behind) => format!("{branch} · ↓{behind}"),
        (ahead, behind) => format!("{branch} · ↑{ahead} ↓{behind}"),
    }
}
