#[path = "git/fixture.rs"]
mod fixture;
#[path = "git/host.rs"]
mod host;
#[path = "git/paths.rs"]
mod paths;
#[path = "git/recovery.rs"]
mod recovery;

use fixture::{fixture, git};
use host::pull_request;
use meridian_core::git::{GitAction, GitFailureKind, GitOperationStatus};
use meridian_server::git::{self, Checkout, DiffScope, FileChange};

#[tokio::test]
async fn a_worktree_thread_commits_pushes_and_opens_a_pull_request() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let branch = format!("meridian/{thread_id}");
    let main_head = git(&fixture.repo, &["rev-parse", "HEAD"]);

    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.branch.as_deref(), Some(branch.as_str()));
    assert_eq!(status.changed_files, 1);
    assert!(!status.on_default_branch);
    let base = status.base.unwrap();
    assert_eq!(
        (base.name.as_str(), base.reference.as_str()),
        ("main", "origin/main")
    );
    assert_eq!(status.hosting.unwrap().name, "Test host");

    let uncommitted = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert_eq!(uncommitted.files.len(), 1);
    assert_eq!(uncommitted.files[0].path, "feature.txt");
    assert_eq!(uncommitted.files[0].change, FileChange::Added);
    assert!(uncommitted.patch.contains("+agent work"));
    assert_eq!(git(&worktree, &["diff", "--cached", "--name-only"]), "");

    let message = fixture
        .runtime
        .draft_commit_message(thread_id.clone(), vec![])
        .await
        .unwrap();
    assert_eq!(
        message,
        "Update feature.txt\n\nReplay draft covering 1 files."
    );
    let commit = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature\n\nThe agent wrote it.".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let sha = git(
        &fixture.repo,
        &["rev-parse", &format!("refs/heads/{branch}")],
    );
    assert_eq!(
        commit.outcome.unwrap().commit.as_deref(),
        Some(sha.as_str())
    );
    assert_eq!(
        git(&worktree, &["log", "-1", "--format=%B"]),
        "Add the feature\n\nThe agent wrote it."
    );
    assert_eq!(
        git(&worktree, &["log", "-1", "--format=%an <%ae>"]),
        "Dev <dev@example.com>"
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), main_head);
    assert_eq!(git(&fixture.repo, &["status", "--porcelain"]), "");

    let branch_diff = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Branch)
        .await
        .unwrap();
    assert_eq!(branch_diff.against.as_deref(), Some("origin/main"));
    assert_eq!(branch_diff.files[0].path, "feature.txt");

    let push = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(push.status, GitOperationStatus::Succeeded, "{push:?}");
    let remote_ref = git(
        &fixture.remote,
        &["rev-parse", &format!("refs/heads/{branch}")],
    );
    assert_eq!(remote_ref, sha);
    assert_eq!(
        git(&fixture.remote, &["rev-parse", "refs/heads/main"]),
        main_head
    );
    assert_eq!(
        git(&worktree, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        format!("origin/{branch}")
    );

    let draft = fixture
        .runtime
        .draft_pull_request(thread_id.clone())
        .await
        .unwrap();
    assert_eq!(draft.title, "Update feature.txt");
    let opened = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: draft.title.clone(),
                body: draft.body,
                draft: true,
            },
            false,
        )
        .await;
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    assert_eq!(opened.outcome.unwrap().pull_request, Some(pull_request(1)));
    assert_eq!(
        *fixture.host.opened.lock().unwrap(),
        vec![(branch.clone(), "main".to_owned(), draft.title, true)]
    );

    let again = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: "Another".to_owned(),
                body: String::new(),
                draft: false,
            },
            false,
        )
        .await;
    assert_eq!(again.outcome.unwrap().pull_request, Some(pull_request(1)));
    assert_eq!(fixture.host.opened.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_rejected_push_is_durable_state_and_force_is_never_used() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let branch = format!("meridian/{thread_id}");
    let commit = |message: &str| GitAction::Commit {
        message: message.to_owned(),
        paths: vec![],
    };
    assert_eq!(
        fixture.run(&thread_id, commit("First"), false).await.status,
        GitOperationStatus::Succeeded
    );
    assert_eq!(
        fixture.run(&thread_id, GitAction::Push, false).await.status,
        GitOperationStatus::Succeeded
    );

    let other = fixture._temp.path().join("other");
    git(
        fixture._temp.path(),
        &[
            "clone",
            "-q",
            "-b",
            &branch,
            fixture.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    git(&other, &["config", "user.email", "other@example.com"]);
    git(&other, &["config", "user.name", "Other"]);
    std::fs::write(other.join("theirs.txt"), "theirs\n").unwrap();
    git(&other, &["add", "theirs.txt"]);
    git(&other, &["commit", "-qm", "Theirs"]);
    git(&other, &["push", "-q"]);
    let theirs = git(&other, &["rev-parse", "HEAD"]);

    std::fs::write(worktree.join("mine.txt"), "mine\n").unwrap();
    assert_eq!(
        fixture.run(&thread_id, commit("Mine"), false).await.status,
        GitOperationStatus::Succeeded
    );
    let rejected = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(rejected.status, GitOperationStatus::Failed);
    let failure = rejected.failure.unwrap();
    assert_eq!(
        failure.kind,
        GitFailureKind::Diverged,
        "{}",
        failure.message
    );
    assert_eq!(
        git(
            &fixture.remote,
            &["rev-parse", &format!("refs/heads/{branch}")]
        ),
        theirs,
        "the remote keeps the other commit"
    );

    git(&fixture.repo, &["remote", "remove", "origin"]);
    let missing = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(missing.failure.unwrap().kind, GitFailureKind::NoRemote);
}

#[tokio::test]
async fn the_project_checkout_writes_to_its_default_branch_only_when_confirmed() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("notes.txt", false).await;
    let main_head = git(&fixture.repo, &["rev-parse", "HEAD"]);
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert!(status.on_default_branch);

    let commit = GitAction::Commit {
        message: "Add notes".to_owned(),
        paths: vec!["notes.txt".to_owned()],
    };
    let refused = fixture.run(&thread_id, commit.clone(), false).await;
    assert_eq!(
        refused.failure.map(|failure| failure.kind),
        Some(GitFailureKind::ProtectedBranch)
    );
    assert_eq!(git(&fixture.repo, &["rev-parse", "HEAD"]), main_head);

    let confirmed = fixture.run(&thread_id, commit, true).await;
    assert_eq!(
        confirmed.status,
        GitOperationStatus::Succeeded,
        "{confirmed:?}"
    );
    assert_eq!(
        git(&fixture.repo, &["log", "-1", "--format=%s"]),
        "Add notes"
    );
    let pushed = fixture.run(&thread_id, GitAction::Push, false).await;
    assert_eq!(
        pushed.failure.map(|failure| failure.kind),
        Some(GitFailureKind::ProtectedBranch),
        "pushing main needs its own confirmation"
    );
}

#[tokio::test]
async fn a_failing_commit_hook_is_reported_with_its_output() {
    let mut fixture = fixture().await;
    let thread_id = fixture.thread("feature.txt", true).await;
    let hooks = fixture.repo.join(".git/hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let hook = hooks.join("pre-commit");
    std::fs::write(&hook, "#!/bin/sh\necho 'lint: 2 problems' >&2\nexit 1\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let failed = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    let failure = failed.failure.unwrap();
    assert_eq!(failure.kind, GitFailureKind::CommitRejected);
    assert!(
        failure.message.contains("lint: 2 problems"),
        "{}",
        failure.message
    );
    let worktree = fixture.worktree(&thread_id).await;
    assert_eq!(git(&worktree, &["rev-list", "--count", "main..HEAD"]), "0");
}

#[tokio::test]
async fn a_first_commit_is_told_apart_from_no_commit() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "feature"]);
    git(&repo, &["config", "user.email", "dev@example.com"]);
    git(&repo, &["config", "user.name", "Dev"]);
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let before = git::head_before_write(&repo).await;
    assert_eq!(before.as_deref(), Some(git::UNBORN_HEAD));

    std::fs::write(repo.join("a.txt"), "a\n").unwrap();
    let first = git::commit(checkout, "Start", &[], false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(first.commit, git::head(&repo).await);
    let repeated = git::commit(checkout, "Start", &[], false, before.as_deref())
        .await
        .unwrap();
    assert_eq!(repeated.commit, first.commit);
    assert_eq!(git(&repo, &["rev-list", "--count", "HEAD"]), "1");

    let other = temp.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    git(&other, &["init", "-q", "-b", "feature"]);
    git(&other, &["config", "user.email", "dev@example.com"]);
    git(&other, &["config", "user.name", "Dev"]);
    let before = git::head_before_write(&other).await;
    std::fs::write(other.join("mine.txt"), "mine\n").unwrap();
    git(&other, &["add", "-A"]);
    git(&other, &["commit", "-qm", "Mine"]);
    std::fs::write(other.join("ours.txt"), "ours\n").unwrap();
    let ours = git::commit(
        Checkout {
            cwd: &other,
            branch: Some("feature"),
        },
        "Ours",
        &[],
        false,
        before.as_deref(),
    )
    .await
    .unwrap();
    assert_eq!(ours.commit, git::head(&other).await);
    assert_eq!(
        git(&other, &["log", "--format=%s"])
            .lines()
            .collect::<Vec<_>>(),
        ["Ours", "Mine"]
    );
}

#[tokio::test]
async fn status_names_the_pull_request_the_host_has_open_for_the_branch() {
    let mut fixture = fixture().await;
    let on_main = fixture.thread("main.txt", false).await;
    let status = fixture.runtime.git_status(on_main).await.unwrap();
    assert!(status.on_default_branch);
    assert_eq!(status.host_branch, None);

    let thread_id = fixture.thread("feature.txt", true).await;
    let worktree = fixture.worktree(&thread_id).await;
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.host_branch, Some(git::HostBranch::default()));

    let commit = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Add the feature".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(commit.status, GitOperationStatus::Succeeded, "{commit:?}");
    let opened = fixture
        .run(
            &thread_id,
            GitAction::CreatePullRequest {
                title: "Add the feature".to_owned(),
                body: String::new(),
                draft: false,
            },
            false,
        )
        .await;
    assert_eq!(opened.status, GitOperationStatus::Succeeded, "{opened:?}");
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(
        status.host_branch.and_then(|host| host.open_pull_request),
        Some(pull_request(1))
    );

    git(&worktree, &["checkout", "-q", "--detach"]);
    let status = fixture.runtime.git_status(thread_id).await.unwrap();
    assert_eq!(status.branch, None);
    assert_eq!(status.host_branch, None);
}
