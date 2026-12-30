use super::{Case, git_in, turn};
use crate::checkpoint::compaction::run_until;
use crate::checkpoint::staging::{Base, LIMITS};
use chrono::Utc;
use meridian_core::ids::{RunId, ThreadId};
use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::watch;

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

fn holding_a_secret() -> (Case, String, ThreadId) {
    let case = Case::new(LIMITS);
    case.write("secret.txt", "only the deleted thread saw this\n");
    let secret = blob(&case, "secret.txt");
    case.baseline();
    std::fs::remove_file(case.workspace.join("secret.txt")).unwrap();
    case.write("shared.txt", "shared\n");
    let other = ThreadId::new();
    let kept = case.store.capture_baseline(&turn(
        &case.project,
        case.workspace.to_str().unwrap(),
        &other,
        &RunId::new(),
    ));
    assert_eq!(kept.error, None);
    (case, secret, other)
}

#[test]
fn deletions_waiting_together_leave_repacking_to_the_last() {
    let (case, secret, _) = holding_a_secret();
    let waiting = case.store.queue_deletion(&case.project);
    case.store
        .delete_thread(&case.project, &case.thread, None)
        .unwrap();
    assert!(holds(&shadow(&case), &secret));
    drop(waiting);
    case.store
        .delete_thread(&case.project, &ThreadId::new(), None)
        .unwrap();
    assert!(!holds(&shadow(&case), &secret));
}

#[test]
fn a_store_that_is_shutting_down_leaves_repacking_for_the_next_sweep() {
    let (case, secret, other) = holding_a_secret();
    let (alive, shutdown) = watch::channel(());
    let stopping = case.store.clone().stopping_with(shutdown);
    drop(alive);
    stopping
        .delete_thread(&case.project, &case.thread, None)
        .unwrap();
    assert!(holds(&shadow(&case), &secret));
    let live = HashMap::from([(other, Vec::new())]);
    case.store.expire(Utc::now(), &live).unwrap();
    assert!(!holds(&shadow(&case), &secret));
}

#[cfg(unix)]
#[test]
fn a_repack_under_way_is_killed_when_the_store_shuts_down() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.baseline();
    let checks = Cell::new(0);
    let stopped = || checks.replace(checks.get() + 1) > 0;
    let started = Instant::now();
    let slow = ["-c", "alias.slow=!sleep 60", "slow"];
    let result = run_until(&Base::bare(&shadow(&case)), &slow, &stopped);
    assert!(result.is_err());
    assert!(started.elapsed() < Duration::from_secs(30));
}

#[test]
fn deleting_a_thread_named_like_a_pattern_leaves_the_others_alone() {
    let case = Case::new(LIMITS);
    case.write("a.txt", "one\n");
    case.baseline();
    let dir = shadow(&case).to_str().unwrap().to_owned();
    let listed = ["--git-dir", &dir, "for-each-ref", "--format=%(refname)"];
    let before = git_in(&case.workspace, &listed);
    assert!(!before.is_empty());
    let pattern = ThreadId::parse("thr_*").unwrap();
    case.store
        .delete_thread(&case.project, &pattern, None)
        .unwrap();
    assert_eq!(git_in(&case.workspace, &listed), before);
}

#[tokio::test]
async fn a_dropped_runtime_tells_its_snapshot_store_to_stop() {
    let temp = tempfile::tempdir().unwrap();
    let store = meridian_store::Store::open(temp.path().join("state.sqlite"))
        .await
        .unwrap();
    let providers = meridian_provider::ProviderRegistry::default();
    let data = temp.path().join("data");
    let runtime = crate::Runtime::with_workspace(store, providers, data, true)
        .await
        .unwrap();
    let checkpoints = runtime.workspace_effects.checkpoints.clone().unwrap();
    assert!(!checkpoints.stopped());
    drop(runtime);
    assert!(checkpoints.stopped());
}
