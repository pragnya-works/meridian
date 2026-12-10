use chrono::{TimeZone, Utc};
use meridian_core::domain::{
    Attachment, InteractionMode, ModelSelection, RunStatus, RuntimeMode, ThreadState,
};
use meridian_core::git::GitAction;
use meridian_core::ids::{CommandId, GitOperationId, MessageId, ProjectId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, DomainEventKind, EffectIntent, MessageInput,
    OrchestrationCommand, Orchestrator,
};

fn now() -> chrono::DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap()
}

fn apply(state: &mut ThreadState, decision: &CommandDecision) {
    for event in &decision.events {
        state.apply(event);
    }
}

fn decide(state: &mut ThreadState, command: OrchestrationCommand) {
    let decision = Orchestrator::decide(state, &command, now()).unwrap();
    apply(state, &decision);
}

/// A thread in `project_id` whose first message carries an attachment and
/// whose queued turn was cancelled, so it is idle.
fn idle_thread(project_id: &ProjectId) -> (ThreadState, ThreadId, MessageId) {
    let thread_id = ThreadId::new();
    let photo = MessageId::new();
    let mut state = ThreadState::default();
    decide(
        &mut state,
        OrchestrationCommand::ThreadCreate {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            project_id: project_id.clone(),
            title: "Project thread".to_owned(),
            model_selection: ModelSelection {
                provider_instance_id: "codex".to_owned(),
                model: None,
                options: Default::default(),
            },
            runtime_mode: RuntimeMode::FullAccess,
            interaction_mode: InteractionMode::Default,
            branch: Some(format!("meridian/{thread_id}")),
            worktree_path: Some("/data/worktrees/thread".to_owned()),
            worktree_isolation: true,
            initial_message: Some(MessageInput {
                message_id: photo.clone(),
                text: "look".to_owned(),
                attachments: vec![Attachment {
                    name: "shot.png".to_owned(),
                    media_type: "image/png".to_owned(),
                    size: 3,
                    sha256: "abc".to_owned(),
                }],
                output_schema: None,
            }),
        },
    );
    let run_id = state.runs[0].id.clone();
    decide(
        &mut state,
        OrchestrationCommand::RunCancelQueued {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            run_id,
        },
    );
    (state, thread_id, photo)
}

fn project_delete(thread_id: &ThreadId, project_id: &ProjectId) -> OrchestrationCommand {
    OrchestrationCommand::ProjectThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        project_id: project_id.clone(),
    }
}

#[test]
fn an_open_thread_closes_its_session_before_its_files_go() {
    let project_id = ProjectId::new();
    let (mut state, thread_id, photo) = idle_thread(&project_id);

    let decision =
        Orchestrator::decide(&state, &project_delete(&thread_id, &project_id), now()).unwrap();
    assert!(matches!(
        decision.events.as_slice(),
        [event] if event.kind == DomainEventKind::ThreadDeleted && event.thread_id == thread_id
    ));
    assert_eq!(
        decision.effects,
        vec![
            EffectIntent::CloseProviderSession {
                thread_id: thread_id.clone(),
                provider_instance_id: "codex".to_owned(),
            },
            EffectIntent::DeleteThreadFiles {
                thread_id: thread_id.clone(),
                project_id: project_id.clone(),
                worktree_path: Some("/data/worktrees/thread".to_owned()),
                attachment_message_ids: vec![photo],
            },
        ]
    );
    let command = project_delete(&thread_id, &project_id);
    assert_eq!(command.command_type(), "project.delete-thread");
    assert_eq!(command.thread_id(), &thread_id);

    apply(&mut state, &decision);
    assert_eq!(state, ThreadState::default());
    assert_eq!(
        Orchestrator::decide(&state, &project_delete(&thread_id, &project_id), now()),
        Err(CommandRejection::ThreadMissing)
    );
}

#[test]
fn an_archived_thread_is_deleted_without_reopening_its_session() {
    let project_id = ProjectId::new();
    let (mut state, thread_id, _) = idle_thread(&project_id);
    decide(
        &mut state,
        OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        },
    );

    let decision =
        Orchestrator::decide(&state, &project_delete(&thread_id, &project_id), now()).unwrap();
    assert!(matches!(
        decision.effects.as_slice(),
        [EffectIntent::DeleteThreadFiles { .. }]
    ));
}

#[test]
fn a_thread_of_another_project_is_not_deleted() {
    let (state, thread_id, _) = idle_thread(&ProjectId::new());
    assert_eq!(
        Orchestrator::decide(
            &state,
            &project_delete(&thread_id, &ProjectId::new()),
            now()
        ),
        Err(CommandRejection::ThreadMissing)
    );
    assert_eq!(
        Orchestrator::decide(
            &ThreadState::default(),
            &project_delete(&thread_id, &ProjectId::new()),
            now()
        ),
        Err(CommandRejection::ThreadMissing)
    );
}

#[test]
fn queued_running_and_git_work_keep_the_thread() {
    let project_id = ProjectId::new();
    let (mut state, thread_id, _) = idle_thread(&project_id);
    decide(
        &mut state,
        OrchestrationCommand::MessageDispatch {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            message_id: MessageId::new(),
            text: "again".to_owned(),
            attachments: vec![],
            output_schema: None,
        },
    );
    assert_eq!(
        state.active_run().map(|run| run.status),
        Some(RunStatus::Queued)
    );
    assert_eq!(
        Orchestrator::decide(&state, &project_delete(&thread_id, &project_id), now()),
        Err(CommandRejection::ThreadBusy)
    );

    let (mut state, thread_id, _) = idle_thread(&project_id);
    decide(
        &mut state,
        OrchestrationCommand::GitOperationRequest {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            operation_id: GitOperationId::new(),
            action: GitAction::Commit {
                message: "save".to_owned(),
                paths: vec![],
            },
            allow_default_branch: false,
        },
    );
    assert_eq!(
        Orchestrator::decide(&state, &project_delete(&thread_id, &project_id), now()),
        Err(CommandRejection::GitOperationInFlight)
    );
}

#[test]
fn the_archive_rule_still_guards_a_single_thread_delete() {
    let project_id = ProjectId::new();
    let (state, thread_id, _) = idle_thread(&project_id);
    let delete = OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived_before: None,
    };
    assert_eq!(
        Orchestrator::decide(&state, &delete, now()),
        Err(CommandRejection::ThreadNotArchived)
    );
}
