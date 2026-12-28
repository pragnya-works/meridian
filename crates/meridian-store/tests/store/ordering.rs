use super::{create_command, now};
use meridian_core::git::GitAction;
use meridian_core::ids::{CommandId, GitOperationId, ThreadId};
use meridian_core::orchestration::{
    EffectIntent, ForkPoint, OrchestrationCommand, Orchestrator, TerminalRunStatus,
};
use meridian_store::{OutboxEffect, Store};

async fn append(store: &Store, command: OrchestrationCommand) {
    let state = store.load_thread(command.thread_id().clone());
    let decision = Orchestrator::decide(&state.await.unwrap(), &command, now()).unwrap();
    store.append_command(command, decision).await.unwrap();
}

async fn finished_thread(store: &Store) -> ThreadId {
    let thread_id = ThreadId::new();
    let mut create = create_command(thread_id.clone());
    if let OrchestrationCommand::ThreadCreate {
        worktree_isolation, ..
    } = &mut create
    {
        *worktree_isolation = true;
    }
    append(store, create).await;
    for job in store.claim_effects(10).await.unwrap() {
        store.complete_effect(job.effect_id, None).await.unwrap();
    }
    let run_id = store.load_thread(thread_id.clone()).await.unwrap().runs[0]
        .id
        .clone();
    let finished = OrchestrationCommand::ProviderTurnFinished {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
        status: TerminalRunStatus::Completed,
        error: None,
    };
    append(store, finished).await;
    for job in store.claim_effects(10).await.unwrap() {
        store.complete_effect(job.effect_id, None).await.unwrap();
    }
    thread_id
}

async fn ask_git(store: &Store, thread_id: &ThreadId, action: GitAction) {
    let request = OrchestrationCommand::GitOperationRequest {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        operation_id: GitOperationId::new(),
        action,
        allow_default_branch: false,
    };
    append(store, request).await;
}

async fn branch(store: &Store, thread_id: &ThreadId) {
    let state = store.load_thread(thread_id.clone()).await.unwrap();
    let point = ForkPoint::After {
        run_id: state.runs[0].id.clone(),
    };
    let fork = OrchestrationCommand::ThreadFork {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        fork_id: ThreadId::new(),
        point,
    };
    append(store, fork).await;
}

fn kinds(claimed: &[OutboxEffect]) -> Vec<&'static str> {
    let mut kinds = claimed
        .iter()
        .filter_map(|job| match job.intent {
            EffectIntent::PinForkFiles { .. } => Some("copy"),
            EffectIntent::RunGitOperation { .. } => Some("git"),
            _ => None,
        })
        .collect::<Vec<_>>();
    kinds.sort();
    kinds
}

async fn claimed_then_done(store: &Store) -> Vec<&'static str> {
    let claimed = store.claim_effects(10).await.unwrap();
    assert_eq!(
        kinds(&store.claim_effects(10).await.unwrap()),
        Vec::<&str>::new(),
        "what is running keeps holding the rest back"
    );
    let found = kinds(&claimed);
    for job in claimed {
        store.complete_effect(job.effect_id, None).await.unwrap();
    }
    found
}

#[tokio::test]
async fn a_commit_and_a_copy_of_the_same_files_run_in_the_order_asked_for() {
    let commit = || GitAction::Commit {
        message: "Save work".to_owned(),
        paths: vec![],
    };
    let store = Store::open_in_memory().await.unwrap();

    let committed_first = finished_thread(&store).await;
    ask_git(&store, &committed_first, commit()).await;
    branch(&store, &committed_first).await;
    assert_eq!(claimed_then_done(&store).await, ["git"]);
    assert_eq!(claimed_then_done(&store).await, ["copy"]);

    let branched_first = finished_thread(&store).await;
    branch(&store, &branched_first).await;
    ask_git(&store, &branched_first, commit()).await;
    assert_eq!(claimed_then_done(&store).await, ["copy"]);
    assert_eq!(claimed_then_done(&store).await, ["git"]);

    let pushing = finished_thread(&store).await;
    ask_git(&store, &pushing, GitAction::Push).await;
    branch(&store, &pushing).await;
    assert_eq!(claimed_then_done(&store).await, ["copy", "git"]);
}
