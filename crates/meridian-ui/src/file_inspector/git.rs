//! Source control for the thread on screen: what Git reports about its
//! checkout, the uncommitted and branch diffs, the commit message being
//! written, and the requests the user makes. Operation progress itself is
//! durable thread state; this keeps only what the panel is editing.

use super::changes::{Changes, Revision};
use crate::client::{ClientCommand, ClientUpdate, GitReply, GitRequest};
use crate::diff::split_git_diff;
use chrono::Utc;
use meridian_core::domain::{RunStatus, ThreadState};
use meridian_core::git::{
    GitAction, GitFailureKind, GitOperation, GitOperationStatus, PullRequestRef,
};
use meridian_core::ids::{GitOperationId, ThreadId};
use meridian_core::orchestration::DomainEventKind;
use meridian_server::git::{DiffFile, DiffScope, GitDiff, GitStatus};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// How often an open panel rereads the checkout, to notice edits made
/// outside Meridian. Each status reread rereads the diffs too: an edit
/// that changes no count still changes the patch.
const STATUS_INTERVAL: Duration = Duration::from_secs(8);

/// Which changes the panel lists.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Source {
    /// What each turn changed, from tool calls and checkpoints.
    #[default]
    Turns,
    Uncommitted,
    Branch,
}

impl Source {
    pub(super) fn scope(self) -> Option<DiffScope> {
        match self {
            Self::Turns => None,
            Self::Uncommitted => Some(DiffScope::Uncommitted),
            Self::Branch => Some(DiffScope::Branch),
        }
    }

    /// The revision id a file diff from this source carries.
    pub(super) fn revision(scope: DiffScope) -> &'static str {
        match scope {
            DiffScope::Uncommitted => "git:uncommitted",
            DiffScope::Branch => "git:branch",
        }
    }
}

/// A value read from the server. The last good value stays on screen while
/// a reread is in flight, so nothing flickers.
pub(super) struct Loaded<T> {
    pub value: Option<T>,
    pub error: Option<String>,
    in_flight: bool,
    stale: bool,
}

impl<T> Default for Loaded<T> {
    fn default() -> Self {
        Self {
            value: None,
            error: None,
            in_flight: false,
            stale: true,
        }
    }
}

impl<T> Loaded<T> {
    pub(super) fn loading(&self) -> bool {
        self.in_flight || (self.stale && self.value.is_none() && self.error.is_none())
    }

    fn settle(&mut self, result: Result<T, String>) {
        self.in_flight = false;
        match result {
            Ok(value) => {
                self.value = Some(value);
                self.error = None;
            }
            Err(error) => {
                self.value = None;
                self.error = Some(error);
            }
        }
    }

    /// Whether a read should be sent now; marks it in flight.
    fn take_due(&mut self) -> bool {
        if self.stale && !self.in_flight {
            self.stale = false;
            self.in_flight = true;
            true
        } else {
            false
        }
    }
}

/// A diff read from Git with one revision per file for the patch view.
pub(super) struct Diff {
    pub files: Vec<DiffFile>,
    pub against: Option<String>,
    pub truncated: bool,
    /// The commits a branch diff spans, read with its files.
    pub commits: Option<u32>,
    pub revisions: Changes,
    /// The patch the revisions were split from, to tell an unchanged
    /// reread from a changed one.
    patch: String,
}

impl Diff {
    fn new(diff: GitDiff) -> Self {
        let source = Source::revision(diff.scope);
        let (label, detail) = match diff.scope {
            DiffScope::Uncommitted => ("Uncommitted", "vs HEAD".to_owned()),
            DiffScope::Branch => (
                "Branch",
                format!("vs {}", diff.against.as_deref().unwrap_or("base")),
            ),
        };
        let now = Utc::now();
        let mut revisions = Changes::new();
        for (path, lines) in split_git_diff(&diff.patch) {
            let mut revision = Revision::new(source.to_owned(), label, now);
            revision.detail = Some(detail.clone());
            revision.extend(lines);
            revisions.insert(path, vec![revision]);
        }
        Self {
            files: diff.files,
            against: diff.against,
            truncated: diff.truncated,
            commits: diff.commits,
            revisions,
            patch: diff.patch,
        }
    }

    /// Whether a reread found exactly what is on screen.
    fn shows(&self, diff: &GitDiff) -> bool {
        self.truncated == diff.truncated
            && self.commits == diff.commits
            && self.against == diff.against
            && self.files == diff.files
            && self.patch == diff.patch
    }

    pub(super) fn revision(&self, path: &str) -> Option<&Revision> {
        self.revisions
            .get(path)
            .and_then(|revisions| revisions.first())
    }
}

#[derive(Default)]
pub(super) enum Draft {
    #[default]
    Idle,
    Running,
    Failed(String),
}

impl Draft {
    pub(super) fn running(&self) -> bool {
        matches!(self, Self::Running)
    }
}

/// The pull request the user is about to open.
#[derive(Default)]
pub(super) struct PullRequestForm {
    pub title: String,
    pub body: String,
    pub draft: bool,
    pub drafting: Draft,
    /// The user typed, so a draft arriving later must not overwrite it.
    pub edited: bool,
    pub focus: bool,
    /// Holds what an attempt that failed sent, not a fresh draft.
    pub kept: bool,
}

impl PullRequestForm {
    /// The form as a pull request operation sent it, to fix and send again.
    fn sent(action: &GitAction) -> Option<Self> {
        let GitAction::CreatePullRequest { title, body, draft } = action else {
            return None;
        };
        Some(Self {
            title: title.clone(),
            body: body.clone(),
            draft: *draft,
            // The user's words: a redraft must be asked for.
            edited: true,
            kept: true,
            ..Self::default()
        })
    }
}

/// A write that targets the repository's default branch, waiting for the
/// user to confirm it.
pub(super) struct Confirm {
    pub action: GitAction,
    pub branch: String,
}

#[derive(Default)]
pub(super) struct Git {
    pub source: Source,
    pub status: Loaded<GitStatus>,
    pub uncommitted: Loaded<Diff>,
    pub branch: Loaded<Diff>,
    status_due: Option<Instant>,
    pub message: String,
    /// The user typed while a draft was being written, so its arrival
    /// must not overwrite the box.
    pub commit_edited: bool,
    /// Uncommitted files the user left out of the next commit.
    pub excluded: BTreeSet<String>,
    pub commit_draft: Draft,
    pub pull_request: Option<PullRequestForm>,
    /// What the user sent for a pull request that failed, for the next
    /// time they open the dialog to fix it.
    kept_pull_request: Option<PullRequestForm>,
    pub confirm: Option<Confirm>,
    /// The operation this panel asked for and the server has not yet
    /// recorded, or its refusal.
    pub requested: Option<GitOperationId>,
    /// The server accepted `requested`; its record may still be on the way.
    acknowledged: bool,
    pub refused: Option<String>,
    /// The write this panel started, kept until it settles so its outcome
    /// can update what the panel is editing.
    started: Option<GitOperationId>,
    /// The finished operation the user closed.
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

    /// Rereads everything on the next frame.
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
                        // A finished turn may have edited files.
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

    /// Catches up on the writes the panel waits for from a freshly loaded
    /// state, for the events a resync skipped.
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
                // Thread loads, write requests and events reach the panel
                // in the order the server handled them, so a state loaded
                // after the server took the write lists it unless the write
                // is gone. One not acknowledged yet may still be on its way.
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
            // The box stays editable while the commit runs. Words typed
            // since are the next message, not the one that landed.
            if self.message.trim() == message {
                self.message.clear();
                self.commit_edited = false;
            }
            // Exclusions stay: a file the user left out is still changed,
            // and the diff reread drops the ones that were committed.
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
                // Counts and HEAD miss an edit to a file that was already
                // changed, so the diffs are reread every time.
                self.uncommitted.stale = true;
                self.branch.stale = true;
            }
            GitReply::Diff(scope, result) => {
                let loaded = match scope {
                    DiffScope::Uncommitted => &mut self.uncommitted,
                    DiffScope::Branch => &mut self.branch,
                };
                match (result, &loaded.value) {
                    // An unchanged reread keeps the rows and revisions on
                    // screen, so a poll that finds nothing new rebuilds
                    // nothing.
                    (Ok(diff), Some(shown)) if shown.shows(diff) => {
                        loaded.in_flight = false;
                    }
                    _ => loaded.settle(result.clone().map(|diff| Diff::new(*diff))),
                }
                // Files that are no longer changed cannot stay excluded.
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

    /// Sends the reads the panel needs now and schedules the next status
    /// check. Returns when the panel wants to be drawn again.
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
        // Diffs follow a good status: without a repository there is nothing
        // to compare, and a changed status marks them stale again.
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

    /// The uncommitted files the next commit includes.
    pub(super) fn included(&self) -> Vec<&DiffFile> {
        self.uncommitted.value.as_ref().map_or(Vec::new(), |diff| {
            diff.files
                .iter()
                .filter(|file| !self.excluded.contains(&file.path))
                .collect()
        })
    }

    /// The paths to commit; empty means every change. A rename includes
    /// its old path so the deletion is committed with it.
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

    /// A draft being written describes the files chosen when it was asked
    /// for; once the choice changes, its reply is dropped.
    fn selection_changed(&mut self) {
        if self.commit_draft.running() {
            self.commit_draft = Draft::Idle;
        }
    }

    pub(super) fn draft_commit(&mut self, thread_id: &ThreadId, commands: &mut Vec<ClientCommand>) {
        self.commit_draft = Draft::Running;
        self.commit_edited = false;
        commands.push(ClientCommand::Git {
            thread_id: thread_id.clone(),
            request: GitRequest::DraftCommit {
                paths: self.commit_paths(),
            },
        });
    }

    /// Opens the pull request dialog: with what failed last time, else
    /// with a fresh draft from the agent.
    pub(super) fn open_pull_request(
        &mut self,
        thread_id: &ThreadId,
        commands: &mut Vec<ClientCommand>,
    ) {
        if let Some(form) = self.kept_pull_request.take() {
            self.pull_request = Some(PullRequestForm {
                focus: true,
                ..form
            });
            return;
        }
        self.pull_request = Some(PullRequestForm {
            drafting: Draft::Running,
            focus: true,
            ..PullRequestForm::default()
        });
        commands.push(ClientCommand::Git {
            thread_id: thread_id.clone(),
            request: GitRequest::DraftPullRequest,
        });
    }

    /// Reopens a pull request that failed with what it sent, for the user
    /// to fix: their edits since if the panel kept them, else the durable
    /// operation's own values.
    pub(super) fn edit_pull_request(&mut self, operation: &GitOperation) {
        let kept = self
            .kept_pull_request
            .take()
            .or_else(|| PullRequestForm::sent(&operation.action));
        if let Some(form) = kept {
            self.pull_request = Some(PullRequestForm {
                focus: true,
                ..form
            });
        }
    }

    pub(super) fn redraft_pull_request(
        &mut self,
        thread_id: &ThreadId,
        commands: &mut Vec<ClientCommand>,
    ) {
        if let Some(form) = &mut self.pull_request {
            form.drafting = Draft::Running;
            form.edited = false;
            form.kept = false;
            commands.push(ClientCommand::Git {
                thread_id: thread_id.clone(),
                request: GitRequest::DraftPullRequest,
            });
        }
    }

    pub(super) fn commit_action(&self) -> GitAction {
        GitAction::Commit {
            message: self.message.trim().to_owned(),
            paths: self.commit_paths(),
        }
    }

    /// Starts a write, first asking to confirm one that lands on the
    /// default branch.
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

/// The newest operation, unless the user closed it.
pub(super) fn latest<'a>(state: &'a ThreadState, git: &Git) -> Option<&'a GitOperation> {
    let operation = state.git_operations.last()?;
    (!operation.status.is_terminal() || git.dismissed.as_ref() != Some(&operation.id))
        .then_some(operation)
}

/// Whether a write is running or about to.
pub(super) fn busy(state: &ThreadState, git: &Git) -> bool {
    git.requested.is_some()
        || state
            .git_operations
            .iter()
            .any(|operation| !operation.status.is_terminal())
}

/// The agent is editing files, so a commit would record a half-made change.
pub(super) fn agent_working(state: &ThreadState) -> bool {
    state
        .runs
        .iter()
        .any(|run| run.status.is_active() && run.status != RunStatus::Queued)
}

/// The pull request this branch was last given, from its newest successful
/// pull request operation, and the commit the branch was at then. The
/// host may have merged or closed it since.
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

/// A failure that says nothing about what was sent: the same request may
/// work once the network, the sign-in or the tool is back.
pub(super) fn transient(kind: GitFailureKind) -> bool {
    matches!(
        kind,
        GitFailureKind::Network
            | GitFailureKind::TimedOut
            | GitFailureKind::AuthRequired
            | GitFailureKind::HostToolMissing
    )
}

/// A failure is worth retrying as is when the cause may have gone away.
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

/// Server messages start lowercase; the panel shows them as sentences.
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

#[cfg(test)]
mod tests {
    use super::*;
    use meridian_core::git::PullRequestDraft;
    use meridian_server::git::FileChange;

    fn file(path: &str, previous: Option<&str>) -> DiffFile {
        DiffFile {
            path: path.to_owned(),
            previous_path: previous.map(str::to_owned),
            change: if previous.is_some() {
                FileChange::Renamed
            } else {
                FileChange::Modified
            },
            added: 1,
            removed: 0,
            binary: false,
        }
    }

    fn with_files(files: Vec<DiffFile>) -> Git {
        let mut git = Git::default();
        git.uncommitted.settle(Ok(Diff::new(GitDiff {
            scope: DiffScope::Uncommitted,
            against: Some("HEAD".to_owned()),
            files,
            patch: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n"
                .to_owned(),
            truncated: false,
            commits: None,
        })));
        git
    }

    #[test]
    fn a_partial_commit_names_renames_from_both_sides() {
        let mut git = with_files(vec![file("a.rs", None), file("new.rs", Some("old.rs"))]);
        assert!(git.commit_paths().is_empty(), "everything is the default");
        git.toggle("a.rs");
        assert_eq!(git.commit_paths(), ["new.rs", "old.rs"]);
        git.toggle_all();
        assert!(git.excluded.is_empty());
        git.toggle_all();
        assert!(git.included().is_empty());
    }

    fn status() -> GitStatus {
        GitStatus {
            branch: Some("feature".to_owned()),
            head: Some("abc".to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            base: None,
            on_default_branch: false,
            remote: None,
            changed_files: 1,
            conflicted_files: 0,
            in_progress: None,
            hosting: None,
            host_branch: None,
        }
    }

    fn uncommitted(patch: &str) -> GitReply {
        GitReply::Diff(
            DiffScope::Uncommitted,
            Ok(Box::new(GitDiff {
                scope: DiffScope::Uncommitted,
                against: Some("HEAD".to_owned()),
                files: vec![file("a.rs", None)],
                patch: patch.to_owned(),
                truncated: false,
                commits: None,
            })),
        )
    }

    const PATCH: &str = "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n";

    /// When the revision on screen for `a.rs` was built.
    fn built(git: &Git) -> chrono::DateTime<Utc> {
        let diff = git.uncommitted.value.as_ref().unwrap();
        diff.revision("a.rs").unwrap().at
    }

    #[test]
    fn an_edit_that_changes_no_count_still_reaches_the_open_diff() {
        let thread_id = ThreadId::new();
        let mut git = with_files(vec![file("a.rs", None)]);
        git.status.settle(Ok(status()));
        let polled = |git: &mut Git| {
            let mut commands = vec![];
            git.poll(&thread_id, true, Instant::now(), &mut commands);
            commands
                .into_iter()
                .filter_map(|command| match command {
                    ClientCommand::Git {
                        request: GitRequest::Diff(scope),
                        ..
                    } => Some(scope),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(polled(&mut git).contains(&DiffScope::Uncommitted));
        git.reply(&uncommitted(PATCH));
        assert!(polled(&mut git).is_empty());

        // The same status as before still rereads the diff.
        git.reply(&GitReply::Status(Ok(Box::new(status()))));
        assert_eq!(polled(&mut git), [DiffScope::Uncommitted]);

        // Nothing changed: the rows on screen stay as they were.
        let epoch = chrono::DateTime::<Utc>::UNIX_EPOCH;
        git.uncommitted
            .value
            .as_mut()
            .unwrap()
            .revisions
            .get_mut("a.rs")
            .unwrap()[0]
            .at = epoch;
        git.reply(&uncommitted(PATCH));
        assert_eq!(built(&git), epoch);
        assert!(!git.uncommitted.loading());

        // The file's contents changed under the same count.
        git.reply(&uncommitted(&PATCH.replace("+y", "+z")));
        assert_ne!(built(&git), epoch);
        let rows = &git
            .uncommitted
            .value
            .as_ref()
            .unwrap()
            .revision("a.rs")
            .unwrap()
            .rows;
        assert!(rows.iter().any(|row| row.line.text.contains('z')));
    }

    fn operation(
        id: &GitOperationId,
        action: GitAction,
        status: GitOperationStatus,
    ) -> GitOperation {
        GitOperation {
            id: id.clone(),
            thread_id: ThreadId::new(),
            action,
            allow_default_branch: false,
            status,
            head_before: None,
            outcome: None,
            failure: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            completed_at: None,
        }
    }

    /// Starts a commit of `message` as the panel does, and has the server
    /// record it.
    fn commit(git: &mut Git, message: &str) -> (GitOperationId, GitAction) {
        git.message = message.to_owned();
        let action = git.commit_action();
        git.start(&ThreadId::new(), action.clone(), false, &mut vec![]);
        let id = git.requested.clone().unwrap();
        git.operation_updated(&operation(&id, action.clone(), GitOperationStatus::Running));
        (id, action)
    }

    #[test]
    fn words_typed_while_a_commit_lands_are_kept() {
        let mut git = with_files(vec![file("a.rs", None)]);
        let (id, action) = commit(&mut git, "Add the parser\n");
        git.message = "Add the parser\n\nNext: the lexer".to_owned();
        git.commit_edited = true;
        git.operation_updated(&operation(&id, action, GitOperationStatus::Succeeded));
        assert_eq!(git.message, "Add the parser\n\nNext: the lexer");
        assert!(git.commit_edited, "a late draft must not overwrite them");

        // Untouched, or typed and erased back to what was committed: the
        // box empties for the next commit and a draft may fill it.
        for typed in [false, true] {
            let (id, action) = commit(&mut git, "Add the lexer");
            if typed {
                git.message.push('!');
                git.message.pop();
                git.commit_edited = true;
            }
            git.operation_updated(&operation(&id, action, GitOperationStatus::Succeeded));
            assert_eq!(git.message, "");
            assert!(!git.commit_edited);
        }

        // A failed commit leaves the box alone.
        let (id, action) = commit(&mut git, "Add the emitter");
        git.operation_updated(&operation(&id, action, GitOperationStatus::Failed));
        assert_eq!(git.message, "Add the emitter");
    }

    fn loaded(git: &mut Git, thread_id: &ThreadId, operations: Vec<GitOperation>) {
        git.observe(
            thread_id,
            &ClientUpdate::ThreadState {
                thread_id: thread_id.clone(),
                load_id: 1,
                state: Box::new(ThreadState {
                    git_operations: operations,
                    ..ThreadState::default()
                }),
            },
        );
    }

    /// Asks for `action` and has the server accept it, then loses the
    /// events that would have followed.
    fn accepted(git: &mut Git, thread_id: &ThreadId, action: GitAction) -> GitOperationId {
        git.start(thread_id, action, false, &mut vec![]);
        let id = git.requested.clone().unwrap();
        git.reply(&GitReply::Requested {
            operation_id: id.clone(),
            result: Ok(()),
        });
        id
    }

    #[test]
    fn a_reloaded_state_settles_writes_whose_events_were_missed() {
        let thread_id = ThreadId::new();
        let mut git = with_files(vec![file("a.rs", None)]);

        // Recorded and still running: the operation card takes over.
        let push = accepted(&mut git, &thread_id, GitAction::Push);
        let running = operation(&push, GitAction::Push, GitOperationStatus::Running);
        loaded(&mut git, &thread_id, vec![running]);
        assert!(git.requested.is_none());
        assert!(!busy(&ThreadState::default(), &git));
        loaded(
            &mut git,
            &thread_id,
            vec![operation(
                &push,
                GitAction::Push,
                GitOperationStatus::Succeeded,
            )],
        );
        assert!(git.started.is_none());

        // Finished while the panel wasn't hearing: the box empties as if
        // the event had arrived.
        git.message = "Add the parser".to_owned();
        let action = git.commit_action();
        let commit = accepted(&mut git, &thread_id, action.clone());
        loaded(
            &mut git,
            &thread_id,
            vec![operation(&commit, action, GitOperationStatus::Succeeded)],
        );
        assert_eq!(git.message, "");
        assert!(git.requested.is_none() && git.started.is_none());

        // Accepted, yet absent from a newer state: it is gone.
        accepted(&mut git, &thread_id, GitAction::Push);
        loaded(&mut git, &thread_id, vec![]);
        assert!(git.requested.is_none() && git.started.is_none());
        assert!(!busy(&ThreadState::default(), &git));

        // Not answered yet: the state may predate the request, so the panel
        // keeps waiting for the reply.
        git.start(&thread_id, GitAction::Push, false, &mut vec![]);
        loaded(&mut git, &thread_id, vec![]);
        assert!(git.requested.is_some() && git.started.is_some());
    }

    fn form_kept(git: &Git) -> bool {
        git.pull_request.as_ref().is_some_and(|form| form.kept)
    }

    #[test]
    fn a_failed_pull_request_reopens_with_what_the_user_sent() {
        let thread_id = ThreadId::new();
        let mut git = Git::default();
        let mut commands = vec![];
        git.open_pull_request(&thread_id, &mut commands);
        assert!(matches!(
            commands.as_slice(),
            [ClientCommand::Git {
                request: GitRequest::DraftPullRequest,
                ..
            }]
        ));
        // The dialog sends the form and closes, as `pull_request_dialog`
        // does.
        git.pull_request.take();
        let action = GitAction::CreatePullRequest {
            title: "Add the parser".to_owned(),
            body: "Parses the grammar.".to_owned(),
            draft: true,
        };
        let id = accepted(&mut git, &thread_id, action.clone());
        git.operation_updated(&operation(&id, action.clone(), GitOperationStatus::Failed));
        assert!(git.pull_request.is_none(), "the dialog stays closed");

        let mut commands = vec![];
        git.open_pull_request(&thread_id, &mut commands);
        assert!(commands.is_empty(), "no draft replaces the user's words");
        let form = git.pull_request.as_ref().unwrap();
        assert_eq!(
            (form.title.as_str(), form.body.as_str(), form.draft),
            ("Add the parser", "Parses the grammar.", true)
        );
        assert!(form.edited && form.focus && !form.drafting.running());
        git.reply(&GitReply::PullRequestDraft(Ok(PullRequestDraft {
            title: "Something else".to_owned(),
            body: String::new(),
        })));
        assert_eq!(git.pull_request.as_ref().unwrap().title, "Add the parser");

        assert!(form_kept(&git));
        // From the failure card, even with nothing kept in the panel, as
        // after a restart: the durable operation's values come back.
        git.pull_request.take();
        let failed = operation(&id, action.clone(), GitOperationStatus::Failed);
        git.kept_pull_request = None;
        git.edit_pull_request(&failed);
        let form = git.pull_request.as_ref().unwrap();
        assert_eq!(form.title, "Add the parser");
        assert!(form.kept && form.edited && form.focus);
        // Asking the agent replaces it on purpose.
        git.redraft_pull_request(&thread_id, &mut vec![]);
        assert!(!form_kept(&git));

        // Sent again and opened: the next pull request starts fresh.
        git.pull_request.take();
        let retry = accepted(&mut git, &thread_id, action.clone());
        git.operation_updated(&operation(&retry, action, GitOperationStatus::Succeeded));
        let mut commands = vec![];
        git.open_pull_request(&thread_id, &mut commands);
        assert_eq!(commands.len(), 1);
        assert_eq!(git.pull_request.as_ref().unwrap().title, "");
    }

    #[test]
    fn a_reread_diff_drops_exclusions_for_files_that_are_gone() {
        let mut git = with_files(vec![file("a.rs", None), file("b.rs", None)]);
        git.toggle("b.rs");
        git.reply(&GitReply::Diff(
            DiffScope::Uncommitted,
            Ok(Box::new(GitDiff {
                scope: DiffScope::Uncommitted,
                against: None,
                files: vec![file("a.rs", None)],
                patch: String::new(),
                truncated: false,
                commits: None,
            })),
        ));
        assert!(git.excluded.is_empty());
    }

    #[test]
    fn default_branch_writes_wait_for_confirmation() {
        let mut git = Git::default();
        git.status.settle(Ok(GitStatus {
            branch: Some("main".to_owned()),
            head: Some("abc".to_owned()),
            upstream: None,
            ahead: 0,
            behind: 0,
            base: None,
            on_default_branch: true,
            remote: None,
            changed_files: 1,
            conflicted_files: 0,
            in_progress: None,
            hosting: None,
            host_branch: None,
        }));
        let thread_id = ThreadId::new();
        let mut commands = vec![];
        git.start(&thread_id, GitAction::Push, false, &mut commands);
        assert!(commands.is_empty());
        let confirm = git.confirm.take().unwrap();
        assert_eq!(confirm.branch, "main");
        git.start(&thread_id, confirm.action, true, &mut commands);
        assert!(matches!(
            commands.as_slice(),
            [ClientCommand::Git {
                request: GitRequest::Push {
                    allow_default_branch: true,
                    ..
                },
                ..
            }]
        ));
        let requested = git.requested.clone().unwrap();
        git.reply(&GitReply::Requested {
            operation_id: requested,
            result: Err("another git operation is still running on this thread".to_owned()),
        });
        assert_eq!(
            git.refused.as_deref(),
            Some("Another git operation is still running on this thread.")
        );
        assert!(git.requested.is_none());
    }

    #[test]
    fn a_late_commit_draft_never_overwrites_what_the_user_typed() {
        let mut git = Git::default();
        let thread_id = ThreadId::new();
        let mut commands = Vec::new();
        git.draft_commit(&thread_id, &mut commands);
        // The user types while the agent is still writing.
        git.commit_edited = true;
        git.message = "mine".to_owned();
        git.reply(&GitReply::CommitDraft(Ok("the agent's draft".to_owned())));
        assert_eq!(git.message, "mine");
        // A draft the user asks for again does fill the box.
        git.draft_commit(&thread_id, &mut commands);
        git.reply(&GitReply::CommitDraft(Ok("the agent's draft".to_owned())));
        assert_eq!(git.message, "the agent's draft");
    }

    #[test]
    fn a_draft_for_files_the_user_has_since_changed_is_dropped() {
        let thread_id = ThreadId::new();
        let mut git = with_files(vec![file("a.rs", None), file("b.rs", None)]);
        let draft_paths = |git: &mut Git| {
            let mut commands = vec![];
            git.draft_commit(&thread_id, &mut commands);
            match commands.as_slice() {
                [
                    ClientCommand::Git {
                        request: GitRequest::DraftCommit { paths },
                        ..
                    },
                ] => paths.clone(),
                other => panic!("{other:?}"),
            }
        };
        for change in [Git::toggle_all as fn(&mut Git), |git| git.toggle("b.rs")] {
            git.excluded.clear();
            assert!(draft_paths(&mut git).is_empty());
            change(&mut git);
            assert!(!git.commit_draft.running());
            git.reply(&GitReply::CommitDraft(Ok("Describe a and b".to_owned())));
            assert_eq!(git.message, "");
        }

        // Asking again drafts for the files chosen now.
        assert_eq!(draft_paths(&mut git), ["a.rs"]);
        git.reply(&GitReply::CommitDraft(Ok("Describe a".to_owned())));
        assert_eq!(git.message, "Describe a");
        // A failed draft keeps its reason through a toggle.
        git.commit_draft = Draft::Failed("No agent".to_owned());
        git.toggle("a.rs");
        assert!(matches!(git.commit_draft, Draft::Failed(_)));
    }
}
