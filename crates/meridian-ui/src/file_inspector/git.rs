mod data;
mod forms;
#[cfg(test)]
mod tests;

use crate::client::{ClientCommand, ClientUpdate, GitReply, GitRequest};
pub(crate) use data::Source;
pub(super) use data::{Diff, Loaded};
pub(super) use forms::{Confirm, Draft, PullRequestForm};
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::git::{
    GitAction, GitFailureKind, GitOperation, GitOperationStatus, PullRequestRef,
};
use meridian_core::ids::{GitOperationId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_server::git::{DiffFile, DiffScope, GitStatus};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const STATUS_INTERVAL: Duration = Duration::from_secs(8);

#[derive(Default)]
pub(super) struct Git {
    pub source: Source,
    pub status: Loaded<GitStatus>,
    pub uncommitted: Loaded<Diff>,
    pub branch: Loaded<Diff>,
    status_due: Option<Instant>,
    pub message: String,
    pub commit_edited: bool,
    pub excluded: BTreeSet<String>,
    pub commit_draft: Draft,
    pub pull_request: Option<PullRequestForm>,
    kept_pull_request: Option<PullRequestForm>,
    pub confirm: Option<Confirm>,
    pub requested: Option<GitOperationId>,
    acknowledged: bool,
    pub refused: Option<String>,
    started: Option<GitOperationId>,
    pub dismissed: Option<GitOperationId>,
}

impl Git {
    pub(super) fn reset(&mut self) {
        let source = self.source;
        *self = Self {
            source,
            ..Self::default()
        };
    }

    pub(super) fn invalidate(&mut self) {
        self.status.stale = true;
        self.uncommitted.stale = true;
        self.branch.stale = true;
    }

    pub(super) fn observe(&mut self, thread_id: &ThreadId, update: &ClientUpdate) {
        match update {
            ClientUpdate::Git {
                thread_id: replied,
                reply,
            } if replied == thread_id => self.reply(reply),
            ClientUpdate::ThreadState {
                thread_id: loaded,
                state,
                ..
            } if loaded == thread_id => {
                self.reconcile(state);
                self.invalidate();
            }
            ClientUpdate::Events(events) => {
                for event in events
                    .iter()
                    .filter(|stored| &stored.event.thread_id == thread_id)
                {
                    match &event.event.kind {
                        DomainEventKind::GitOperationUpdated { operation } => {
                            self.operation_updated(operation);
                        }
                        DomainEventKind::CheckpointUpdated { .. } => self.invalidate(),
                        DomainEventKind::RunUpdated { run } if run.status.is_terminal() => {
                            self.invalidate();
                        }
                        _ => {}
                    }
                }
            }
            ClientUpdate::Disconnected => {
                self.status.in_flight = false;
                self.uncommitted.in_flight = false;
                self.branch.in_flight = false;
                self.commit_draft = Draft::Idle;
                if let Some(form) = &mut self.pull_request {
                    form.drafting = Draft::Idle;
                }
                self.requested = None;
                self.invalidate();
            }
            _ => {}
        }
    }

    fn reconcile(&mut self, state: &ThreadState) {
        let mut waiting: Vec<GitOperationId> = self
            .requested
            .iter()
            .chain(&self.started)
            .cloned()
            .collect();
        waiting.dedup();
        for id in waiting {
            match state
                .git_operations
                .iter()
                .find(|operation| operation.id == id)
            {
                Some(operation) => self.operation_updated(operation),
                None if self.requested.as_ref() != Some(&id) || self.acknowledged => {
                    if self.requested.as_ref() == Some(&id) {
                        self.requested = None;
                    }
                    if self.started.as_ref() == Some(&id) {
                        self.started = None;
                    }
                }
                None => {}
            }
        }
    }

    fn operation_updated(&mut self, operation: &GitOperation) {
        if self.requested.as_ref() == Some(&operation.id) {
            self.requested = None;
        }
        if !operation.status.is_terminal() {
            return;
        }
        self.invalidate();
        let ours = self.started.take_if(|id| *id == operation.id).is_some();
        let succeeded = operation.status == GitOperationStatus::Succeeded;
        if ours
            && succeeded
            && let GitAction::Commit { message, .. } = &operation.action
        {
            if self.message.trim() == message {
                self.message.clear();
                self.commit_edited = false;
            }
            self.commit_draft = Draft::Idle;
        }
        match &operation.action {
            GitAction::CreatePullRequest { .. } if succeeded => {
                self.pull_request = None;
                self.kept_pull_request = None;
            }
            GitAction::CreatePullRequest { .. } if ours && self.pull_request.is_none() => {
                self.kept_pull_request = PullRequestForm::sent(&operation.action);
            }
            _ => {}
        }
    }

    fn reply(&mut self, reply: &GitReply) {
        match reply {
            GitReply::Status(result) => {
                self.status.settle(result.clone().map(|status| *status));
                self.uncommitted.stale = true;
                self.branch.stale = true;
            }
            GitReply::Diff(scope, result) => {
                let loaded = match scope {
                    DiffScope::Uncommitted => &mut self.uncommitted,
                    DiffScope::Branch => &mut self.branch,
                };
                match (result, &loaded.value) {
                    (Ok(diff), Some(shown)) if shown.shows(diff) => {
                        loaded.in_flight = false;
                    }
                    _ => loaded.settle(result.clone().map(|diff| Diff::new(*diff))),
                }
                if *scope == DiffScope::Uncommitted
                    && let Some(diff) = &self.uncommitted.value
                {
                    self.excluded
                        .retain(|path| diff.files.iter().any(|file| &file.path == path));
                }
            }
            GitReply::CommitDraft(result) => {
                if !self.commit_draft.running() {
                    return;
                }
                match result {
                    Ok(message) => {
                        if !self.commit_edited {
                            self.message.clone_from(message);
                        }
                        self.commit_draft = Draft::Idle;
                    }
                    Err(error) => self.commit_draft = Draft::Failed(error.clone()),
                }
            }
            GitReply::PullRequestDraft(result) => {
                let Some(form) = &mut self.pull_request else {
                    return;
                };
                if !form.drafting.running() {
                    return;
                }
                match result {
                    Ok(draft) => {
                        if !form.edited {
                            form.title.clone_from(&draft.title);
                            form.body.clone_from(&draft.body);
                        }
                        form.drafting = Draft::Idle;
                    }
                    Err(error) => form.drafting = Draft::Failed(error.clone()),
                }
            }
            GitReply::Requested {
                operation_id,
                result,
            } => {
                if self.requested.as_ref() != Some(operation_id) {
                    return;
                }
                self.acknowledged = result.is_ok();
                if let Err(error) = result {
                    self.requested = None;
                    self.started = None;
                    self.refused = Some(sentence(error));
                }
            }
        }
    }

    pub(super) fn poll(
        &mut self,
        thread_id: &ThreadId,
        connected: bool,
        now: Instant,
        commands: &mut Vec<ClientCommand>,
    ) -> Option<Duration> {
        if !connected {
            return None;
        }
        match self.status_due {
            Some(due) if due <= now => {
                self.status.stale = true;
                self.status_due = None;
            }
            None => self.status_due = Some(now + STATUS_INTERVAL),
            Some(_) => {}
        }
        let mut send = |request| {
            commands.push(ClientCommand::Git {
                thread_id: thread_id.clone(),
                request,
            });
        };
        if self.status.take_due() {
            send(GitRequest::Status);
        }
        let repository = self.status.value.is_some();
        if repository && self.uncommitted.take_due() {
            send(GitRequest::Diff(DiffScope::Uncommitted));
        }
        let has_base = self
            .status
            .value
            .as_ref()
            .is_some_and(|status| status.base.is_some() && status.head.is_some());
        if has_base && self.branch.take_due() {
            send(GitRequest::Diff(DiffScope::Branch));
        } else if repository && !has_base && self.branch.stale {
            self.branch.stale = false;
            self.branch.value = None;
            self.branch.error = None;
        }
        self.status_due
            .map(|due| due.saturating_duration_since(now))
    }

    pub(super) fn included(&self) -> Vec<&DiffFile> {
        self.uncommitted.value.as_ref().map_or(Vec::new(), |diff| {
            diff.files
                .iter()
                .filter(|file| !self.excluded.contains(&file.path))
                .collect()
        })
    }

    fn commit_paths(&self) -> Vec<String> {
        if self.excluded.is_empty() {
            return vec![];
        }
        let mut paths = Vec::new();
        for file in self.included() {
            paths.push(file.path.clone());
            if let Some(previous) = &file.previous_path {
                paths.push(previous.clone());
            }
        }
        paths
    }

    pub(super) fn toggle(&mut self, path: &str) {
        if !self.excluded.remove(path) {
            self.excluded.insert(path.to_owned());
        }
        self.selection_changed();
    }

    pub(super) fn toggle_all(&mut self) {
        let Some(diff) = &self.uncommitted.value else {
            return;
        };
        if self.excluded.is_empty() {
            self.excluded = diff.files.iter().map(|file| file.path.clone()).collect();
        } else {
            self.excluded.clear();
        }
        self.selection_changed();
    }

    fn selection_changed(&mut self) {
        if self.commit_draft.running() {
            self.commit_draft = Draft::Idle;
        }
    }

    pub(super) fn start(
        &mut self,
        thread_id: &ThreadId,
        action: GitAction,
        allow_default_branch: bool,
        commands: &mut Vec<ClientCommand>,
    ) {
        let status = self.status.value.as_ref();
        let protected = status.is_some_and(|status| status.on_default_branch)
            && !matches!(action, GitAction::CreatePullRequest { .. });
        if protected && !allow_default_branch {
            self.confirm = Some(Confirm {
                action,
                branch: status
                    .and_then(|status| status.branch.clone())
                    .unwrap_or_default(),
            });
            return;
        }
        let operation_id = GitOperationId::new();
        let request = match action {
            GitAction::Commit { message, paths } => GitRequest::Commit {
                operation_id: operation_id.clone(),
                message,
                paths,
                allow_default_branch,
            },
            GitAction::Push => GitRequest::Push {
                operation_id: operation_id.clone(),
                allow_default_branch,
            },
            GitAction::CreatePullRequest { title, body, draft } => GitRequest::CreatePullRequest {
                operation_id: operation_id.clone(),
                title,
                body,
                draft,
            },
        };
        self.requested = Some(operation_id.clone());
        self.acknowledged = false;
        self.started = Some(operation_id);
        self.refused = None;
        self.confirm = None;
        commands.push(ClientCommand::Git {
            thread_id: thread_id.clone(),
            request,
        });
    }
}

pub(super) fn latest<'a>(state: &'a ThreadState, git: &Git) -> Option<&'a GitOperation> {
    let operation = state.git_operations.last()?;
    (!operation.status.is_terminal() || git.dismissed.as_ref() != Some(&operation.id))
        .then_some(operation)
}

pub(super) fn busy(state: &ThreadState, git: &Git) -> bool {
    git.requested.is_some()
        || state
            .git_operations
            .iter()
            .any(|operation| !operation.status.is_terminal())
}

pub(super) fn agent_working(state: &ThreadState) -> bool {
    state
        .runs
        .iter()
        .any(|run| run.status.is_active() && run.status != RunStatus::Queued)
}

pub(super) fn recorded_pull_request(
    state: &ThreadState,
) -> Option<(&PullRequestRef, Option<&str>)> {
    state.git_operations.iter().rev().find_map(|operation| {
        let outcome = operation
            .outcome
            .as_ref()
            .filter(|_| operation.status == GitOperationStatus::Succeeded)?;
        Some((outcome.pull_request.as_ref()?, outcome.commit.as_deref()))
    })
}

pub(super) fn transient(kind: GitFailureKind) -> bool {
    matches!(
        kind,
        GitFailureKind::Network
            | GitFailureKind::TimedOut
            | GitFailureKind::AuthRequired
            | GitFailureKind::HostToolMissing
    )
}

pub(super) fn retryable(kind: GitFailureKind) -> bool {
    matches!(
        kind,
        GitFailureKind::Network
            | GitFailureKind::TimedOut
            | GitFailureKind::AuthRequired
            | GitFailureKind::CommitRejected
            | GitFailureKind::HostToolMissing
            | GitFailureKind::Other
    )
}

fn sentence(text: &str) -> String {
    let mut chars = text.trim().chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut sentence = first.to_uppercase().collect::<String>() + chars.as_str();
    if !sentence.ends_with(['.', '!', '?']) {
        sentence.push('.');
    }
    sentence
}
