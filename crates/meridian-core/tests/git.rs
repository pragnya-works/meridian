use chrono::{TimeZone, Utc};
use meridian_core::domain::{InteractionMode, ModelSelection, RunStatus, RuntimeMode, ThreadState};
use meridian_core::git::{
    GitAction, GitFailure, GitFailureKind, GitOperationResult, GitOperationStatus, GitOutcome,
};
use meridian_core::ids::{CommandId, GitOperationId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, EffectIntent, MessageInput, OrchestrationCommand,
    Orchestrator,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        state.apply(event);
    }
}

fn thread(message: Option<&str>) -> (ThreadState, ThreadId) {
    let thread_id = ThreadId::new();
    let mut state = ThreadState::default();
    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            project_id: ProjectId::new(),
            title: "Git thread".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "replay".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: None,
            worktree_path: None,
            worktree_isolation: true,
            initial_message: message.map(|text| MessageInput {
                message_id: MessageId::new(),
                text: text.to_owned(),
                attachments: vec![],
                output_schema: None,
            }),
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);
    (state, thread_id)
}

fn request(
    thread_id: &ThreadId,
    operation_id: &GitOperationId,
    action: GitAction,
) -> OrchestrationCommand {
    OrchestrationCommand::GitOperationRequest {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        operation_id: operation_id.clone(),
        action,
        allow_default_branch: false,
    }
}

fn commit(message: &str) -> GitAction {
    GitAction::Commit {
        message: message.to_owned(),
        paths: vec!["b.rs".to_owned(), "a.rs".to_owned(), "b.rs".to_owned()],
    }
}

#[test]
fn a_request_records_a_pending_operation_and_one_durable_effect() {
    let (mut state, thread_id) = thread(None);
    let operation_id = GitOperationId::new();
    let decision = Orchestrator::decide(
        &state,
        &request(&thread_id, &operation_id, commit("  Add parser \n")),
        now(),
    )
    .unwrap();
    assert_eq!(
        decision.effects,
        vec![EffectIntent::RunGitOperation {
            thread_id: thread_id.clone(),
            operation_id: operation_id.clone(),
        }]
    );
    apply(&mut state, &decision);
    let operation = &state.git_operations[0];
    assert_eq!(operation.status, GitOperationStatus::Pending);
    assert_eq!(
        operation.action,
        GitAction::Commit {
            message: "Add parser".to_owned(),
            paths: vec!["a.rs".to_owned(), "b.rs".to_owned()],
        }
    );

    // The client retried the same request: nothing new happens.
    let retry = Orchestrator::decide(
        &state,
        &request(&thread_id, &operation_id, commit("Add parser")),
        now(),
    )
    .unwrap();
    assert_eq!(retry, CommandDecision::default());

    // A different operation waits for this one to finish.
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), GitAction::Push),
            now()
        ),
        Err(CommandRejection::GitOperationInFlight)
    );
}

#[test]
fn a_restarted_worker_keeps_the_first_head_and_a_settled_operation_is_final() {
    let (mut state, thread_id) = thread(None);
    let operation_id = GitOperationId::new();
    let decision = Orchestrator::decide(
        &state,
        &request(&thread_id, &operation_id, commit("Add parser")),
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);
    for head in ["aaa", "bbb"] {
        let started = Orchestrator::decide(
            &state,
            &OrchestrationCommand::GitOperationStarted {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                operation_id: operation_id.clone(),
                head: Some(head.to_owned()),
            },
            now(),
        )
        .unwrap();
        apply(&mut state, &started);
    }
    assert_eq!(state.git_operations[0].status, GitOperationStatus::Running);
    assert_eq!(state.git_operations[0].head_before.as_deref(), Some("aaa"));

    let settle = |result| OrchestrationCommand::GitOperationSettled {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        operation_id: operation_id.clone(),
        result,
    };
    let failed = Orchestrator::decide(
        &state,
        &settle(GitOperationResult::Failed(GitFailure::new(
            GitFailureKind::CommitRejected,
            "pre-commit failed",
        ))),
        now(),
    )
    .unwrap();
    apply(&mut state, &failed);
    let operation = &state.git_operations[0];
    assert_eq!(operation.status, GitOperationStatus::Failed);
    assert_eq!(
        operation.failure.as_ref().map(|failure| failure.kind),
        Some(GitFailureKind::CommitRejected)
    );
    assert_eq!(operation.completed_at, Some(now()));
    assert_eq!(
        Orchestrator::decide(
            &state,
            &settle(GitOperationResult::Succeeded(GitOutcome::default())),
            now()
        ),
        Err(CommandRejection::GitOperationFinished)
    );

    // With the first one finished, the next operation may start.
    let push = Orchestrator::decide(
        &state,
        &request(&thread_id, &GitOperationId::new(), GitAction::Push),
        now(),
    );
    assert!(push.is_ok());
}

#[test]
fn commits_wait_for_the_agent_and_need_a_message() {
    let (mut state, thread_id) = thread(Some("edit files"));
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), commit(" \n ")),
            now()
        ),
        Err(CommandRejection::EmptyCommitMessage)
    );
    // A queued turn has not touched the files yet.
    assert!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), commit("Commit")),
            now()
        )
        .is_ok()
    );
    state.runs[0].status = RunStatus::Running;
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), commit("Commit")),
            now()
        ),
        Err(CommandRejection::AgentWorking)
    );
    // Pushing does not read the working tree, so it may run during a turn.
    assert!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), GitAction::Push),
            now()
        )
        .is_ok()
    );
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(
                &thread_id,
                &GitOperationId::new(),
                GitAction::CreatePullRequest {
                    title: "  ".to_owned(),
                    body: String::new(),
                    draft: false,
                }
            ),
            now()
        ),
        Err(CommandRejection::EmptyPullRequestTitle)
    );
}

#[test]
fn archived_and_missing_threads_cannot_start_operations() {
    let (mut state, thread_id) = thread(None);
    state.thread.as_mut().unwrap().archived_at = Some(now());
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), GitAction::Push),
            now()
        ),
        Err(CommandRejection::ThreadArchived)
    );
    assert_eq!(
        Orchestrator::decide(
            &ThreadState::default(),
            &request(&thread_id, &GitOperationId::new(), GitAction::Push),
            now()
        ),
        Err(CommandRejection::ThreadMissing)
    );
}

#[test]
fn a_queued_turn_and_a_commit_never_overlap() {
    let (mut state, thread_id) = thread(Some("edit files"));
    let run_id = state.runs[0].id.clone();
    let preparing = |state: &ThreadState| {
        Orchestrator::decide(
            state,
            &OrchestrationCommand::ProviderTurnPreparing {
                command_id: CommandId::new(),
                thread_id: thread_id.clone(),
                run_id: run_id.clone(),
            },
            now(),
        )
    };
    // The worker may claim the turn before the commit is requested; the
    // turn still can't leave the queue while the commit is in flight.
    let operation_id = GitOperationId::new();
    let requested = Orchestrator::decide(
        &state,
        &request(&thread_id, &operation_id, commit("Commit")),
        now(),
    )
    .unwrap();
    let mut committing = state.clone();
    apply(&mut committing, &requested);
    assert_eq!(
        preparing(&committing),
        Err(CommandRejection::GitOperationInFlight)
    );
    let settled = Orchestrator::decide(
        &committing,
        &OrchestrationCommand::GitOperationSettled {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id,
            result: GitOperationResult::Succeeded(GitOutcome::default()),
        },
        now(),
    )
    .unwrap();
    apply(&mut committing, &settled);
    assert!(preparing(&committing).is_ok());

    // A push doesn't touch the working tree and holds nothing back.
    let mut pushing = state.clone();
    let push = Orchestrator::decide(
        &pushing,
        &request(&thread_id, &GitOperationId::new(), GitAction::Push),
        now(),
    )
    .unwrap();
    apply(&mut pushing, &push);
    assert!(preparing(&pushing).is_ok());

    // The other order: a turn that left the queue refuses the commit.
    let prepared = preparing(&state).unwrap();
    apply(&mut state, &prepared);
    assert_eq!(state.runs[0].status, RunStatus::Preparing);
    assert_eq!(
        Orchestrator::decide(
            &state,
            &request(&thread_id, &GitOperationId::new(), commit("Commit")),
            now()
        ),
        Err(CommandRejection::AgentWorking)
    );
}
