use super::OutboxWorker;
use super::files::{DeletedThread, delete_thread_files};
use crate::actor::{RuntimeActor, WorkspaceEffects, submit_command};
use crate::attachments::AttachmentCache;
use crate::checkpoint::{self, CheckpointStore};
use crate::database_lock::DatabaseLock;
use crate::permissions::PermissionBroker;
use crate::{hosting, worktree};
use async_trait::async_trait;
use chrono::Utc;
use meridian_core::domain::{InteractionMode, ModelSelection, Project, RunStatus, RuntimeMode};
use meridian_core::ids::{CommandId, MessageId, ProjectId, RunId, ThreadId};
use meridian_core::orchestration::{
    EffectIntent, MessageInput, OrchestrationCommand, TerminalRunStatus,
};
use meridian_provider::{ProviderDescriptor, ProviderEvent, ProviderRegistry, ProviderTurnRequest};
use meridian_store::{OutboxEffect, Store};
use std::sync::Arc;
use tokio::sync::{Notify, broadcast, mpsc, watch};

fn git(cwd: &std::path::Path, args: &[&str]) -> String {
    let mut command = std::process::Command::new("git");
    command.args(args).current_dir(cwd);
    for key in crate::git::SCRUBBED_ENV {
        command.env_remove(key);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn deleted_thread_files_go_but_shared_and_user_owned_files_stay() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    std::fs::write(repo.join("base.txt"), "base").unwrap();
    git(&repo, &["add", "base.txt"]);
    git(&repo, &["commit", "-qm", "base"]);

    let effects = WorkspaceEffects {
        worktrees: Some(temp.path().join("worktrees")),
        checkpoints: Some(CheckpointStore::new(temp.path().join("checkpoints"))),
        capture_checkpoints: false,
        hosting: hosting::Hosting::default(),
    };
    let cache = AttachmentCache::new(Some(temp.path().join("cache"))).unwrap();
    let project = ProjectId::new();
    let (deleted, kept) = (ThreadId::new(), ThreadId::new());
    let prepared = worktree::prepare(
        repo.to_str().unwrap(),
        &deleted,
        effects.worktrees.as_deref().unwrap(),
        worktree::Files::Committed,
    )
    .unwrap();
    std::fs::write(prepared.path.join("agent.txt"), "committed").unwrap();
    git(&prepared.path, &["add", "agent.txt"]);
    git(&prepared.path, &["commit", "-qm", "agent work"]);
    std::fs::write(prepared.path.join("draft.txt"), "uncommitted").unwrap();
    let checkpoints = effects.checkpoints.as_ref().unwrap();
    for thread in [&deleted, &kept] {
        let capture = checkpoints.capture(&checkpoint::Turn {
            project_id: &project,
            workspace_root: repo.to_str().unwrap(),
            thread_id: thread,
            run_id: &RunId::new(),
            evidence: &Default::default(),
            managed_worktrees: None,
        });
        assert_eq!(capture.error, None);
    }
    let checkpoint_repo = temp
        .path()
        .join("checkpoints")
        .join(project.as_str())
        .join("git");
    let refs = || {
        git(
            &checkpoint_repo,
            &["--git-dir", ".", "for-each-ref", "--format=%(refname)"],
        )
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = runtime.block_on(Store::open_in_memory()).unwrap();
    let (photo, other) = (MessageId::new(), MessageId::new());
    std::fs::create_dir_all(temp.path().join("cache")).unwrap();
    let cached = |id: &MessageId| {
        temp.path()
            .join("cache")
            .join(format!("{}-0.png", AttachmentCache::old_name(id)))
    };
    std::fs::write(cached(&photo), b"png").unwrap();
    std::fs::write(cached(&other), b"png").unwrap();

    let user_checkout = temp.path().join("user-checkout");
    std::fs::create_dir(&user_checkout).unwrap();
    assert_eq!(
        effects.managed_worktree(&kept, Some(user_checkout.to_str().unwrap())),
        None,
        "a worktree the client named is never removed"
    );
    let delete = |thread: &ThreadId, path: Option<&std::path::Path>, sent: &[&MessageId]| {
        let deleted = DeletedThread {
            thread_id: thread.clone(),
            project_id: project.clone(),
            worktree_path: path.map(|path| path.to_str().unwrap().to_owned()),
            attachment_message_ids: sent.iter().map(|id| (*id).clone()).collect(),
        };
        let deletion = delete_thread_files(effects.clone(), &store, &cache, deleted);
        runtime.block_on(deletion).unwrap();
    };
    delete(&deleted, Some(&prepared.path), &[&photo]);

    assert!(!prepared.path.exists());
    assert!(!git(&repo, &["worktree", "list"]).contains(deleted.as_str()));
    assert_eq!(
        git(&repo, &["show", &format!("{}:agent.txt", prepared.branch)]),
        "committed"
    );
    assert_eq!(
        refs().trim(),
        format!("refs/heads/thread-{}", kept.as_str())
    );
    assert!(!cached(&photo).exists());
    assert!(cached(&other).exists());
    assert!(user_checkout.exists());

    delete(&kept, None, &[]);
    assert!(
        !temp
            .path()
            .join("checkpoints")
            .join(project.as_str())
            .exists()
    );
    delete(&deleted, Some(&prepared.path), &[&photo]);
}

struct StartRecorder(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl meridian_provider::ProviderDriver for StartRecorder {
    fn instance_id(&self) -> &str {
        "recorder"
    }

    fn descriptor(&self) -> ProviderDescriptor {
        ProviderDescriptor {
            instance_id: "recorder".to_owned(),
            display_name: "Recorder".to_owned(),
            driver: "test".to_owned(),
            capabilities: Default::default(),
        }
    }

    async fn start_turn(
        &self,
        request: ProviderTurnRequest,
        events: mpsc::Sender<ProviderEvent>,
    ) -> Result<(), meridian_provider::ProviderError> {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        events
            .send(ProviderEvent::TurnFinished {
                thread_id: request.thread.id,
                run_id: request.run.id,
                status: TerminalRunStatus::Completed,
                error: None,
            })
            .await
            .map_err(|_| meridian_provider::ProviderError::EventConsumerStopped)
    }
}

#[tokio::test]
async fn a_turn_claimed_before_a_commit_waits_for_the_commit() {
    use meridian_core::git::{GitAction, GitFailure, GitFailureKind, GitOperationResult};
    use meridian_core::ids::GitOperationId;
    let temp = tempfile::tempdir().unwrap();
    let store = Store::open_in_memory().await.unwrap();
    let (tx, rx) = mpsc::channel(64);
    let ready = Arc::new(Notify::new());
    tokio::spawn(
        RuntimeActor {
            store: store.clone(),
            rx,
            notifications: broadcast::channel(64).0,
            permissions: PermissionBroker::default(),
            outbox_ready: ready.clone(),
            live: Default::default(),
            capture_checkpoints: false,
        }
        .run(),
    );
    let started = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut providers = ProviderRegistry::default();
    providers.register(Arc::new(StartRecorder(started.clone())));
    let (_shutdown, owner) = watch::channel(());
    let worker = OutboxWorker {
        store: store.clone(),
        providers: Arc::new(providers),
        tx: tx.clone(),
        permissions: PermissionBroker::default(),
        delegation: Arc::default(),
        workspace_effects: WorkspaceEffects {
            worktrees: None,
            checkpoints: None,
            capture_checkpoints: false,
            hosting: hosting::Hosting::default(),
        },
        attachment_cache: Arc::new(AttachmentCache::new(Some(temp.path().join("cache"))).unwrap()),
        ready,
        _database_lock: DatabaseLock::acquire(&store, owner).await.unwrap(),
    };
    let now = Utc::now();
    let project_id = ProjectId::new();
    store
        .upsert_project(Project {
            id: project_id.clone(),
            title: "Project".to_owned(),
            workspace_root: temp.path().to_string_lossy().into_owned(),
            created_at: now,
            updated_at: now,
            archived_at: None,
        })
        .await
        .unwrap();
    let thread_id = ThreadId::new();
    submit_command(
        tx.clone(),
        OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            project_id,
            title: "Race".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "recorder".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: false,
            initial_message: Some(MessageInput {
                message_id: MessageId::new(),
                text: "edit files".to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        },
    )
    .await
    .unwrap();
    let is_turn =
        |effect: &OutboxEffect| matches!(effect.intent, EffectIntent::StartProviderTurn { .. });
    let run_status =
        || async { store.load_thread(thread_id.clone()).await.unwrap().runs[0].status };

    let mut claimed = store.claim_effects(10).await.unwrap();
    assert!(claimed.len() == 1 && is_turn(&claimed[0]), "{claimed:?}");
    let operation_id = GitOperationId::new();
    submit_command(
        tx.clone(),
        OrchestrationCommand::GitOperationRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id: operation_id.clone(),
            action: GitAction::Commit {
                message: "Commit".to_owned(),
                paths: vec![],
            },
            allow_default_branch: false,
        },
    )
    .await
    .unwrap();
    worker.clone().execute(claimed.remove(0)).await;
    assert!(
        !started.load(std::sync::atomic::Ordering::SeqCst),
        "the agent started while the commit was in flight"
    );
    assert_eq!(run_status().await, RunStatus::Queued);

    let claimable = store.claim_effects(10).await.unwrap();
    assert!(
        claimable.len() == 1 && matches!(claimable[0].intent, EffectIntent::RunGitOperation { .. }),
        "{claimable:?}"
    );
    submit_command(
        tx.clone(),
        OrchestrationCommand::GitOperationSettled {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id,
            result: GitOperationResult::Failed(GitFailure::new(
                GitFailureKind::NothingToCommit,
                "There are no changes to commit.",
            )),
        },
    )
    .await
    .unwrap();
    store
        .complete_effect(claimable[0].effect_id.clone(), None)
        .await
        .unwrap();
    let mut claimed = store.claim_effects(10).await.unwrap();
    assert!(claimed.len() == 1 && is_turn(&claimed[0]), "{claimed:?}");
    worker.clone().execute(claimed.remove(0)).await;
    assert!(started.load(std::sync::atomic::Ordering::SeqCst));
    assert_eq!(run_status().await, RunStatus::Completed);
}

#[test]
fn deleting_a_thread_drops_the_copy_it_never_used() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "user.email", "test@example.com"]);
    git(&repo, &["config", "user.name", "Test"]);
    git(&repo, &["commit", "-qm", "base", "--allow-empty"]);
    std::fs::write(repo.join("draft.txt"), "uncommitted").unwrap();
    git(&repo, &["init", "-q", "library"]);
    std::fs::write(repo.join("library/code.rs"), "inside").unwrap();
    let effects = WorkspaceEffects {
        worktrees: Some(temp.path().join("worktrees")),
        ..WorkspaceEffects::default()
    };
    let roots = effects.worktrees.as_deref().unwrap();
    let cache = AttachmentCache::new(Some(temp.path().join("cache"))).unwrap();
    let source = worktree::Source {
        thread_id: ThreadId::new(),
        folder: None,
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let store = runtime.block_on(Store::open_in_memory()).unwrap();
    let fork = ThreadId::new();
    worktree::pin(&repo, roots, &source, &fork).unwrap();
    let kept = || git(&repo, &["for-each-ref", "refs/meridian/carry"]);
    assert!(kept().contains(fork.as_str()));

    for _ in 0..2 {
        let deleted = DeletedThread {
            thread_id: fork.clone(),
            project_id: ProjectId::new(),
            worktree_path: None,
            attachment_message_ids: vec![],
        };
        let deletion = delete_thread_files(effects.clone(), &store, &cache, deleted);
        runtime.block_on(deletion).unwrap();
        assert_eq!(kept(), "");
        assert_eq!(std::fs::read_dir(roots).unwrap().count(), 0);
    }
}
