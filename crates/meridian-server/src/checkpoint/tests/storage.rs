use super::{Case, git_in, turn};
use crate::checkpoint::staging::LIMITS;
use meridian_core::ids::{RunId, ThreadId};
use std::path::{Path, PathBuf};
use std::process::Command;

fn shadow(case: &Case) -> PathBuf {
    case.data.join(case.project.as_str()).join("git")
}

fn holds(repo: &Path, object: &str) -> bool {
    let mut command = Command::new("git");
    command
        .arg("--git-dir")
        .arg(repo)
        .args(["cat-file", "-e", object]);
    for key in crate::git::SCRUBBED_ENV {
        command.env_remove(key);
    }
    command.status().unwrap().success()
}

fn blob(case: &Case, path: &str) -> String {
    git_in(&case.workspace, &["hash-object", path])
        .trim()
        .to_owned()
}

#[test]
fn snapshot_repositories_keep_no_reflogs() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.baseline();
    case.write("a.txt", "two\n");
    assert_eq!(case.capture().error, None);
    assert!(!shadow(&case).join("logs").exists());
}

#[test]
fn a_deleted_thread_frees_its_snapshots_at_once() {
    let case = Case::new(LIMITS);
    case.write("shared.txt", "shared\n");
    case.write("secret.txt", "only the deleted thread saw this\n");
    let secret = blob(&case, "secret.txt");
    let shared = blob(&case, "shared.txt");
    case.baseline();
    std::fs::remove_file(case.workspace.join("secret.txt")).unwrap();
    let other = ThreadId::new();
    let kept = case.store.capture_baseline(&turn(
        &case.project,
        case.workspace.to_str().unwrap(),
        &other,
        &RunId::new(),
    ));
    assert_eq!(kept.error, None);
    let repo = shadow(&case);
    std::fs::create_dir_all(repo.join("logs/refs/heads")).unwrap();
    std::fs::write(repo.join("shallow.lock"), "").unwrap();
    std::fs::create_dir_all(repo.join("objects/pack")).unwrap();
    std::fs::write(repo.join("objects/pack/.tmp-1-pack-left.pack"), "left").unwrap();
    assert!(holds(&repo, &secret));

    case.store
        .delete_thread(&case.project, &case.thread, None)
        .unwrap();

    assert!(!holds(&repo, &secret));
    assert!(holds(&repo, &shared));
    assert!(holds(&repo, &kept.commit_id.unwrap()));
    assert!(!repo.join("logs").exists());
    assert!(!repo.join("shallow.lock").exists());
    assert!(!repo.join("objects/pack/.tmp-1-pack-left.pack").exists());
}

#[test]
fn deleting_a_thread_leaves_alone_the_repositories_it_never_used() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.baseline();
    let repo = shadow(&case);
    let loose = || {
        let dir = repo.to_str().unwrap();
        let counted = git_in(&case.workspace, &["--git-dir", dir, "count-objects"]);
        counted.split(' ').next().unwrap().parse::<u32>().unwrap()
    };
    let before = loose();
    assert!(before > 0);

    case.store
        .delete_thread(&case.project, &ThreadId::new(), None)
        .unwrap();

    assert_eq!(loose(), before);
}
