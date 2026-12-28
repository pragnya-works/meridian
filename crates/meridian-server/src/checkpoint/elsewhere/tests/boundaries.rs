use super::{Case, git, write};
use crate::checkpoint::Turn;
use crate::checkpoint::elsewhere::{Inside, MAX_RECORDED, Origin, Surroundings, origin, real};
use crate::checkpoint::evidence::Evidence;
use meridian_core::ids::{RunId, ThreadId};
use std::time::SystemTime;

#[test]
fn only_so_many_worktrees_are_recorded_and_the_threads_own_come_first() {
    let mut case = Case::new();
    for index in 0..MAX_RECORDED {
        case.worktree(&format!("w{index:02}"));
    }
    let used = case.worktree("used");
    std::fs::create_dir(case.home.join("managed")).unwrap();
    let managed = real(&case.worktree("managed/other-thread"));
    let earlier = RunId::new();
    case.worked(&earlier, &used);
    let evidence = Evidence::of_thread(case.items.iter(), &case.app);
    let inside = [Inside {
        key: String::new(),
        path: case.app.clone(),
    }];
    let folder = case.home.join("managed");
    let around = Surroundings::new(&case.app, Some(&folder), &evidence, &inside);
    let (record, skipped) = around.to_record();
    assert_eq!(record.len(), MAX_RECORDED);
    assert_eq!(record[0].path, used);
    assert_eq!(skipped.len(), 1);
    assert!(!record.iter().any(|repository| repository.path == managed));
    assert!(!skipped.contains(&managed));

    let left_out = skipped.into_iter().next().unwrap();
    let run = RunId::new();
    case.before(&run);
    case.worked(&run, &left_out);
    let error = case.after(&run).error.unwrap();
    assert!(error.contains("too many worktrees"), "{error}");
}

#[test]
fn deleting_a_thread_removes_what_it_recorded_elsewhere() {
    let mut case = Case::new();
    let fix = case.worktree("fix");
    let run = RunId::new();
    case.before(&run);
    case.worked(&run, &fix);
    case.after(&run);
    let root = case.home.join("data").join(case.project.as_str());
    assert!(root.join("git").exists());
    case.store
        .delete_thread(&case.project, &case.thread, None)
        .unwrap();
    assert!(!root.exists(), "nothing refers to the snapshots any more");
}

#[cfg(unix)]
#[test]
fn the_snapshot_folder_is_private_even_when_only_another_repository_is_recorded() {
    use std::os::unix::fs::PermissionsExt;
    let mut case = Case::new();
    let fix = case.worktree("fix");
    let run = RunId::new();
    case.worked(&run, &fix);
    let evidence = Evidence::of_thread(case.items.iter(), &case.app);
    let gone = case.home.join("gone");
    case.store.capture_baseline(&Turn {
        project_id: &case.project,
        workspace_root: gone.to_str().unwrap(),
        thread_id: &case.thread,
        run_id: &run,
        evidence: &evidence,
        managed_worktrees: None,
    });
    let data = std::fs::metadata(case.home.join("data")).unwrap();
    assert_eq!(data.permissions().mode() & 0o777, 0o700);
}

#[test]
fn a_file_another_thread_saw_become_ignored_is_not_called_deleted() {
    let case = Case::new();
    write(&case.app, ".env", "KEY=secret\n");
    let run = RunId::new();
    case.before(&run);
    write(&case.app, ".gitignore", ".env\n");
    let other = ThreadId::new();
    case.take(&other, &RunId::new(), &Evidence::default(), false);
    let capture = case.after(&run);
    assert_eq!(case.paths(&capture), [".gitignore"]);
    assert!(!capture.diff.unwrap().contains("KEY=secret"));
}

#[cfg(unix)]
#[test]
fn a_worktree_reached_through_a_link_is_the_same_worktree() {
    let mut case = Case::new();
    let fix = case.worktree("fix");
    std::os::unix::fs::symlink(&fix, case.home.join("alias")).unwrap();
    let run = RunId::new();
    case.before(&run);
    write(&fix, "b.txt", "two\n");
    let alias = case.home.join("alias");
    case.worked(&run, &alias);
    assert_eq!(case.paths(&case.after(&run)), ["fix/b.txt"]);
}

#[cfg(unix)]
#[test]
fn a_worktree_with_a_line_break_in_its_name_is_found() {
    let mut case = Case::new();
    let odd = case.home.join("odd\nname");
    git(
        &case.app,
        &["worktree", "add", "-q", "-b", "odd", odd.to_str().unwrap()],
    );
    let run = RunId::new();
    case.before(&run);
    write(&odd, "b.txt", "two\n");
    case.worked(&run, &odd);
    assert_eq!(case.paths(&case.after(&run)), ["odd\nname/b.txt"]);
}

#[test]
fn a_folder_that_replaces_a_file_in_a_new_worktree_reports_both() {
    let mut case = Case::new();
    let run = RunId::new();
    case.before(&run);
    let fix = case.worktree("fix");
    std::fs::remove_file(fix.join("a.txt")).unwrap();
    write(&fix, "a.txt/x", "inside\n");
    case.worked(&run, &fix);
    assert_eq!(case.paths(&case.after(&run)), ["fix/a.txt", "fix/a.txt/x"]);
}

#[test]
fn a_large_file_in_a_new_worktree_is_never_shown_by_content() {
    let mut case = Case::new();
    case.store.limits.file_bytes = 64;
    let original = "original line\n".repeat(10);
    write(&case.app, "big.txt", &original);
    git(&case.app, &["add", "."]);
    git(&case.app, &["commit", "-qm", "big"]);
    let run = RunId::new();
    case.before(&run);
    let fix = case.worktree("fix");
    write(&fix, "big.txt", &format!("{original}more\n"));
    case.worked(&run, &fix);
    let capture = case.after(&run);
    assert_eq!(case.paths(&capture), ["fix/big.txt"]);
    let diff = capture.diff.unwrap();
    assert!(!diff.contains("original line"), "{diff}");
}

#[cfg(unix)]
#[test]
fn an_owners_ignore_rule_covers_names_with_line_breaks() {
    let case = Case::new();
    write(&case.app, ".git/info/exclude", "*.local\n");
    let run = RunId::new();
    case.before(&run);
    write(&case.app, "plain.local", "secret\n");
    write(&case.app, "line\nname.local", "secret\n");
    assert!(case.after(&run).files.is_empty());
}

#[test]
fn a_checkout_with_an_impossible_reflog_time_has_no_known_origin() {
    let case = Case::new();
    let since = SystemTime::UNIX_EPOCH;
    assert!(matches!(
        origin(&case.app, since),
        Some(Origin::Empty | Origin::Commit(_))
    ));
    let log = case.app.join(".git/logs/HEAD");
    let zero = "0".repeat(40);
    for seconds in [i64::MAX as u64, u64::MAX] {
        let line = format!("{zero} {zero} Dev <dev@example.com> {seconds} +0000\tclone: x\n");
        std::fs::write(&log, line).unwrap();
        assert_eq!(origin(&case.app, since), None, "{seconds}");
    }
}
