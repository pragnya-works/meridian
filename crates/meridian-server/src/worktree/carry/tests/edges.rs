use super::snapshot::files;
use super::{Stage, repository, run};
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::Path;

fn assert_copied_exactly(stage: &Stage) {
    let index = || fs::read(stage.repo.join(".git/index")).unwrap();
    let status = || run(&stage.repo, &["status", "--porcelain=v2", "-uall"]);
    let before = (index(), status(), files(&stage.repo));
    let source = ThreadId::new();
    let (waiting, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&source, Some(&stage.repo), &waiting).unwrap();
    stage.pin(&waiting, None, &grandchild).unwrap();
    assert_eq!(index(), before.0, "the index of the original is untouched");
    assert_eq!(status(), before.1);
    assert_eq!(files(&stage.repo), before.2);
    for fork in [waiting, grandchild] {
        let folder = stage.start(&fork).unwrap();
        assert_eq!(files(&folder), before.2);
    }
    stage.assert_no_records();
}

fn write(folder: &Path, name: &str, text: &str) {
    let path = folder.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

fn nested(folder: &Path, name: &str, committed: bool) {
    let path = folder.join(name);
    fs::create_dir_all(&path).unwrap();
    run(&path, &["init", "-q"]);
    write(&path, "payload", "inside");
    if committed {
        run(&path, &["config", "user.email", "test@example.com"]);
        run(&path, &["config", "user.name", "Test"]);
        run(&path, &["add", "payload"]);
        run(&path, &["commit", "-qm", "inside"]);
    }
}

#[test]
fn a_project_whose_only_commit_is_empty_can_still_be_branched() {
    for untracked in [false, true] {
        let stage = Stage::new();
        run(&stage.repo, &["rm", "-rq", "."]);
        run(&stage.repo, &["commit", "-qm", "empty"]);
        if untracked {
            write(&stage.repo, "new.txt", "new");
        }
        assert_copied_exactly(&stage);
    }
}

#[test]
fn a_project_with_every_file_deleted_stays_deleted_in_the_fork() {
    let stage = Stage::new();
    for name in ["edited.txt", "deleted.txt", "same.txt", ".gitignore"] {
        fs::remove_file(stage.repo.join(name)).unwrap();
    }
    assert_copied_exactly(&stage);
}

#[cfg(unix)]
#[test]
fn renames_type_changes_modes_and_binary_files_arrive_as_they_are() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let stage = Stage::new();
    let repo = &stage.repo;
    fs::rename(repo.join("same.txt"), repo.join("moved.txt")).unwrap();
    fs::remove_file(repo.join("edited.txt")).unwrap();
    write(repo, "edited.txt/now", "a folder");
    fs::write(repo.join("image.bin"), [0, 159, 146, 150, 0]).unwrap();
    write(repo, "run.sh", "#!/bin/sh\n");
    fs::set_permissions(repo.join("run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
    symlink("moved.txt", repo.join("link")).unwrap();
    symlink("nowhere", repo.join("dangling")).unwrap();
    fs::remove_file(repo.join("deleted.txt")).unwrap();
    symlink("moved.txt", repo.join("deleted.txt")).unwrap();
    assert_copied_exactly(&stage);
}

#[test]
fn a_merge_left_in_conflict_is_copied_with_its_markers() {
    let stage = Stage::new();
    let repo = &stage.repo;
    let commit = |text: &str| {
        write(repo, "edited.txt", text);
        run(repo, &["commit", "-qam", text]);
    };
    run(repo, &["checkout", "-qb", "other"]);
    commit("theirs");
    run(repo, &["checkout", "-q", "-"]);
    commit("ours");
    assert!(crate::worktree::git(repo, &["merge", "-q", "other"]).is_err());
    let marked = fs::read_to_string(repo.join("edited.txt")).unwrap();
    assert!(marked.contains("<<<<<<<"), "{marked}");
    let (_, fork) = stage.branch(&ThreadId::new(), Some(repo));
    assert_eq!(files(&fork), files(repo));
}

#[test]
fn strange_names_of_files_and_of_repositories_inside_are_all_copied() {
    let stage = Stage::new();
    for name in [
        "with space",
        "-dash",
        ":(colon)",
        "star*[a]?",
        "ü/é",
        "new\nline",
    ] {
        write(&stage.repo, name, name);
        nested(&stage.repo, &format!("repo-{name}"), true);
        nested(&stage.repo, &format!("{name}.d"), false);
    }
    assert_copied_exactly(&stage);
}

#[cfg(target_os = "linux")]
#[test]
fn names_that_are_not_utf8_do_not_stop_a_branch() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let stage = Stage::new();
    let name = OsStr::from_bytes(b"latin1-\xe9");
    fs::write(stage.repo.join(name), "bytes").unwrap();
    let inner = stage.repo.join(OsStr::from_bytes(b"repo-\xff"));
    fs::create_dir(&inner).unwrap();
    run(&inner, &["init", "-q"]);
    fs::write(inner.join(name), "inside").unwrap();
    assert_copied_exactly(&stage);
}

#[cfg(unix)]
#[test]
fn a_repository_that_took_the_place_of_a_tracked_entry_is_copied() {
    for (committed, link) in [(true, false), (false, false), (true, true), (false, true)] {
        let stage = Stage::new();
        let taken = stage.repo.join("vendor");
        if link {
            std::os::unix::fs::symlink("same.txt", &taken).unwrap();
        } else {
            fs::write(&taken, "a file").unwrap();
        }
        run(&stage.repo, &["add", "vendor"]);
        run(&stage.repo, &["commit", "-qm", "vendor"]);
        fs::remove_file(&taken).unwrap();
        nested(&stage.repo, "vendor", committed);
        assert_copied_exactly(&stage);
    }
}

#[test]
fn a_repository_that_replaced_a_tracked_file_is_copied_even_if_ignored() {
    let stage = Stage::new();
    write(&stage.repo, "vendor", "a file");
    run(&stage.repo, &["add", "vendor"]);
    run(&stage.repo, &["commit", "-qm", "vendor"]);
    fs::remove_file(stage.repo.join("vendor")).unwrap();
    write(&stage.repo, ".gitignore", "secret.env\nvendor\n");
    nested(&stage.repo, "vendor", true);
    assert_copied_exactly(&stage);
}

#[test]
fn a_repository_that_took_the_place_of_a_tracked_folder_is_copied_whole() {
    for committed in [true, false] {
        for keeps_a_name in [true, false] {
            let stage = Stage::new();
            write(&stage.repo, "lib/inner/one", "one");
            write(&stage.repo, "lib/two", "two");
            write(&stage.repo, ".gitignore", "secret.env\n*.log\n");
            run(&stage.repo, &["add", "lib", ".gitignore"]);
            run(&stage.repo, &["commit", "-qm", "lib"]);
            fs::remove_dir_all(stage.repo.join("lib")).unwrap();
            nested(&stage.repo, "lib", committed);
            write(
                &stage.repo,
                "lib/only.log",
                "ignored by the outer project alone",
            );
            if keeps_a_name {
                write(&stage.repo, "lib/two", "rewritten");
            }
            let (_, fork) = stage.branch(&ThreadId::new(), None);
            assert_eq!(files(&fork), files(&stage.repo));
            let history = ["-C", "lib", "log", "--all", "--format=%s"];
            assert_eq!(run(&fork, &history), run(&stage.repo, &history));
            let prefix = run(&fork.join("lib"), &["rev-parse", "--show-prefix"]);
            assert_eq!(prefix.trim(), "", "the folder is its own repository");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_project_whose_folder_name_ends_in_a_space_can_be_branched() {
    let stage = Stage::new();
    let spaced = stage.repo.with_file_name("spaced ");
    fs::rename(&stage.repo, &spaced).unwrap();
    let stage = Stage {
        repo: spaced,
        ..stage
    };
    write(&stage.repo, "unsaved", "here");
    let (_, fork) = stage.branch(&ThreadId::new(), Some(&stage.repo));
    assert_eq!(files(&fork), files(&stage.repo));
}

#[test]
fn a_committed_file_that_is_also_ignored_reaches_the_fork_as_it_is() {
    let stage = Stage::new();
    write(&stage.repo, "secret.env", "committed");
    run(&stage.repo, &["add", "--force", "secret.env"]);
    run(&stage.repo, &["commit", "-qm", "env"]);
    write(&stage.repo, "secret.env", "edited");
    assert_copied_exactly(&stage);
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_for_a_moment_does_not_cost_a_branch_its_files() {
    let stage = Stage::new();
    let reads = stage.repo.parent().unwrap().join("reads");
    let busy = |until: usize| {
        format!(
            "sh -c 'echo . >> {reads:?}; [ $(wc -l < {reads:?}) -gt {until} ] && cat'",
            reads = reads
        )
    };
    let filter = |clean: String| run(&stage.repo, &["config", "filter.busy.clean", &clean]);
    run(&stage.repo, &["config", "filter.busy.required", "true"]);
    run(&stage.repo, &["config", "filter.busy.smudge", "cat"]);
    write(
        &stage.repo,
        ".git/info/attributes",
        "edited.txt filter=busy\n",
    );
    write(&stage.repo, "edited.txt", "rewritten");

    filter(busy(1));
    let (_, fork) = stage.branch(&ThreadId::new(), Some(&stage.repo));
    let text = fs::read_to_string(fork.join("edited.txt")).unwrap();
    assert_eq!(text, "rewritten");

    fs::remove_file(&reads).unwrap();
    filter(busy(1000));
    let refused = stage.pin(&ThreadId::new(), Some(&stage.repo), &ThreadId::new());
    assert!(refused.is_err(), "a file that stays unreadable is reported");
    let attempts = fs::read_to_string(&reads).unwrap().lines().count();
    assert_eq!(attempts, 3, "and is not tried forever");
}

#[test]
fn a_repository_staged_as_a_bare_link_keeps_its_files() {
    let stage = Stage::new();
    nested(&stage.repo, "vendor", true);
    run(&stage.repo, &["add", "vendor"]);
    write(&stage.repo, "vendor/unsaved", "not committed inside");
    assert_copied_exactly(&stage);
}

#[cfg(unix)]
#[test]
fn copying_never_writes_through_a_tracked_link_that_points_outside() {
    let stage = Stage::new();
    let outside = stage.repo.parent().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink("../outside", stage.repo.join("deep")).unwrap();
    run(&stage.repo, &["add", "deep"]);
    run(&stage.repo, &["commit", "-qm", "link"]);
    fs::remove_file(stage.repo.join("deep")).unwrap();
    nested(&stage.repo, "deep/inner", true);
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(files(&fork), files(&stage.repo));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn line_ending_guards_do_not_stop_a_branch() {
    let stage = Stage::new();
    run(&stage.repo, &["config", "core.autocrlf", "true"]);
    run(&stage.repo, &["config", "core.safecrlf", "true"]);
    write(&stage.repo, "unix.txt", "a\nb\n");
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    let text = fs::read_to_string(fork.join("unix.txt")).unwrap();
    assert_eq!(text.replace('\r', ""), "a\nb\n");
}

#[test]
fn a_checked_out_submodule_stays_a_submodule() {
    let stage = Stage::new();
    let library = repository(&stage.repo.parent().unwrap().join("library"));
    let library = library.to_str().unwrap();
    let allow = "protocol.file.allow=always";
    run(
        &stage.repo,
        &["-c", allow, "submodule", "add", "-q", library, "mod"],
    );
    run(&stage.repo, &["commit", "-qm", "submodule"]);
    write(&stage.repo, "edited.txt", "new");
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(fs::read_to_string(fork.join("edited.txt")).unwrap(), "new");
    let tracked = run(&fork, &["ls-files", "-s", "mod"]);
    assert!(tracked.starts_with("160000"), "{tracked}");
    assert_eq!(run(&fork, &["status", "--porcelain", "mod"]), "");
}

#[test]
fn leftovers_that_only_look_like_repositories_do_not_stop_a_branch() {
    let stage = Stage::new();
    write(&stage.repo, "broken/.git", "gitdir: /nonexistent/nowhere\n");
    write(&stage.repo, "broken/kept", "kept");
    fs::create_dir_all(stage.repo.join("hollow/.git")).unwrap();
    write(&stage.repo, "hollow/kept", "kept");
    assert_copied_exactly(&stage);
}

#[test]
fn a_worktree_someone_made_inside_the_folder_becomes_a_repository_of_its_own() {
    let stage = Stage::new();
    run(
        &stage.repo,
        &["worktree", "add", "-q", "side", "-b", "side"],
    );
    let side = stage.repo.join("side");
    write(&side, "committed.txt", "in side");
    run(&side, &["add", "--all"]);
    run(&side, &["commit", "-qm", "in side"]);
    write(&side, "new.txt", "new");
    write(&side, "same.txt", "staged");
    run(&side, &["add", "same.txt"]);
    run(&stage.repo, &["worktree", "lock", "side"]);
    let look = |repository: &Path| {
        let status = run(repository, &["status", "--porcelain=v2", "--branch"]);
        let inner = repository.join("side");
        let changes = run(&inner, &["status", "--porcelain=v2", "--branch"]);
        (
            changes,
            run(&inner, &["log", "--format=%H"]),
            status.contains("? side/"),
        )
    };
    let expected = look(&stage.repo);
    assert!(expected.2);
    let (child, grandchild) = (ThreadId::new(), ThreadId::new());
    stage.pin(&ThreadId::new(), None, &child).unwrap();
    stage.pin(&child, None, &grandchild).unwrap();
    for fork in [child, grandchild] {
        let fork = stage.start(&fork).unwrap();
        assert_eq!(files(&fork), files(&stage.repo));
        assert_eq!(look(&fork), expected);
        let copy = fork.join("side");
        assert!(copy.join(".git").is_dir(), "never a second checkout");
        run(&copy, &["commit", "-qm", "in the branch"]);
        run(&copy, &["fsck", "--strict"]);
        assert_eq!(look(&stage.repo), expected, "the original did not move");
    }
}

#[test]
fn committed_and_moved_repositories_inside_keep_their_files() {
    let stage = Stage::new();
    nested(&stage.repo, "vendor", true);
    run(&stage.repo, &["add", "vendor"]);
    run(&stage.repo, &["commit", "-qm", "bare link"]);
    write(&stage.repo, "vendor/unsaved", "not committed inside");
    assert_copied_exactly(&stage);
    run(&stage.repo, &["mv", "vendor", "moved"]);
    assert_copied_exactly(&stage);
    write(&stage.repo, ".gitignore", "secret.env\nmoved\n");
    assert_copied_exactly(&stage);
}

#[cfg(unix)]
#[test]
fn a_link_git_was_told_to_overlook_is_never_written_through() {
    let stage = Stage::new();
    let outside = stage.repo.parent().unwrap().join("outside");
    fs::create_dir(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, stage.repo.join("deep")).unwrap();
    run(&stage.repo, &["add", "deep"]);
    run(&stage.repo, &["commit", "-qm", "link"]);
    run(&stage.repo, &["update-index", "--assume-unchanged", "deep"]);
    fs::remove_file(stage.repo.join("deep")).unwrap();
    nested(&stage.repo, "deep/inner", true);
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(files(&fork), files(&stage.repo));
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
}

#[test]
fn a_vendored_folder_git_still_takes_for_a_repository_keeps_its_files() {
    let stage = Stage::new();
    nested(&stage.repo, "vendor", true);
    nested(&stage.repo, "outer", true);
    let inner = stage.repo.join("outer");
    nested(&inner, "deeper", true);
    run(&inner, &["add", "deeper"]);
    run(&inner, &["commit", "-qm", "bare link"]);
    run(&stage.repo, &["add", "vendor"]);
    run(&stage.repo, &["commit", "-qm", "bare link"]);
    fs::remove_dir_all(stage.repo.join("vendor/.git")).unwrap();
    fs::remove_dir_all(inner.join("deeper/.git")).unwrap();
    write(&stage.repo, "vendor/secret.env", "token");
    assert_eq!(run(&stage.repo, &["status", "--porcelain", "vendor"]), "");
    assert_copied_exactly(&stage);
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert!(
        !fork.join("vendor/secret.env").exists(),
        "ignored files stay put"
    );
}
