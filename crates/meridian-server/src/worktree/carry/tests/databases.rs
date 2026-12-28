use super::snapshot::files;
use super::{Stage, refuse, repository, run};
use crate::worktree::remove;
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::Path;

fn read(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

fn objects(repository: &Path) -> String {
    let args = ["cat-file", "--batch-all-objects", "--batch-check"];
    run(repository, &args)
}

fn commit_all(repository: &Path, message: &str) {
    run(repository, &["add", "--all"]);
    run(repository, &["commit", "-qm", message]);
}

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
fn a_checked_out_submodule_comes_along_with_its_edits_and_history() {
    let stage = Stage::new();
    let beside = |name: &str| stage.repo.with_file_name(name);
    let allow = "protocol.file.allow=always";
    let add = |into: &Path, from: &Path, name: &str| {
        let from = from.to_str().unwrap();
        run(into, &["-c", allow, "submodule", "add", "-q", from, name]);
        commit_all(into, name);
    };
    let deepest = repository(&beside("deepest"));
    let library = repository(&beside("library"));
    add(&library, &deepest, "deep");
    add(&stage.repo, &library, "mod");
    let update = ["submodule", "update", "-q", "--init", "--recursive"];
    run(&stage.repo, &[&["-c", allow][..], &update].concat());
    let module = stage.repo.join("mod");
    fs::write(module.join("edited.txt"), "edited inside").unwrap();
    fs::write(module.join("new.txt"), "new inside").unwrap();
    fs::write(module.join("deep/edited.txt"), "edited deeper").unwrap();
    run(&module, &["config", "user.email", "test@example.com"]);
    run(&module, &["config", "user.name", "Test"]);
    run(&module, &["commit", "-qam", "only here", "--allow-empty"]);
    fs::write(module.join("edited.txt"), "edited again").unwrap();

    let status = ["status", "--porcelain=v2", "--untracked-files=all"];
    let expected = (files(&stage.repo), run(&stage.repo, &status));
    let log = run(&module, &["log", "--format=%H"]);
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    for fork in [child, grandchild] {
        let folder = stage.start(&fork).unwrap();
        assert_eq!((files(&folder), run(&folder, &status)), expected);
        let copy = folder.join("mod");
        assert_eq!(run(&copy, &["log", "--format=%H"]), log);
        let staged = run(&folder, &["ls-files", "--stage", "mod"]);
        assert!(staged.starts_with("160000"), "{staged}");
        commit_all(&copy, "in the branch");
        run(&copy, &["fsck", "--strict"]);
        assert_eq!(run(&module, &["log", "--format=%H"]), log);
        remove(&folder).unwrap();
        assert!(!folder.exists());
    }
    assert_eq!(files(&stage.repo), expected.0);
}

#[test]
fn a_repository_inside_keeps_its_settings_but_not_what_is_only_passing() {
    let stage = Stage::new();
    fs::write(stage.repo.parent().unwrap().join("HEAD"), "a bare layout").unwrap();
    fs::create_dir(stage.repo.with_file_name("objects")).unwrap();
    let inner = repository(&stage.repo.join("vendor"));
    fs::write(inner.join("Cargo.lock"), "locked versions").unwrap();
    fs::write(inner.join("gc.pid"), "a file of theirs").unwrap();
    run(
        &inner,
        &["config", "remote.origin.url", "https://example.com/x"],
    );
    run(
        &inner,
        &["worktree", "add", "-q", "../../aside", "-b", "aside"],
    );
    let database = inner.join(".git");
    fs::write(database.join("hooks/post-commit"), "#!/bin/sh\n").unwrap();
    for passing in ["index.lock", "HEAD.lock", "gc.pid", "refs/heads/main.lock"] {
        fs::write(database.join(passing), "").unwrap();
    }
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    let copy = fork.join("vendor");
    assert_eq!(files(&fork), files(&stage.repo));
    assert_eq!(read(&copy.join("Cargo.lock")).unwrap(), "locked versions");
    let origin = run(&copy, &["config", "remote.origin.url"]);
    assert_eq!(origin.trim(), "https://example.com/x");
    assert!(copy.join(".git/hooks/post-commit").exists());
    let worktrees = run(&copy, &["worktree", "list"]);
    assert_eq!(worktrees.lines().count(), 1, "{worktrees}");
    commit_all(&copy, "nothing holds it back");
}

#[cfg(unix)]
#[test]
fn a_copy_is_never_easier_to_read_than_the_original() {
    use std::os::unix::fs::PermissionsExt;
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::create_dir(inner.join("private")).unwrap();
    fs::write(inner.join("private/key"), "secret").unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let kept = [
        ("vendor/private", 0o700),
        ("vendor/private/key", 0o600),
        ("vendor/.git", 0o700),
        ("vendor/.git/config", 0o600),
        ("vendor", 0o750),
    ];
    for (path, mode) in kept {
        fs::set_permissions(stage.repo.join(path), fs::Permissions::from_mode(mode)).unwrap();
    }
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    for fork in [child, grandchild] {
        let store = stage.roots.join(format!("{fork}.carry"));
        assert_eq!(
            mode(&store),
            0o700,
            "unsaved files wait where only the user can look"
        );
        let folder = stage.start(&fork).unwrap();
        for (path, expected) in kept {
            assert_eq!(mode(&folder.join(path)), expected, "{path}");
        }
    }
    let refused = ThreadId::new();
    refuse(&stage.roots, &refused, "no files").unwrap();
    assert_eq!(mode(&stage.roots.join(format!("{refused}.carry"))), 0o700);
}

#[test]
fn a_repository_that_borrows_objects_stands_on_its_own_in_a_branch() {
    for gone in [false, true] {
        let stage = Stage::new();
        let library = repository(&stage.repo.with_file_name("library"));
        let args = ["clone", "-q", "--shared", "../library", "vendor"];
        run(&stage.repo, &args);
        let list = stage.repo.join("vendor/.git/objects/info/alternates");
        fs::write(&list, "../../../../library/.git/objects\n").unwrap();
        fs::write(stage.repo.join("vendor/unsaved.txt"), "here").unwrap();
        run(&stage.repo.join("vendor"), &["log", "-1"]);
        if gone {
            fs::remove_dir_all(&library).unwrap();
        }
        let (_, fork) = stage.branch(&ThreadId::new(), None);
        let copy = fork.join("vendor");
        assert_eq!(read(&copy.join("unsaved.txt")).unwrap(), "here");
        if !gone {
            fs::remove_dir_all(&library).unwrap();
            run(&copy, &["fsck", "--strict"]);
            assert_eq!(run(&copy, &["log", "--format=%s"]).trim(), "base");
            assert!(!copy.join(".git/objects/info/alternates").exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn stored_history_is_shared_on_disk_but_files_never_are() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::create_dir(inner.join("objects")).unwrap();
    let own = inner.join("objects/read-only.txt");
    fs::write(&own, "theirs").unwrap();
    fs::set_permissions(&own, fs::Permissions::from_mode(0o444)).unwrap();
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    let same_file = |path: &str| {
        let inode = |top: &Path| fs::metadata(top.join("vendor").join(path)).unwrap().ino();
        inode(&stage.repo) == inode(&fork)
    };
    let head = run(&inner, &["rev-parse", "HEAD"]);
    let (folder, name) = head.trim().split_at(2);
    assert!(same_file(&format!(".git/objects/{folder}/{name}")));
    for path in [
        "objects/read-only.txt",
        "edited.txt",
        ".git/config",
        ".git/HEAD",
    ] {
        assert!(!same_file(path), "{path}");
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
