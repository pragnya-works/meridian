use super::{Case, git_in, turn};
use crate::checkpoint::index_path;
use crate::checkpoint::staging::LIMITS;
use meridian_core::ids::{RunId, ThreadId};
use std::path::PathBuf;
use tempfile::tempdir;

pub(super) fn config(case: &Case, key: &str, value: &str) {
    let repo = case.data.join(case.project.as_str()).join("git");
    git_in(&repo, &["config", key, value]);
}

fn staging_index(case: &Case) -> PathBuf {
    index_path(
        &case.data.join(case.project.as_str()).join("git"),
        case.workspace.to_str().unwrap(),
    )
}

#[test]
fn a_broken_staging_index_is_rebuilt() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.baseline();
    let mut lock = staging_index(&case).into_os_string();
    lock.push(".lock");
    std::fs::write(&lock, "").unwrap();
    case.write("a.txt", "two\n");
    let locked = case.capture();
    assert_eq!(locked.error, None);
    assert_eq!(Case::paths(&locked), ["a.txt"]);

    std::fs::write(staging_index(&case), "damaged").unwrap();
    case.write("a.txt", "three\n");
    let damaged = case.capture();
    assert_eq!(damaged.error, None);
    assert_eq!(Case::paths(&damaged), ["a.txt"]);
}

#[test]
fn deleting_a_thread_does_not_break_the_folders_other_threads() {
    let case = Case::new(LIMITS);
    let write_old = |name: &str, text: &str| {
        case.write(name, text);
        std::fs::File::options()
            .write(true)
            .open(case.workspace.join(name))
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
    };
    write_old("a.txt", "one\n");
    case.baseline();
    write_old("only-in-the-deleted-thread.txt", "two\n");
    let other = ThreadId::new();
    let workspace = case.workspace.to_str().unwrap();
    let capture = case
        .store
        .capture(&turn(&case.project, workspace, &other, &RunId::new()));
    assert_eq!(capture.error, None);
    case.store
        .delete_thread(&case.project, &other, None)
        .unwrap();
    let repo = case.data.join(case.project.as_str()).join("git");
    git_in(&repo, &["gc", "--quiet", "--prune=now"]);
    case.write("a.txt", "three\n");
    let capture = case.capture();
    assert_eq!(capture.error, None);
    assert_eq!(
        Case::paths(&capture),
        ["a.txt", "only-in-the-deleted-thread.txt"]
    );
}

#[test]
fn a_file_ignored_later_leaves_the_snapshot_and_is_not_called_deleted() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.write(".env", "KEY=old\n");
    case.write("cache/deep/file", "x\n");
    case.write("gone.log", "x\n");
    case.baseline();
    case.write(".gitignore", ".env\ncache/\n*.log\n");
    case.write(".env", "KEY=new-secret\n");
    std::fs::remove_file(case.workspace.join("gone.log")).unwrap();
    let capture = case.capture();
    assert_eq!(capture.error, None);
    assert_eq!(Case::paths(&capture), [".gitignore", "gone.log"]);
    assert!(!capture.diff.as_deref().unwrap().contains("KEY="));
    case.write(".env", "KEY=newer\n");
    assert!(case.capture().files.is_empty());
}

#[test]
fn rules_outside_the_workspaces_gitignore_files_apply() {
    let temp = tempdir().unwrap();
    let outer = temp.path().join("outer");
    let mut case = Case::new(LIMITS);
    case.workspace = outer.join("app");
    std::fs::create_dir_all(&case.workspace).unwrap();
    git_in(&outer, &["init", "-q"]);
    std::fs::write(outer.join(".gitignore"), "/app/top*\n").unwrap();
    std::fs::create_dir_all(outer.join(".git/info")).unwrap();
    std::fs::write(outer.join(".git/info/exclude"), "private\n").unwrap();
    case.baseline();
    case.write("top [1] secret", "x\n");
    case.write("private", "x\n");
    case.write("seen.txt", "x\n");
    let capture = case.capture();
    assert_eq!(capture.error, None);
    assert_eq!(Case::paths(&capture), ["seen.txt"]);

    std::fs::write(outer.join(".gitignore"), "*\n").unwrap();
    case.write("more.txt", "x\n");
    assert!(Case::paths(&case.capture()).contains(&"more.txt"));
}

#[cfg(unix)]
#[test]
fn unreadable_files_and_folders_do_not_fail_the_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new(LIMITS);
    case.baseline();
    case.write("ok.txt", "x\n");
    case.write("locked.txt", "x\n");
    case.write("locked/inside.txt", "x\n");
    let mode = |name: &str, mode| {
        let path = case.workspace.join(name);
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode("locked.txt", 0);
    mode("locked", 0);
    let capture = case.capture();
    mode("locked", 0o755);
    assert_eq!(capture.error, None);
    let paths = Case::paths(&capture);
    assert!(paths.contains(&"ok.txt") && paths.contains(&"locked.txt"));
}

#[cfg(unix)]
#[test]
fn other_users_cannot_enter_the_snapshot_folder() {
    use std::os::unix::fs::PermissionsExt;
    let case = Case::new(LIMITS);
    std::fs::create_dir_all(&case.data).unwrap();
    std::fs::set_permissions(&case.data, std::fs::Permissions::from_mode(0o755)).unwrap();
    case.baseline();
    let mode = std::fs::metadata(&case.data).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o700);
}
