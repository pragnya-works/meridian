//! Links, permissions and names only Unix has.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn permissions_follow_the_snapshot_and_keep_the_rest() {
    let mut case = Case::new();
    case.write("run.sh", "#!/bin/sh\n");
    case.write("secret.txt", "one\n");
    set_mode(&case.app.join("run.sh"), 0o755);
    set_mode(&case.app.join("secret.txt"), 0o600);
    case.turn(|case| {
        set_mode(&case.app.join("run.sh"), 0o644);
        case.write("secret.txt", "two\n");
        set_mode(&case.app.join("a.txt"), 0o755);
    });
    assert_eq!(case.revert(0).files, ["a.txt", "run.sh", "secret.txt"]);
    assert_eq!(mode(&case.app.join("run.sh")), 0o755);
    assert_eq!(mode(&case.app.join("a.txt")), 0o644);
    assert_eq!(mode(&case.app.join("secret.txt")), 0o600);
}

#[test]
fn links_are_restored_as_links() {
    let mut case = Case::new();
    symlink("a.txt", case.app.join("link")).unwrap();
    symlink("nowhere", case.app.join("dangling")).unwrap();
    case.turn(|case| {
        case.remove("link");
        case.write("link", "a file now\n");
        case.remove("dangling");
        symlink("b.txt", case.app.join("new-link")).unwrap();
    });
    assert_eq!(case.revert(0).files, ["dangling", "link", "new-link"]);
    let to = |name: &str| std::fs::read_link(case.app.join(name)).unwrap();
    assert_eq!(to("link"), Path::new("a.txt"));
    assert_eq!(to("dangling"), Path::new("nowhere"));
    assert!(!case.exists("new-link"));
    assert_eq!(case.read("b.txt"), "one\n");
}

#[test]
fn nothing_is_written_through_a_link_out_of_the_folder() {
    let mut case = Case::new();
    let outside = case.home.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("lib.rs"), "not the project's\n").unwrap();
    case.turn(|case| case.write("src/lib.rs", "two\n"));
    std::fs::remove_dir_all(case.app.join("src")).unwrap();
    symlink(&outside, case.app.join("src")).unwrap();
    // The link itself gives way, and comes back.
    assert_eq!(
        files(&case.preview(0)),
        [("src", Delete, true), ("src/lib.rs", Recreate, true)]
    );
    case.revert(0);
    assert_eq!(case.read("src/lib.rs"), "one\n");
    assert_eq!(
        std::fs::read_to_string(outside.join("lib.rs")).unwrap(),
        "not the project's\n"
    );
    case.undo(0);
    assert_eq!(std::fs::read_link(case.app.join("src")).unwrap(), outside);
}

#[test]
fn a_link_swapped_in_midway_is_not_followed() {
    let mut case = Case::new();
    case.turn(|case| case.write("src/lib.rs", "two\n"));
    case.revert(0);
    let repositories = case.turns[0].revert.clone().unwrap().repositories;
    let outside = case.home.join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("lib.rs"), "two\n").unwrap();
    std::fs::remove_dir_all(case.app.join("src")).unwrap();
    symlink(&outside, case.app.join("src")).unwrap();
    let applied = case
        .store
        .resume_revert(case.workspace(), &case.turns[0], &repositories)
        .unwrap();
    assert_eq!(applied.files, [] as [&str; 0]);
    assert_eq!(applied.kept[0].reason, KeptReason::ChangedSince);
    assert_eq!(
        std::fs::read_to_string(outside.join("lib.rs")).unwrap(),
        "two\n"
    );
}

#[test]
fn a_folder_that_cannot_be_written_keeps_its_files_and_the_rest_goes_on() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("src/lib.rs", "two\n");
        case.write("a.txt", "two\n");
    });
    let locked = case.app.join("src");
    set_mode(&locked, 0o555);
    if std::fs::write(locked.join("probe"), "").is_ok() {
        // Running as root, whom permissions do not stop.
        return;
    }
    let applied = case.revert(0);
    set_mode(&locked, 0o755);
    assert_eq!(applied.files, ["a.txt"]);
    assert_eq!(applied.kept.len(), 1);
    assert!(matches!(applied.kept[0].reason, KeptReason::Failed { .. }));
    assert_eq!(case.read("src/lib.rs"), "two\n");
    let left = std::fs::read_dir(&locked).unwrap().count();
    assert_eq!(left, 1, "no scratch file stays behind");
}

#[test]
fn a_name_that_is_not_text_is_restored() {
    use std::os::unix::ffi::OsStrExt;
    let mut case = Case::new();
    let name = std::ffi::OsStr::from_bytes(b"caf\xe9.txt");
    if std::fs::write(case.app.join(name), "one\n").is_err() {
        // Not every disk takes such a name.
        return;
    }
    case.turn(|case| std::fs::write(case.app.join(name), "two\n").unwrap());
    case.revert(0);
    assert_eq!(
        std::fs::read_to_string(case.app.join(name)).unwrap(),
        "one\n"
    );
}
