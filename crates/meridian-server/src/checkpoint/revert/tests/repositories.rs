use super::{Case, files, git};
use crate::checkpoint::revert::*;
use FileChange::Restore;
use meridian_core::revert::FileChange;

#[test]
fn a_folder_that_is_not_a_repository_works_the_same() {
    let mut case = Case::plain();
    case.write("node_modules/x/index.js", "dependency\n");
    case.turn(|case| {
        case.write("a.txt", "two\n");
        case.write("node_modules/x/index.js", "changed\n");
    });
    assert_eq!(case.revert(0).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("node_modules/x/index.js"), "changed\n");
}

#[test]
fn repositories_inside_the_folder_are_reverted_too() {
    let mut case = Case::new();
    case.write("vendor/lib/x.txt", "one\n");
    case.write("vendor/lib/deep/er/y.txt", "one\n");
    git(&case.app.join("vendor/lib"), &["init", "-q"]);
    git(&case.app.join("vendor/lib/deep/er"), &["init", "-q"]);
    case.turn(|case| {
        case.write("vendor/lib/x.txt", "two\n");
        case.write("vendor/lib/deep/er/y.txt", "two\n");
        case.write("vendor/lib/deep/er/z.txt", "new\n");
    });
    case.turn(|case| case.write("vendor/lib/deep/er/y.txt", "three\n"));
    let expected = [
        "vendor/lib/deep/er/y.txt",
        "vendor/lib/deep/er/z.txt",
        "vendor/lib/x.txt",
    ];
    assert_eq!(case.revert(0).files, expected);
    assert_eq!(case.read("vendor/lib/x.txt"), "one\n");
    assert_eq!(case.read("vendor/lib/deep/er/y.txt"), "one\n");
    assert!(!case.exists("vendor/lib/deep/er/z.txt"));
    assert_eq!(case.undo(0).files, expected);
    assert_eq!(case.read("vendor/lib/deep/er/y.txt"), "three\n");
    case.turn(|case| case.write("vendor/lib/x.txt", "four\n"));
    assert_eq!(case.turns[2].files.len(), 1);
}

#[test]
fn a_repository_the_turn_created_stays() {
    let mut case = Case::new();
    case.turn(|case| {
        case.write("fresh/main.rs", "fn main() {}\n");
        git(&case.app.join("fresh"), &["init", "-q"]);
        case.write("a.txt", "two\n");
    });
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(
        preview.kept,
        [KeptFile {
            path: "fresh/main.rs".into(),
            reason: KeptReason::NotRecorded
        }]
    );
    case.revert(0);
    assert!(case.exists("fresh/main.rs") && case.exists("fresh/.git"));
}

#[test]
fn a_file_now_inside_another_repository_stays() {
    let mut case = Case::new();
    case.turn(|case| case.write("part/x.txt", "new\n"));
    git(&case.app.join("part"), &["init", "-q"]);
    let preview = case.preview(0);
    assert_eq!(files(&preview), []);
    assert!(preview.kept.is_empty(), "already gone from this repository");
    case.turn(|case| case.remove("src/lib.rs"));
    case.write("src/other.rs", "mine\n");
    git(&case.app.join("src"), &["init", "-q"]);
    let preview = case.preview(1);
    assert_eq!(files(&preview), []);
    assert_eq!(preview.kept[0].reason, KeptReason::NotRecorded);
}

#[test]
fn a_corrupt_history_record_blocks_only_its_own_repository() {
    let mut case = Case::new();
    case.write("vendor/lib/x.txt", "one\n");
    git(&case.app.join("vendor/lib"), &["init", "-q"]);
    case.turn(|case| {
        case.write("a.txt", "agent\n");
        case.write("vendor/lib/x.txt", "keep\n");
    });
    let snapshot = &mut case.turns[0].repositories[0];
    let store = Base::bare(&case.store.repository(&case.project, &snapshot.key));
    let tree = format!("{}^{{tree}}", snapshot.after);
    snapshot.after = store
        .git_stdout(&["commit-tree", &tree, "-m", "Meridian-Record: {"], false)
        .unwrap();
    let preview = case.preview(0);
    assert_eq!(files(&preview), [("a.txt", Restore, false)]);
    assert_eq!(preview.kept.len(), 1);
    assert_eq!(preview.kept[0].path, "vendor/lib/x.txt");
    assert!(matches!(preview.kept[0].reason, KeptReason::Failed { .. }));
    case.revert(0);
    assert_eq!(case.read("a.txt"), "one\n");
    assert_eq!(case.read("vendor/lib/x.txt"), "keep\n");
}

#[test]
fn a_repository_put_back_in_the_folder_is_not_blamed_for_what_happened_while_away() {
    let mut case = Case::new();
    case.write("vendor/lib/x.txt", "one\n");
    let lib = case.app.join("vendor/lib");
    git(&lib, &["init", "-q"]);
    git(&lib, &["add", "."]);
    git(&lib, &["commit", "-qm", "start"]);
    case.turn(|case| case.write("vendor/lib/x.txt", "two\n"));
    let away = case.app.join("vendor/lib.bak");
    std::fs::rename(&lib, &away).unwrap();
    case.turn(|_| {});
    case.write("vendor/lib.bak/x.txt", "mine\n");
    case.write("vendor/lib.bak/new.txt", "mine\n");
    case.turn(|_| std::fs::rename(&away, &lib).unwrap());
    assert_eq!(files(&case.preview(2)), []);
    assert_eq!(case.read("vendor/lib/x.txt"), "mine\n");
}

#[test]
fn a_repository_git_cannot_read_does_not_disable_the_rest() {
    let mut case = Case::new();
    case.write("vendor/broken/.git", "gitdir: /nonexistent\n");
    case.write("vendor/broken/kept.txt", "one\n");
    case.turn(|case| case.write("a.txt", "agent\n"));
    assert_eq!(case.revert(0).files, ["a.txt"]);
    assert_eq!(case.read("a.txt"), "one\n");
}
