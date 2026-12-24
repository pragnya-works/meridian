use super::{Case, git_in};
use crate::checkpoint::staging::{LIMITS, Limits};

#[test]
fn files_over_the_size_limit_are_recorded_by_size() {
    let limit = 64;
    let case = Case::new(Limits {
        file_bytes: limit,
        ..LIMITS
    });
    case.write("small.bin", vec![b'a'; limit as usize]);
    case.baseline();
    case.write("small.bin", vec![b'b'; limit as usize]);
    case.write("big.bin", vec![b'c'; limit as usize + 1]);
    let capture = case.capture();
    assert_eq!(capture.error, None);
    assert_eq!(Case::paths(&capture), ["big.bin", "small.bin"]);
    let diff = capture.diff.as_deref().unwrap();
    assert!(
        diff.contains(&format!("+Size: {} bytes", limit + 1)),
        "{diff}"
    );
    assert!(
        !diff.contains(&"c".repeat(limit as usize)),
        "no content stored"
    );
    assert!(diff.contains(&format!("+{}", "b".repeat(limit as usize))));
    assert!(case.capture().files.is_empty());
    case.write("big.bin", vec![b'c'; limit as usize + 2]);
    assert_eq!(Case::paths(&case.capture()), ["big.bin"]);
    std::fs::remove_file(case.workspace.join("big.bin")).unwrap();
    let removed = case.capture();
    assert_eq!(Case::paths(&removed), ["big.bin"]);
    assert!(removed.files[0].removed_lines > 0);
}

#[test]
fn a_folder_with_too_many_changes_is_refused_at_the_limit() {
    let case = Case::new(Limits {
        changes: 3,
        ..LIMITS
    });
    for name in ["a", "b", "c"] {
        case.write(name, name);
    }
    case.baseline();
    for name in ["d", "e", "f"] {
        case.write(name, name);
    }
    assert_eq!(case.capture().error, None, "exactly at the limit is taken");
    for name in ["g", "h", "i", "j"] {
        case.write(name, name);
    }
    let refused = case.capture();
    assert!(
        refused
            .error
            .as_deref()
            .is_some_and(|error| error.contains("4 new or changed files")),
        "{refused:?}"
    );
}

#[test]
fn dependency_folders_stay_out_only_where_no_repository_says_otherwise() {
    let case = Case::new(LIMITS);
    case.write("plain/node_modules/pkg/index.js", "x\n");
    case.write("plain/dist/app.js", "x\n");
    case.write("plain/app.js", "x\n");
    case.write("repo/dist/app.js", "x\n");
    case.write("repo/node_modules/pkg/index.js", "x\n");
    git_in(&case.workspace.join("repo"), &["init", "-q"]);
    let first = case.capture();
    assert_eq!(first.error, None);
    assert_eq!(
        Case::paths(&first),
        [
            "plain/app.js",
            "repo/dist/app.js",
            "repo/node_modules/pkg/index.js"
        ]
    );
}

#[test]
fn unusual_file_names_are_named_plainly() {
    let case = Case::new(LIMITS);
    case.baseline();
    case.write("café menu.txt", "x\n");
    case.write("tab\there.txt", "x\n");
    let capture = case.capture();
    assert_eq!(Case::paths(&capture), ["café menu.txt", "tab\there.txt"]);
    assert!(capture.diff.as_deref().unwrap().contains("b/café menu.txt"));
}

#[test]
fn a_large_turn_keeps_every_file_but_cuts_the_patch() {
    let case = Case::new(Limits {
        diff_bytes: 2048,
        ..LIMITS
    });
    case.baseline();
    for index in 0..20 {
        case.write(&format!("f{index:02}.txt"), "line\n".repeat(50));
    }
    let capture = case.capture();
    assert_eq!(capture.files.len(), 20);
    let diff = capture.diff.as_deref().unwrap();
    assert!(diff.len() <= 2048);
    assert!(diff.starts_with("diff --git"));
    assert!(diff.matches("diff --git").count() < 20);
}

#[test]
fn a_renamed_file_is_listed_even_when_its_lines_are_cut() {
    let case = Case::new(Limits {
        diff_bytes: 1024,
        ..LIMITS
    });
    let body = (0..100).map(|n| format!("line {n}\n")).collect::<String>();
    case.write("z-old.txt", &body);
    case.baseline();
    std::fs::remove_file(case.workspace.join("z-old.txt")).unwrap();
    case.write("z-new.txt", format!("{body}edited\n"));
    case.write("a.txt", "filler\n".repeat(1000));
    let capture = case.capture();
    assert_eq!(Case::paths(&capture), ["a.txt", "z-new.txt", "z-old.txt"]);
    let diff = capture.diff.as_deref().unwrap();
    assert!(diff.len() <= 1024);
    let last = diff.lines().last().unwrap();
    assert!(
        diff.ends_with('\n') || ["+filler", "+edited", "-line 99"].contains(&last),
        "cut on a whole line: {last:?}"
    );
}

#[test]
fn a_large_file_is_found_under_any_name_and_in_place_of_a_folder() {
    let case = Case::new(Limits {
        file_bytes: 64,
        ..LIMITS
    });
    case.write("was-a-folder/x", "x\n");
    case.baseline();
    std::fs::remove_dir_all(case.workspace.join("was-a-folder")).unwrap();
    let large = "c".repeat(65);
    for name in [" leading space", " ", "was-a-folder", "comma,name"] {
        case.write(name, &large);
    }
    let capture = case.capture();
    assert_eq!(capture.error, None);
    assert_eq!(
        Case::paths(&capture),
        [
            " ",
            " leading space",
            "comma,name",
            "was-a-folder",
            "was-a-folder/x"
        ]
    );
    assert!(!capture.diff.as_deref().unwrap().contains(&large));
}

#[test]
fn one_huge_file_does_not_take_the_lines_of_the_files_after_it() {
    let case = Case::new(Limits {
        diff_bytes: 4096,
        ..LIMITS
    });
    case.baseline();
    case.write("a-bundle.js", "y".repeat(100_000));
    case.write("b-long.txt", "line\n".repeat(5000));
    case.write("c.rs", "fn c() {}\n");
    case.write("sub/d.rs", "fn d() {}\n");
    let capture = case.capture();
    assert_eq!(capture.files.len(), 4);
    let diff = capture.diff.as_deref().unwrap();
    assert!(diff.len() <= 4096, "{}", diff.len());
    assert!(diff.contains("+fn c() {}"), "{diff}");
    assert!(diff.contains("+fn d() {}"), "{diff}");
    assert!(diff.contains("a-bundle.js"), "{diff}");
}
