#![expect(clippy::disallowed_methods)]

use super::forks::{Stage, WRITTEN, git, open, read};
use meridian_core::domain::{ModelSelection, RunStatus, RuntimeMode, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{ForkPoint, OrchestrationCommand, Orchestrator};
use meridian_server::{CreateThreadInput, DispatchMessageInput, UpdateThreadInput};
use meridian_store::Store;
use std::path::{Path, PathBuf};
use tokio::sync::broadcast::error::RecvError;
use tokio::time::{Duration, timeout};

async fn unsaved_original(stage: &Stage) -> (ThreadId, PathBuf) {
    let original = stage.thread("first", true).await;
    let source = stage.folder(&original).await;
    tokio::fs::write(source.join("draft.txt"), "unsaved")
        .await
        .unwrap();
    tokio::fs::write(source.join("README.md"), "edited")
        .await
        .unwrap();
    (original, source)
}

async fn assert_given_files(stage: &Stage, fork: &ThreadId) {
    let folder = stage.folder(fork).await;
    assert_eq!(read(folder.join("draft.txt")), "unsaved");
    assert_eq!(read(folder.join("README.md")), "edited");
}

fn assert_no_copies_left(stage: &Stage) {
    let refs = git(&stage.repo(), &["for-each-ref", "refs/meridian/carry"]);
    assert_eq!(refs, "");
    let roots = stage.directory.path().join("data/worktrees");
    for entry in std::fs::read_dir(roots).unwrap() {
        let name = entry.unwrap().file_name();
        assert!(!name.to_string_lossy().contains("carry"), "{name:?}");
    }
}

async fn attempt(stage: &Stage, thread: &ThreadId) -> (RunStatus, String) {
    let turns = stage.state(thread).await.runs.len() + 1;
    stage
        .runtime
        .dispatch_message(DispatchMessageInput {
            thread_id: thread.clone(),
            message_id: MessageId::new(),
            text: "try".into(),
        })
        .await
        .unwrap();
    let ended = |state: &ThreadState| {
        state.runs.len() == turns && state.runs[turns - 1].status.is_terminal()
    };
    let state = stage.wait(thread, ended).await;
    let run = &state.runs[turns - 1];
    (run.status, run.error.clone().unwrap_or_default())
}

async fn restart(stage: &mut Stage, meanwhile: impl AsyncFnOnce(Store)) {
    let elsewhere = tempfile::tempdir().unwrap();
    let parked = open(elsewhere.path()).await;
    let mut events = stage.runtime.subscribe_events();
    drop(std::mem::replace(&mut stage.runtime, parked));
    let stopped = async { while !matches!(events.recv().await, Err(RecvError::Closed)) {} };
    timeout(Duration::from_secs(20), stopped).await.unwrap();
    let database = stage.directory.path().join("state.sqlite");
    meanwhile(Store::open(database).await.unwrap()).await;
    let directory = stage.directory.path().to_owned();
    stage.runtime = timeout(Duration::from_secs(20), open(&directory))
        .await
        .unwrap();
}

#[tokio::test]
async fn deleting_every_ancestor_of_a_waiting_fork_costs_it_no_files() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let child = stage.fork(&original).await;
    let grandchild = stage.fork(&child).await;
    let great = stage.fork(&grandchild).await;
    for ancestor in [&child, &original, &grandchild] {
        stage.delete(ancestor).await;
    }
    stage.say(&great, "alone now").await;
    assert_given_files(&stage, &great).await;
}

#[tokio::test]
async fn a_fork_made_while_its_fork_starts_gets_the_same_files() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    for _ in 0..4 {
        let child = stage.fork(&original).await;
        let (grandchild, ()) = tokio::join!(stage.fork(&child), stage.say(&child, "starting"));
        stage.say(&grandchild, "me too").await;
        assert_given_files(&stage, &child).await;
        assert_given_files(&stage, &grandchild).await;
    }
    assert_no_copies_left(&stage);
}

async fn listening_only(stage: &Stage, thread: &ThreadId) {
    let change = stage.runtime.update_thread(UpdateThreadInput {
        thread_id: thread.clone(),
        title: None,
        model_selection: Some(ModelSelection {
            provider_instance_id: "shell".into(),
            model: None,
            options: Default::default(),
        }),
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: None,
    });
    change.await.unwrap();
}

async fn isolate(stage: &Stage, thread: &ThreadId, isolated: bool) {
    let change = stage.runtime.update_thread(UpdateThreadInput {
        thread_id: thread.clone(),
        title: None,
        model_selection: None,
        runtime_mode: None,
        interaction_mode: None,
        worktree_isolation: Some(isolated),
    });
    change.await.unwrap();
}

#[tokio::test]
async fn what_a_branch_writes_never_reaches_a_branch_taken_from_it_before() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let child = stage.fork(&original).await;
    let grandchild = stage.fork(&child).await;
    stage.say(&child, "starting").await;
    let child = stage.folder(&child).await;
    assert_eq!(read(child.join(WRITTEN)), "starting");
    listening_only(&stage, &grandchild).await;
    stage.say(&grandchild, "look").await;
    assert_given_files(&stage, &grandchild).await;
    let grandchild = stage.folder(&grandchild).await;
    assert_eq!(read(grandchild.join(WRITTEN)), "first");
}

#[tokio::test]
async fn a_branch_that_worked_in_the_project_folder_leaves_its_first_copy_behind() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let fork = stage.fork(&original).await;
    isolate(&stage, &fork, false).await;
    stage.say(&fork, "in the project").await;
    tokio::fs::write(stage.repo().join("project.txt"), "made since")
        .await
        .unwrap();
    isolate(&stage, &fork, true).await;

    let onward = stage.fork(&fork).await;
    stage.say(&onward, "onward").await;
    let folder = stage.folder(&onward).await;
    assert_eq!(read(folder.join("project.txt")), "made since");
    assert!(!folder.join("draft.txt").exists());

    stage.say(&fork, "isolated again").await;
    let folder = stage.folder(&fork).await;
    assert!(!folder.join("draft.txt").exists());
    assert_eq!(read(folder.join("README.md")), "base");
    assert_no_copies_left(&stage);
}

#[tokio::test]
async fn a_branch_gets_the_project_files_even_if_its_original_is_gone_before_the_copy() {
    let mut stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let source = stage.fork(&original).await;
    isolate(&stage, &source, false).await;
    stage.say(&source, "in the project").await;
    tokio::fs::write(stage.repo().join("project.txt"), "made since")
        .await
        .unwrap();
    isolate(&stage, &source, true).await;
    let onward = ThreadId::new();
    let point = ForkPoint::After {
        run_id: stage.state(&source).await.runs[0].id.clone(),
    };
    let commands = [
        OrchestrationCommand::ThreadFork {
            command_id: CommandId::new(),
            thread_id: source.clone(),
            fork_id: onward.clone(),
            point,
        },
        OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: source.clone(),
            archived: true,
        },
        OrchestrationCommand::ThreadDelete {
            command_id: CommandId::new(),
            thread_id: source.clone(),
            archived_before: None,
        },
    ];
    restart(&mut stage, async |store| {
        for command in commands {
            let state = store.load_thread(source.clone()).await.unwrap();
            let decision = Orchestrator::decide(&state, &command, chrono::Utc::now()).unwrap();
            store.append_command(command, decision).await.unwrap();
        }
    })
    .await;
    stage.say(&onward, "onward").await;
    let folder = stage.folder(&onward).await;
    assert_eq!(read(folder.join("project.txt")), "made since");
    assert_eq!(read(folder.join("README.md")), "base");
    assert!(!folder.join("draft.txt").exists());
}

#[tokio::test]
async fn a_copy_left_behind_by_a_crash_is_dropped_on_the_next_turn() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let fork = stage.fork(&original).await;
    stage.say(&fork, "started").await;
    let left = format!("data/worktrees/{fork}.carry");
    let left = stage.directory.path().join(left);
    tokio::fs::create_dir_all(&left).await.unwrap();
    let repository = stage.repo().canonicalize().unwrap();
    let repository = repository.to_str().unwrap();
    tokio::fs::write(left.join("repository"), repository)
        .await
        .unwrap();
    let reference = format!("refs/meridian/carry/{fork}");
    git(&stage.repo(), &["update-ref", &reference, "HEAD"]);
    stage.say(&fork, "again").await;
    assert_no_copies_left(&stage);
    assert_given_files(&stage, &fork).await;
}

#[cfg(unix)]
#[tokio::test]
async fn a_checkout_that_failed_once_still_gets_every_file() {
    use std::os::unix::fs::PermissionsExt;
    for leave in ["", "rm -rf \"$PWD\""] {
        let stage = Stage::new().await;
        let (original, _) = unsaved_original(&stage).await;
        let fork = stage.fork(&original).await;
        let tripped = stage.directory.path().join("tripped");
        let tripped = tripped.display();
        let hook = stage.repo().join(".git/hooks/post-checkout");
        let script = format!(
            "#!/bin/sh\n[ -e '{tripped}' ] && exit 0\ntouch '{tripped}'\n{leave}\nexit 1\n"
        );
        tokio::fs::write(&hook, script).await.unwrap();
        std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (status, error) = attempt(&stage, &fork).await;
        assert_eq!(status, RunStatus::Failed, "{error}");
        assert_eq!(stage.summary(&fork).await.worktree_path, None);
        let (status, error) = attempt(&stage, &fork).await;
        assert_eq!(status, RunStatus::Completed, "{leave}: {error}");
        assert_given_files(&stage, &fork).await;
        assert_no_copies_left(&stage);
    }
}

#[tokio::test]
async fn a_fork_gets_the_files_of_repositories_inside_the_original() {
    let stage = Stage::new().await;
    let original = stage.thread("first", true).await;
    let source = stage.folder(&original).await;
    let library = source.join("library");
    std::fs::create_dir(&library).unwrap();
    git(&library, &["init", "-q"]);
    tokio::fs::write(library.join("code.rs"), "not committed anywhere")
        .await
        .unwrap();
    let fork = stage.fork(&original).await;
    stage.delete(&original).await;
    stage.say(&fork, "build it").await;
    let folder = stage.folder(&fork).await;
    assert_eq!(
        read(folder.join("library/code.rs")),
        "not committed anywhere"
    );
    assert!(folder.join("library/.git").is_dir());
}

#[tokio::test]
async fn a_new_thread_with_the_originals_id_is_not_where_a_fork_finds_files() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let fork = stage.fork(&original).await;
    stage.delete(&original).await;
    stage
        .runtime
        .create_thread(CreateThreadInput {
            thread_id: original.clone(),
            project_id: stage.project_id.clone(),
            title: "Replacement".into(),
            model_selection: ModelSelection {
                provider_instance_id: "writer".into(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: Default::default(),
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: None,
        })
        .await
        .unwrap();
    tokio::fs::write(stage.repo().join("replacement.txt"), "theirs")
        .await
        .unwrap();
    stage.say(&fork, "mine").await;
    assert_given_files(&stage, &fork).await;
    assert!(!stage.folder(&fork).await.join("replacement.txt").exists());
}

#[tokio::test]
async fn a_fork_whose_files_cannot_be_copied_says_so_and_never_runs_on_others() {
    let stage = Stage::new().await;
    let (original, source) = unsaved_original(&stage).await;
    let at = source.to_str().unwrap().to_owned();
    git(&stage.repo(), &["worktree", "remove", "--force", &at]);
    let branch = format!("meridian/{original}");
    git(&stage.repo(), &["branch", "-qD", &branch]);
    let fork = stage.fork(&original).await;
    let grandchild = stage.fork(&fork).await;
    for thread in [&fork, &fork, &grandchild] {
        let (status, error) = attempt(&stage, thread).await;
        assert_eq!(status, RunStatus::Failed);
        assert!(error.contains("Couldn’t copy the files"), "{error}");
        assert_eq!(stage.summary(thread).await.worktree_path, None);
    }
    assert!(!stage.repo().join(WRITTEN).exists());
    stage.delete(&fork).await;
    stage.delete(&grandchild).await;
}

#[tokio::test]
async fn a_copy_cut_off_by_a_crash_is_made_when_the_app_starts_again() {
    let mut stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let fork = ThreadId::new();
    let run_id = stage.state(&original).await.runs[0].id.clone();
    let command = OrchestrationCommand::ThreadFork {
        command_id: CommandId::new(),
        thread_id: original.clone(),
        fork_id: fork.clone(),
        point: ForkPoint::After { run_id },
    };
    restart(&mut stage, async |store| {
        let state = store.load_thread(original.clone()).await.unwrap();
        let decision = Orchestrator::decide(&state, &command, chrono::Utc::now()).unwrap();
        store
            .append_command(command.clone(), decision)
            .await
            .unwrap();
        assert_eq!(store.claim_effects(8).await.unwrap().len(), 1);
    })
    .await;
    stage.say(&fork, "after the crash").await;
    assert_given_files(&stage, &fork).await;
    assert_no_copies_left(&stage);
}

#[tokio::test]
async fn a_fork_keeps_its_files_after_an_older_build_forgets_where_it_came_from() {
    let mut stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let fork = stage.fork(&original).await;
    restart(&mut stage, async |store| {
        let mut state = store.load_thread(fork.clone()).await.unwrap();
        state.thread.as_mut().unwrap().forked_from = None;
        let rename = OrchestrationCommand::ThreadUpdate {
            command_id: CommandId::new(),
            thread_id: fork.clone(),
            title: Some("Renamed by an older build".into()),
            model_selection: None,
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
            branch: None,
            worktree_path: None,
        };
        let decision = Orchestrator::decide(&state, &rename, chrono::Utc::now()).unwrap();
        store.append_command(rename, decision).await.unwrap();
    })
    .await;
    assert_eq!(stage.summary(&fork).await.forked_from, None);
    let given = stage.state(&fork).await.checkpoints[0].id.clone();
    let refused = stage.runtime.preview_revert(fork.clone(), given).await;
    let refused = refused.unwrap_err().to_string();
    assert!(refused.contains("original thread"), "{refused}");
    stage.say(&fork, "still mine").await;
    assert_given_files(&stage, &fork).await;
    assert!(Path::new(&stage.folder(&fork).await).join(WRITTEN).exists());
}

#[tokio::test]
async fn the_originals_next_turn_waits_until_its_forks_have_their_files() {
    let stage = Stage::new().await;
    let (original, source) = unsaved_original(&stage).await;
    let mut last = read(source.join(WRITTEN));
    for round in 0..6 {
        let child = stage.fork(&original).await;
        let listen = stage.runtime.update_thread(UpdateThreadInput {
            thread_id: child.clone(),
            title: None,
            model_selection: Some(ModelSelection {
                provider_instance_id: "shell".into(),
                model: None,
                options: Default::default(),
            }),
            runtime_mode: None,
            interaction_mode: None,
            worktree_isolation: None,
        });
        listen.await.unwrap();
        let next = format!("round {round}");
        stage.say(&original, &next).await;
        stage.say(&child, "true").await;
        let folder = stage.folder(&child).await;
        let kept = git(&folder, &["show", "HEAD:README.md"]);
        assert_eq!(kept, "base", "no commit of ours reaches the branch");
        assert_given_files(&stage, &child).await;
        assert_eq!(read(source.join(WRITTEN)), next);
        assert_eq!(read(folder.join(WRITTEN)), last);
        last = next;
    }
}

#[tokio::test]
async fn a_copy_whose_branch_is_gone_is_dropped_as_soon_as_it_can_be() {
    let stage = Stage::new().await;
    let (original, _) = unsaved_original(&stage).await;
    let waiting = stage.fork(&original).await;
    stage.say(&original, "the copy is made before this").await;
    let folder = |thread: &ThreadId| {
        let name = format!("data/worktrees/{thread}.carry");
        stage.directory.path().join(name)
    };
    let reference = |thread: &ThreadId| format!("refs/meridian/carry/{thread}");
    let gone = ThreadId::new();
    tokio::fs::create_dir(folder(&gone)).await.unwrap();
    let repository = folder(&waiting).join("repository");
    tokio::fs::copy(repository, folder(&gone).join("repository"))
        .await
        .unwrap();
    let hold = ["update-ref", &reference(&gone), &reference(&waiting)];
    git(&stage.repo(), &hold);
    let kept = |thread: &ThreadId| {
        let refs = git(&stage.repo(), &["for-each-ref", &reference(thread)]);
        (folder(thread).exists(), !refs.is_empty())
    };
    let sweep = async || {
        let now = chrono::Utc::now();
        let swept = stage.runtime.delete_expired_archives(now).await;
        assert_eq!(swept.unwrap(), 0);
    };
    let lock = format!(".git/{}.lock", reference(&gone));
    let lock = stage.repo().join(lock);
    tokio::fs::write(&lock, "").await.unwrap();
    sweep().await;
    assert_eq!(kept(&gone), (true, true), "Git holds on to it");
    tokio::fs::remove_file(lock).await.unwrap();
    sweep().await;
    assert_eq!(kept(&gone), (false, false));
    assert_eq!(kept(&waiting), (true, true));
    stage.say(&waiting, "still whole").await;
    assert_given_files(&stage, &waiting).await;
    assert_no_copies_left(&stage);
}
