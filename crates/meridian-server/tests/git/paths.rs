use super::fixture::{fixture, git, repository};
use meridian_core::git::{GitAction, GitFailureKind, GitOperationStatus};
use meridian_core::ids::ProjectId;
use meridian_server::CreateProjectInput;
use meridian_server::git::{self, Checkout, DiffScope, FileChange};
use meridian_server::workspace_files::{WorkspaceFile, WorkspaceFileInput};
use std::path::Path;

#[tokio::test]
async fn a_staged_rename_commits_as_one_rename() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("old.rs"), "fn one() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Add old"]);
    git(&repo, &["mv", "old.rs", "new.rs"]);
    std::fs::write(repo.join("unrelated.txt"), "u\n").unwrap();
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let paths = ["new.rs".to_owned(), "old.rs".to_owned()];
    let outcome = git::commit(checkout, "Rename old to new", &paths, false, None)
        .await
        .unwrap();
    assert!(outcome.commit.is_some());
    let diff = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(diff, "R100\told.rs\tnew.rs");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? unrelated.txt");
}

#[tokio::test]
async fn an_unstaged_rename_commits_as_one_rename() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    std::fs::write(repo.join("old.rs"), "fn one() {}\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Add old"]);
    std::fs::rename(repo.join("old.rs"), repo.join("new.rs")).unwrap();
    let checkout = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    let paths = ["new.rs".to_owned(), "old.rs".to_owned()];
    git::commit(checkout, "Rename old to new", &paths, false, None)
        .await
        .unwrap();
    let diff = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(diff, "R100\told.rs\tnew.rs");
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
}

fn write_files(root: &Path, files: &[(&str, &str)]) {
    for (path, contents) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
}

fn listed(diff: &git::GitDiff) -> Vec<(FileChange, Option<&str>, &str)> {
    let mut files = diff
        .files
        .iter()
        .map(|file| {
            (
                file.change,
                file.previous_path.as_deref(),
                file.path.as_str(),
            )
        })
        .collect::<Vec<_>>();
    files.sort_by_key(|(_, _, path)| *path);
    files
}

#[tokio::test]
async fn a_project_below_the_repository_top_reads_and_commits_only_its_folder() {
    let mut fixture = fixture().await;
    let repo = fixture.repo.clone();
    write_files(
        &repo,
        &[
            ("app/src/lib.rs", "pub fn lib() {}\n"),
            ("app/old.rs", "fn renamed_within_the_project() {}\n"),
            ("app/out.rs", "fn leaves_the_project() {}\n"),
            ("app/bin.dat", "\0\u{1}binary"),
            ("lib/other.rs", "fn outside() {}\n"),
            ("lib/in.rs", "fn enters_the_project() {}\n"),
        ],
    );
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-qm", "Lay out the monorepo"]);
    git(&repo, &["push", "-q", "origin", "main"]);
    git(&repo, &["switch", "-q", "-c", "feature"]);
    let app = repo.join("app");
    fixture.project_id = ProjectId::new();
    fixture
        .runtime
        .create_project(CreateProjectInput {
            project_id: fixture.project_id.clone(),
            title: "App".to_owned(),
            workspace_root: app.to_string_lossy().into_owned(),
        })
        .await
        .unwrap();
    let thread_id = fixture.thread("notes.txt", false).await;

    write_files(
        &repo,
        &[
            ("app/src/lib.rs", "pub fn lib() { changed() }\n"),
            ("app/bin.dat", "\0\u{2}binary"),
            ("app/new/dir/n.txt", "untracked folder\n"),
            ("lib/other.rs", "fn outside() { changed() }\n"),
            ("top.txt", "outside\n"),
        ],
    );
    std::fs::rename(app.join("old.rs"), app.join("renamed.rs")).unwrap();
    git(&repo, &["mv", "app/out.rs", "lib/out.rs"]);
    git(&repo, &["mv", "lib/in.rs", "app/in.rs"]);

    let uncommitted = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert_eq!(
        listed(&uncommitted),
        [
            (FileChange::Modified, None, "bin.dat"),
            (FileChange::Added, None, "in.rs"),
            (FileChange::Added, None, "new/dir/n.txt"),
            (FileChange::Added, None, "notes.txt"),
            (FileChange::Deleted, None, "out.rs"),
            (FileChange::Renamed, Some("old.rs"), "renamed.rs"),
            (FileChange::Modified, None, "src/lib.rs"),
        ]
    );
    let binary = uncommitted.files.iter().find(|file| file.path == "bin.dat");
    assert!(binary.unwrap().binary);
    assert!(
        uncommitted
            .patch
            .contains("diff --git a/src/lib.rs b/src/lib.rs\n"),
        "{}",
        uncommitted.patch
    );
    assert!(
        !uncommitted.patch.contains("app/") && !uncommitted.patch.contains("other.rs"),
        "{}",
        uncommitted.patch
    );
    for path in ["src/lib.rs", "new/dir/n.txt", "renamed.rs", "in.rs"] {
        let file = fixture
            .runtime
            .workspace_file(WorkspaceFileInput {
                thread_id: thread_id.clone(),
                path: path.to_owned(),
            })
            .await
            .unwrap();
        assert!(
            matches!(file, WorkspaceFile::Text { .. }),
            "{path}: {file:?}"
        );
    }
    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.changed_files, 8);

    let selected = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Change the library".to_owned(),
                paths: vec!["src/lib.rs".to_owned()],
            },
            false,
        )
        .await;
    assert_eq!(
        selected.status,
        GitOperationStatus::Succeeded,
        "{selected:?}"
    );
    assert_eq!(
        git(&repo, &["show", "--format=", "--name-only", "HEAD"]),
        "app/src/lib.rs"
    );

    let all = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Finish the app".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(all.status, GitOperationStatus::Succeeded, "{all:?}");
    let committed = git(
        &repo,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "HEAD",
        ],
    );
    assert_eq!(
        committed.lines().collect::<Vec<_>>(),
        [
            "M\tapp/bin.dat",
            "A\tapp/in.rs",
            "A\tapp/new/dir/n.txt",
            "A\tapp/notes.txt",
            "D\tapp/out.rs",
            "R100\tapp/old.rs\tapp/renamed.rs",
        ]
    );
    assert_eq!(
        git(&repo, &["status", "--porcelain", "--no-renames"])
            .lines()
            .collect::<Vec<_>>(),
        [
            "D  lib/in.rs",
            " M lib/other.rs",
            "A  lib/out.rs",
            "?? top.txt"
        ]
    );

    let status = fixture.runtime.git_status(thread_id.clone()).await.unwrap();
    assert_eq!(status.changed_files, 0);
    let empty = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Uncommitted)
        .await
        .unwrap();
    assert!(
        empty.files.is_empty() && empty.patch.is_empty(),
        "{empty:?}"
    );
    let nothing = fixture
        .run(
            &thread_id,
            GitAction::Commit {
                message: "Nothing here".to_owned(),
                paths: vec![],
            },
            false,
        )
        .await;
    assert_eq!(
        nothing.failure.map(|failure| failure.kind),
        Some(GitFailureKind::NothingToCommit)
    );

    let branch = fixture
        .runtime
        .git_diff(thread_id.clone(), DiffScope::Branch)
        .await
        .unwrap();
    assert_eq!(branch.against.as_deref(), Some("origin/main"));
    assert_eq!(branch.commits, Some(2), "counted with the files");
    assert_eq!(empty.commits, None);
    assert_eq!(
        listed(&branch),
        [
            (FileChange::Modified, None, "bin.dat"),
            (FileChange::Added, None, "in.rs"),
            (FileChange::Added, None, "new/dir/n.txt"),
            (FileChange::Added, None, "notes.txt"),
            (FileChange::Deleted, None, "out.rs"),
            (FileChange::Renamed, Some("old.rs"), "renamed.rs"),
            (FileChange::Modified, None, "src/lib.rs"),
        ]
    );
}

#[tokio::test]
async fn paths_are_named_from_the_project_at_any_depth() {
    let temp = tempfile::tempdir().unwrap();
    let (repo, _remote) = repository(temp.path());
    git(&repo, &["switch", "-q", "-c", "feature"]);
    write_files(
        &repo,
        &[("a/b/deep.txt", "deep\n"), ("a/shallow.txt", "shallow\n")],
    );
    let deep = repo.join("a/b");

    let from_deep = git::diff(&deep, DiffScope::Uncommitted).await.unwrap();
    assert_eq!(listed(&from_deep), [(FileChange::Added, None, "deep.txt")]);
    assert!(
        from_deep
            .patch
            .starts_with("diff --git a/deep.txt b/deep.txt\n")
    );
    assert_eq!(git::status(&deep).await.unwrap().changed_files, 1);
    let from_top = git::diff(&repo, DiffScope::Uncommitted).await.unwrap();
    assert_eq!(
        listed(&from_top),
        [
            (FileChange::Added, None, "a/b/deep.txt"),
            (FileChange::Added, None, "a/shallow.txt"),
        ]
    );
    assert_eq!(git::status(&repo).await.unwrap().changed_files, 2);

    let checkout = Checkout {
        cwd: &deep,
        branch: Some("feature"),
    };
    git::commit(checkout, "Add deep", &[], false, None)
        .await
        .unwrap();
    assert_eq!(
        git(&repo, &["show", "--format=", "--name-only", "HEAD"]),
        "a/b/deep.txt"
    );
    assert_eq!(git(&repo, &["status", "--porcelain"]), "?? a/shallow.txt");
    let nothing = git::commit(checkout, "Again", &[], false, None).await;
    assert_eq!(nothing.unwrap_err().kind, GitFailureKind::NothingToCommit);
    let empty = git::diff(&deep, DiffScope::Uncommitted).await.unwrap();
    assert!(empty.files.is_empty() && empty.patch.is_empty() && !empty.truncated);

    let top = Checkout {
        cwd: &repo,
        branch: Some("feature"),
    };
    git::commit(top, "Add shallow", &[], false, None)
        .await
        .unwrap();
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");
    let branch = git::diff(&deep, DiffScope::Branch).await.unwrap();
    assert_eq!(listed(&branch), [(FileChange::Added, None, "deep.txt")]);
}
