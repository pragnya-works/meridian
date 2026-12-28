use super::snapshot::files;
use super::{Stage, commit_all, objects, read, refuse, repository, run};
use crate::worktree::remove;
use meridian_core::ids::ThreadId;
use std::fs;
use std::path::Path;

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
fn a_repository_may_borrow_from_a_folder_with_any_name() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let stage = Stage::new();
    let library = repository(&stage.repo.with_file_name("library"));
    let args = ["clone", "-q", "--shared", "../library", "vendor"];
    run(&stage.repo, &args);
    let odd = library.with_file_name(OsStr::from_bytes(b"caf\xe9"));
    if fs::rename(&library, &odd).is_err() {
        return;
    }
    let list = stage.repo.join("vendor/.git/objects/info/alternates");
    let mut borrowed = b"../../../../caf\xe9/.git/objects".to_vec();
    borrowed.push(b'\n');
    fs::write(list, borrowed).unwrap();
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    fs::remove_dir_all(odd).unwrap();
    run(&fork.join("vendor"), &["fsck", "--strict"]);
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

#[cfg(unix)]
#[test]
fn a_repository_whose_parts_are_links_gets_parts_of_its_own() {
    use std::os::unix::fs::symlink;
    let stage = Stage::new();
    let shared = repository(&stage.repo.with_file_name("shared"));
    let inner = stage.repo.join("vendor");
    run(&stage.repo, &["clone", "-q", "../shared", "vendor"]);
    let database = inner.join(".git");
    for (part, target) in [
        (
            "objects",
            Path::new("../../../shared/.git/objects").to_owned(),
        ),
        ("config", shared.join(".git/config")),
    ] {
        let own = database.join(part);
        let _ = fs::remove_dir_all(&own).or_else(|_| fs::remove_file(&own));
        symlink(target, own).unwrap();
    }
    fs::write(inner.join("check.sh"), "#!/bin/sh\n").unwrap();
    symlink("../../check.sh", database.join("hooks/pre-commit")).unwrap();
    symlink("nowhere", database.join("dangling")).unwrap();
    let outside = stage.repo.with_file_name("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("diary"), "not for Git").unwrap();
    symlink(&outside, database.join("outside")).unwrap();
    symlink(outside.join("diary"), database.join("diary")).unwrap();
    let head = run(&inner, &["symbolic-ref", "HEAD"]);
    fs::remove_file(database.join("HEAD")).unwrap();
    symlink(head.trim(), database.join("HEAD")).unwrap();

    let before = (
        objects(&shared),
        run(&shared, &["config", "--list", "--local"]),
    );
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    let copy = fork.join("vendor");
    let kind = |part: &str| fs::symlink_metadata(copy.join(".git").join(part)).unwrap();
    assert!(kind("objects").is_dir() && kind("config").is_file());
    for unrelated in ["outside", "diary", "dangling"] {
        let copied = fs::symlink_metadata(copy.join(".git").join(unrelated));
        assert!(copied.is_err(), "{unrelated} is nothing Git stores in");
    }
    let hook = fs::read_link(copy.join(".git/hooks/pre-commit")).unwrap();
    assert_eq!(hook, Path::new("../../check.sh"));
    assert_eq!(run(&copy, &["symbolic-ref", "HEAD"]), head);
    fs::write(copy.join("new.txt"), "only in the branch").unwrap();
    run(&copy, &["config", "user.name", "Someone else"]);
    commit_all(&copy, "in the branch");
    let after = (
        objects(&shared),
        run(&shared, &["config", "--list", "--local"]),
    );
    assert_eq!(after, before, "nothing is written through a link");
}

#[test]
fn a_repository_that_cannot_stand_on_its_own_refuses_the_branch() {
    let stage = Stage::new();
    repository(&stage.repo.with_file_name("library"));
    let args = ["clone", "-q", "--shared", "../library", "vendor"];
    run(&stage.repo, &args);
    let inner = stage.repo.join("vendor");
    run(&inner, &["config", "pack.window", "nonsense"]);
    let pinned = stage.pin(&ThreadId::new(), None, &ThreadId::new());
    assert!(pinned.unwrap_err().contains("pack.window"));
}

#[test]
fn a_tracked_file_deleted_inside_does_not_count_as_a_change_while_copying() {
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::remove_file(inner.join("deleted.txt")).unwrap();
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(files(&fork), files(&stage.repo));
}

#[cfg(unix)]
#[test]
fn a_file_renamed_while_it_is_copied_is_found_under_its_new_name() {
    use std::os::unix::fs::PermissionsExt;
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    fs::write(inner.join("old name"), "kept").unwrap();
    let copied_first = repository(&inner.join("deeper"));
    let bin = stage.repo.with_file_name("monitor");
    let rename = format!(
        "#!/bin/sh\nmv '{0}/old name' '{0}/another name' 2>/dev/null\nprintf 'token\\0/\\0'\n",
        inner.display(),
    );
    fs::write(&bin, rename).unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let monitor = ["config", "core.fsmonitor", bin.to_str().unwrap()];
    run(&copied_first, &monitor);
    let fork = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork).unwrap();
    let kept = stage.roots.join(format!("{fork}.carry/nested/vendor"));
    let read = |name: &str| read(&kept.join(name));
    assert_eq!(read("another name").as_deref(), Some("kept"));
    assert_eq!(read("old name"), None);
}

#[cfg(unix)]
#[test]
fn links_that_lead_back_to_themselves_are_copied_at_most_once() {
    use std::os::unix::fs::symlink;
    let stage = Stage::new();
    let database = repository(&stage.repo.join("vendor")).join(".git");
    let aside = stage.repo.with_file_name("aside");
    fs::create_dir(&aside).unwrap();
    symlink("..", database.join("refs/up")).unwrap();
    symlink(".", database.join("objects/here")).unwrap();
    symlink(&aside, database.join("info/away")).unwrap();
    symlink(database.join("info"), aside.join("back")).unwrap();
    fs::write(aside.join("kept"), "").unwrap();
    let fork = ThreadId::new();
    stage.pin(&ThreadId::new(), None, &fork).unwrap();
    let store = stage.roots.join(format!("{fork}.carry/nested/vendor/.git"));
    assert!(store.join("info/away/kept").exists());
    assert!(!store.join("info/away/back/away").exists());
    assert!(!store.join("refs/up").exists() && !store.join("objects/here").exists());
}

#[cfg(unix)]
#[test]
fn sockets_and_pipes_are_passed_over() {
    use crate::worktree::carry::files::entry_over;
    use crate::worktree::carry::within::Within;
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    let _monitor = std::os::unix::net::UnixListener::bind(inner.join(".git/ipc")).unwrap();
    let pipe = inner.join(".git/info/pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    let copy = fork.join("vendor");
    assert!(!copy.join(".git/ipc").exists() && !copy.join(".git/info/pipe").exists());
    run(&copy, &["fsck", "--strict"]);
    for within in [Within::Files, Within::Database] {
        entry_over(&pipe, &copy.join(".git"), within).unwrap();
        assert!(copy.join(".git/HEAD").exists(), "nothing makes way for it");
    }
}

#[cfg(unix)]
#[test]
fn a_part_that_cannot_be_looked_at_is_never_left_out_silently() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let stage = Stage::new();
    let inner = repository(&stage.repo.with_file_name("other"));
    let side = stage.repo.join("side");
    let args = [
        "worktree",
        "add",
        "-q",
        side.to_str().unwrap(),
        "-b",
        "side",
    ];
    run(&inner, &args);
    let part = inner.join(".git/rr-cache");
    symlink("rr-cache", &part).unwrap();
    let pin = || stage.pin(&ThreadId::new(), None, &ThreadId::new());
    assert!(pin().unwrap_err().contains("rr-cache"));
    fs::remove_file(part).unwrap();
    pin().unwrap();

    let private = side.join("private");
    fs::create_dir_all(private.join("deeper")).unwrap();
    fs::write(private.join("deeper/key"), "secret").unwrap();
    run(&side, &["add", "private"]);
    fs::set_permissions(&private, fs::Permissions::from_mode(0o000)).unwrap();
    let holds_for_this_user = fs::read_dir(&private).is_err();
    let pinned = pin();
    fs::set_permissions(&private, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(pinned.is_err(), holds_for_this_user, "{pinned:?}");
}

#[cfg(unix)]
#[test]
fn a_tracked_folder_replaced_inside_a_repository_stays_replaced() {
    use std::os::unix::fs::symlink;
    let stage = Stage::new();
    let inner = repository(&stage.repo.join("vendor"));
    for folder in ["linked", "filed", "target"] {
        fs::create_dir(inner.join(folder)).unwrap();
        fs::write(inner.join(folder).join("same"), folder).unwrap();
    }
    commit_all(&inner, "folders");
    for folder in ["linked", "filed"] {
        fs::remove_dir_all(inner.join(folder)).unwrap();
    }
    symlink("target", inner.join("linked")).unwrap();
    fs::write(inner.join("filed"), "a file now").unwrap();
    let (_, fork) = stage.branch(&ThreadId::new(), None);
    assert_eq!(files(&fork), files(&stage.repo));
    let link = fs::read_link(fork.join("vendor/linked")).unwrap();
    assert_eq!(link, Path::new("target"));
}
