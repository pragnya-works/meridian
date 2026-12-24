use super::MAX_PATCH_BYTES;
use super::diff::{FileChange, clip_patch, parse_diff_files};
use super::failures::{classify_push_failure, strip_credentials};
use super::status::parse_status;
use meridian_core::git::GitFailureKind;
#[test]
fn porcelain_status_counts_changes_and_tracking() {
    let output = "# branch.oid 1234\0# branch.head feature\0# branch.upstream origin/feature\0\
                      # branch.ab +2 -1\0\
                      1 .M N... 100644 100644 100644 aa bb src/a b.rs\0\
                      2 R. N... 100644 100644 100644 aa bb R100 new.rs\0old.rs\0\
                      u UU N... 100644 100644 100644 100644 aa bb cc both.rs\0\
                      ? notes.md\0";
    let status = parse_status(output);
    assert_eq!(status.branch.as_deref(), Some("feature"));
    assert_eq!(status.head.as_deref(), Some("1234"));
    assert_eq!(status.upstream.as_deref(), Some("origin/feature"));
    assert_eq!((status.ahead, status.behind), (2, 1));
    assert_eq!(status.changed_files, 4);
    assert_eq!(status.conflicted_files, 1);

    let detached = parse_status("# branch.oid (initial)\0# branch.head (detached)\0");
    assert_eq!((detached.branch, detached.head), (None, None));
}

#[test]
fn diff_files_pair_names_with_line_counts() {
    let names = "M\0src/a b.rs\0R087\0old.rs\0new.rs\0A\0logo.png\0D\0gone.rs\0";
    let numstat = "3\t1\tsrc/a b.rs\0".to_owned()
        + "2\t2\t\0old.rs\0new.rs\0"
        + "-\t-\tlogo.png\0"
        + "0\t7\tgone.rs\0";
    let files = parse_diff_files(names, &numstat);
    assert_eq!(files.len(), 4);
    assert_eq!((files[0].added, files[0].removed), (3, 1));
    assert_eq!(files[1].change, FileChange::Renamed);
    assert_eq!(files[1].previous_path.as_deref(), Some("old.rs"));
    assert_eq!(files[1].path, "new.rs");
    assert_eq!((files[1].added, files[1].removed), (2, 2));
    assert!(files[2].binary);
    assert_eq!(files[3].change, FileChange::Deleted);
    assert_eq!(files[3].removed, 7);
}

#[test]
fn credentials_never_leave_a_remote_url() {
    assert_eq!(
        strip_credentials("https://x-access-token:ghp_secret@github.com/o/r.git"),
        "https://github.com/o/r.git"
    );
    assert_eq!(
        strip_credentials("git@github.com:o/r.git"),
        "git@github.com:o/r.git"
    );
    assert_eq!(
        strip_credentials("https://github.com/o/r"),
        "https://github.com/o/r"
    );
}

#[test]
fn push_failures_say_what_to_do_next() {
    let diverged = classify_push_failure(
        "To ../remote.git\n ! [rejected]        feature -> feature (fetch first)\nhint: Updates were rejected",
    );
    assert_eq!(diverged.kind, GitFailureKind::Diverged);
    assert_eq!(
        classify_push_failure(
            "fatal: could not read Username for 'https://github.com': terminal prompts disabled"
        )
        .kind,
        GitFailureKind::AuthRequired
    );
    assert_eq!(
        classify_push_failure("git@github.com: Permission denied (publickey).").kind,
        GitFailureKind::AuthRequired
    );
    assert_eq!(
        classify_push_failure(
            " ! [remote rejected] feature -> feature (pre-receive hook declined)"
        )
        .kind,
        GitFailureKind::PushRejected
    );
    assert_eq!(
        classify_push_failure("fatal: unable to access 'https://x/': Could not resolve host: x")
            .kind,
        GitFailureKind::Network
    );
}

#[test]
fn large_patches_are_cut_between_files() {
    let file = |name: &str| format!("diff --git a/{name} b/{name}\n+{}\n", "x".repeat(1024));
    let patch = (0..(MAX_PATCH_BYTES / 1024 + 8))
        .map(|index| file(&format!("f{index}")))
        .collect::<String>();
    let (clipped, truncated) = clip_patch(patch, MAX_PATCH_BYTES);
    assert!(truncated);
    assert!(clipped.len() <= MAX_PATCH_BYTES);
    assert!(clipped.ends_with('\n'));
    assert!(!clipped.ends_with("diff --git"));
}
