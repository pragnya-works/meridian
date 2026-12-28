use super::snapshot::files;
use super::{Stage, commit_all, objects, read, refuse, release, repository, run};
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::Path;

#[test]
fn unsaved_files_never_enter_the_users_repository() {
    let stage = Stage::new();
    fs::write(stage.repo.join("private.txt"), "not for Git").unwrap();
    fs::write(stage.repo.join("edited.txt"), "unsaved").unwrap();
    let before = objects(&stage.repo);
    let head = run(&stage.repo, &["rev-parse", "HEAD"]);
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    let kept = ["for-each-ref", "--format=%(objectname)", "refs/meridian"];
    assert_eq!(
        run(&stage.repo, &kept),
        head.repeat(2),
        "only its own commit"
    );
    assert_eq!(objects(&stage.repo), before);
    for fork in [child, grandchild] {
        let folder = stage.start(&fork).unwrap();
        assert_eq!(files(&folder), files(&stage.repo));
        assert_eq!(objects(&stage.repo), before);
        run(&folder, &["fsck", "--strict"]);
    }
    stage.assert_no_records();
}

#[test]
fn a_copy_that_failed_is_never_the_start_of_another_branch() {
    let stage = Stage::new();
    fs::write(stage.repo.join("edited.txt"), "unsaved").unwrap();
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    refuse(&stage.roots, &child, "only half of it was copied").unwrap();
    let refused = stage.pin(&child, None, &grandchild).unwrap_err();
    assert_eq!(refused, "only half of it was copied");
    assert!(stage.start(&grandchild).is_err());
}

#[cfg(unix)]
#[test]
fn a_copy_is_only_announced_once_every_file_is_there() {
    use std::os::unix::fs::PermissionsExt;
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::write(inner.join("unsaved.txt"), "inside").unwrap();
    let seen = stage.roots.with_file_name("seen");
    let hook = stage.repo.join(".git/hooks/reference-transaction");
    let look = format!(
        "#!/bin/sh\nfind '{}' -type f | sed 's/.*carry.//' >> '{}'\n",
        stage.roots.display(),
        seen.display()
    );
    fs::write(&hook, look).unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    for (source, fork) in [(&ThreadId::new(), &child), (&child, &grandchild)] {
        let _ = fs::remove_file(&seen);
        stage.pin(source, None, fork).unwrap();
        let seen = read(&seen).unwrap();
        let count = |file: &str| seen.lines().filter(|line| *line == file).count();
        assert!(count("nested/vendor/unsaved.txt") >= 1, "{seen}");
        assert!(count("nested/vendor/.git/HEAD") >= 1, "{seen}");
        if source != &child {
            assert_eq!(count("snapshot"), 0, "{seen}");
        }
    }
}

#[test]
fn a_waiting_branch_outlives_a_clean_up_of_the_users_repository() {
    let stage = Stage::new();
    fs::write(stage.repo.join("staged.txt"), "only staged").unwrap();
    fs::write(stage.repo.join("edited.txt"), "staged edit").unwrap();
    run(&stage.repo, &["add", "--all"]);
    run(&stage.repo, &["checkout", "-qb", "aside"]);
    fs::write(stage.repo.join("same.txt"), "committed aside").unwrap();
    run(&stage.repo, &["add", "--all"]);
    run(&stage.repo, &["commit", "-qm", "aside"]);
    let expected = files(&stage.repo);
    run(&stage.repo, &["checkout", "-q", "-"]);
    run(&stage.repo, &["checkout", "aside", "--", "."]);
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    run(&stage.repo, &["branch", "-qD", "aside"]);
    run(&stage.repo, &["reset", "-q", "--hard"]);
    run(&stage.repo, &["reflog", "expire", "--expire=all", "--all"]);
    run(&stage.repo, &["gc", "-q", "--prune=now"]);
    for fork in [child, grandchild] {
        let folder = stage.start(&fork).unwrap();
        assert_eq!(files(&folder), expected);
    }
}

fn assert_whole_after_cleaning(stage: &Stage) {
    fs::write(stage.repo.join("edited.txt"), "unsaved").unwrap();
    fs::write(stage.repo.join("staged.txt"), "staged").unwrap();
    run(&stage.repo, &["add", "staged.txt"]);
    let expected = files(&stage.repo);
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    run(&stage.repo, &["reset", "-q", "--hard"]);
    run(&stage.repo, &["prune", "--expire=now"]);
    for fork in [child, grandchild] {
        let folder = stage.start(&fork).unwrap();
        assert_eq!(files(&folder), expected);
        run(&folder, &["fsck"]);
    }
    stage.assert_no_records();
}

fn cloned(stage: Stage, args: &[&str], name: &str) -> Stage {
    let folder = stage.repo.parent().unwrap().to_owned();
    let url = format!("file://{}", stage.repo.display());
    let from = if args.contains(&"--shared") {
        "repo"
    } else {
        &url
    };
    run(&folder, &[&["clone", "-q"], args, &[from, name]].concat());
    let repo = folder.join(name);
    run(&repo, &["config", "user.email", "test@example.com"]);
    run(&repo, &["config", "user.name", "Test"]);
    Stage { repo, ..stage }
}

#[test]
fn a_project_that_borrows_objects_itself_can_be_branched() {
    let stage = cloned(Stage::new(), &["--shared"], "borrower");
    assert_whole_after_cleaning(&stage);
    let list = stage.repo.join(".git/objects/info/alternates");
    fs::write(list, "../../../repo/.git/objects\n").unwrap();
    assert_whole_after_cleaning(&stage);
}

#[test]
fn projects_that_hold_only_part_of_their_history_can_be_branched() {
    let stage = Stage::new();
    for round in ["two", "three"] {
        fs::write(stage.repo.join("same.txt"), round).unwrap();
        commit_all(&stage.repo, round);
    }
    run(&stage.repo, &["config", "uploadpack.allowFilter", "true"]);
    run(
        &stage.repo,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    let stage = cloned(stage, &["--depth=1"], "shallow");
    assert_whole_after_cleaning(&stage);
    let repo = stage.repo.with_file_name("repo");
    let stage = cloned(Stage { repo, ..stage }, &["--filter=blob:none"], "partial");
    assert_whole_after_cleaning(&stage);
}

#[cfg(unix)]
#[test]
fn a_project_folder_may_have_any_name() {
    for name in [
        "#quoted \"twice\"",
        "back\\slash",
        "two\nlines",
        "colon:here",
        "-dash",
    ] {
        let stage = Stage::new();
        let repo = stage.repo.with_file_name(name);
        fs::rename(&stage.repo, &repo).unwrap();
        assert_whole_after_cleaning(&Stage { repo, ..stage });
    }
}

#[test]
fn a_repository_with_longer_object_names_can_be_branched() {
    let stage = Stage::new();
    fs::remove_dir_all(stage.repo.join(".git")).unwrap();
    run(&stage.repo, &["init", "-q", "--object-format=sha256"]);
    run(&stage.repo, &["config", "user.email", "test@example.com"]);
    run(&stage.repo, &["config", "user.name", "Test"]);
    commit_all(&stage.repo, "base");
    assert_whole_after_cleaning(&stage);
}

#[cfg(unix)]
#[test]
fn only_what_waits_is_private_and_not_the_folder_worktrees_live_in() {
    use std::os::unix::fs::PermissionsExt;
    let mut stage = Stage::new();
    stage.roots = stage.roots.join("not made yet");
    let fork = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o077;
    assert_eq!(mode(&stage.roots.join(format!("{fork}.carry"))), 0);
    assert_eq!(mode(&stage.roots), mode(&stage.repo));
}

#[test]
fn a_copy_is_not_forgotten_while_its_repository_is_unknown() {
    let stage = Stage::new();
    let fork = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork).unwrap();
    let note = stage.roots.join(format!("{fork}.carry/repository"));
    let known = fs::read(&note).unwrap();
    fs::write(&note, b"\xff").unwrap();
    assert!(release(&stage.roots, &fork).is_err());
    assert!(note.exists(), "the next sweep can try again");
    fs::write(&note, known).unwrap();
    release(&stage.roots, &fork).unwrap();
    stage.assert_no_records();
}
