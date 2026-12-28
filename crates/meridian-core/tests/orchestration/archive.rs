use super::settings::created;
use super::{apply, create_command, now};
use chrono::Utc;
use meridian_core::domain::{Attachment, Thread, ThreadState};
use meridian_core::ids::{CommandId, MessageId, ThreadId};
use meridian_core::orchestration::{
    CommandDecision, CommandRejection, DomainEvent, DomainEventKind, EffectIntent, MessageInput,
    OrchestrationCommand, Orchestrator,
};

#[test]
fn threads_with_active_runs_cannot_be_archived() {
    let (thread_id, state) = created(Some("busy"));
    let archive = OrchestrationCommand::ThreadArchive {
        command_id: CommandId::new(),
        thread_id,
        archived: true,
    };
    assert_eq!(
        Orchestrator::decide(&state, &archive, now()),
        Err(CommandRejection::ThreadBusy)
    );
}

pub(super) fn archived(thread_id: &ThreadId, mut state: ThreadState) -> ThreadState {
    let decision = Orchestrator::decide(
        &state,
        &OrchestrationCommand::ThreadArchive {
            command_id: CommandId::new(),
            thread_id: thread_id.clone(),
            archived: true,
        },
        now(),
    )
    .unwrap();
    apply(&mut state, &decision);
    state
}

fn delete(
    thread_id: &ThreadId,
    archived_before: Option<chrono::DateTime<Utc>>,
) -> OrchestrationCommand {
    OrchestrationCommand::ThreadDelete {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        archived_before,
    }
}

#[test]
fn only_archived_idle_threads_can_be_deleted_and_deletion_clears_the_state() {
    let thread_id = ThreadId::new();
    let photo = MessageId::new();
    let mut state = ThreadState::default();
    let mut create = create_command(
        thread_id.clone(),
        Some(MessageInput {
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
    );
    if let OrchestrationCommand::ThreadCreate { worktree_path, .. } = &mut create {
        *worktree_path = Some("/data/worktrees/thread".to_owned());
    }
    let decision = Orchestrator::decide(&state, &create, now()).unwrap();
    apply(&mut state, &decision);
    assert_eq!(
        Orchestrator::decide(&state, &delete(&thread_id, None), now()),
        Err(CommandRejection::ThreadNotArchived)
    );

    let run_id = state.runs[0].id.clone();
    let cancel = OrchestrationCommand::RunCancelQueued {
        command_id: CommandId::new(),
        thread_id: thread_id.clone(),
        run_id,
    };
    let decision = Orchestrator::decide(&state, &cancel, now()).unwrap();
    apply(&mut state, &decision);
    let mut state = archived(&thread_id, state);
    let project_id = state.thread.as_ref().unwrap().project_id.clone();

    let decision = Orchestrator::decide(&state, &delete(&thread_id, None), now()).unwrap();
    assert!(matches!(
        decision.events[..],
        [DomainEvent {
            kind: DomainEventKind::ThreadDeleted,
            ..
        }]
    ));
    assert_eq!(
        decision.effects,
        vec![EffectIntent::DeleteThreadFiles {
            thread_id: thread_id.clone(),
            project_id,
            worktree_path: Some("/data/worktrees/thread".to_owned()),
            attachment_message_ids: vec![photo],
            attachment_hashes: ["abc".to_owned()].into(),
        }]
    );
    let wire = serde_json::to_string(&decision.events[0]).unwrap();
    assert!(wire.contains(r#""type":"thread_deleted""#), "{wire}");
    assert_eq!(
        serde_json::from_str::<DomainEvent>(&wire).unwrap(),
        decision.events[0]
    );

    apply(&mut state, &decision);
    assert_eq!(state, ThreadState::default());
    assert_eq!(
        Orchestrator::decide(&state, &delete(&thread_id, None), now()),
        Err(CommandRejection::ThreadMissing)
    );
}

#[test]
fn retention_deletes_keep_threads_archived_after_the_cutoff_or_unarchived() {
    let (thread_id, state) = created(None);
    let before = now() - chrono::TimeDelta::seconds(1);
    let no_op = |state: &ThreadState, cutoff| {
        let decision = Orchestrator::decide(state, &delete(&thread_id, Some(cutoff)), now());
        decision.unwrap() == CommandDecision::default()
    };
    assert!(no_op(&state, now()), "never archived");

    let state = archived(&thread_id, state);
    let archived_at = state.thread.as_ref().unwrap().archived_at.unwrap();
    assert_eq!(
        state.thread.as_ref().unwrap().deletes_at(),
        Some(archived_at + Thread::ARCHIVE_RETENTION)
    );
    assert!(no_op(&state, before), "archived after the cutoff");
    let decision = Orchestrator::decide(&state, &delete(&thread_id, Some(now())), now()).unwrap();
    assert!(matches!(
        decision.events[..],
        [DomainEvent {
            kind: DomainEventKind::ThreadDeleted,
            ..
        }]
    ));
}
