use super::data::Diff;
use super::forms::Draft;
use super::{Git, busy};
use crate::client::{ClientCommand, ClientUpdate, GitReply, GitRequest};
use chrono::Utc;
use meridian_core::domain::ThreadState;
use meridian_core::git::{GitAction, GitOperation, GitOperationStatus, PullRequestDraft};
use meridian_core::ids::{GitOperationId, ThreadId};
use meridian_server::git::{DiffFile, DiffScope, FileChange, GitDiff, GitStatus};
use std::time::Instant;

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
        patch: "diff --git a/a.rs b/a.rs\n--- a/a.rs\n+++ b/a.rs\n@@ -1 +1 @@\n-x\n+y\n".to_owned(),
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

    git.reply(&GitReply::Status(Ok(Box::new(status()))));
    assert_eq!(polled(&mut git), [DiffScope::Uncommitted]);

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

fn operation(id: &GitOperationId, action: GitAction, status: GitOperationStatus) -> GitOperation {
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

    accepted(&mut git, &thread_id, GitAction::Push);
    loaded(&mut git, &thread_id, vec![]);
    assert!(git.requested.is_none() && git.started.is_none());
    assert!(!busy(&ThreadState::default(), &git));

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
    git.pull_request.take();
    let failed = operation(&id, action.clone(), GitOperationStatus::Failed);
    git.kept_pull_request = None;
    git.edit_pull_request(&failed);
    let form = git.pull_request.as_ref().unwrap();
    assert_eq!(form.title, "Add the parser");
    assert!(form.kept && form.edited && form.focus);
    git.redraft_pull_request(&thread_id, &mut vec![]);
    assert!(!form_kept(&git));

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
    git.commit_edited = true;
    git.message = "mine".to_owned();
    git.reply(&GitReply::CommitDraft(Ok("the agent's draft".to_owned())));
    assert_eq!(git.message, "mine");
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

    assert_eq!(draft_paths(&mut git), ["a.rs"]);
    git.reply(&GitReply::CommitDraft(Ok("Describe a".to_owned())));
    assert_eq!(git.message, "Describe a");
    git.commit_draft = Draft::Failed("No agent".to_owned());
    git.toggle("a.rs");
    assert!(matches!(git.commit_draft, Draft::Failed(_)));
}
