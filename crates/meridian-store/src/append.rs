use super::deletion::delete_thread_tx;
use super::projections::{
    upsert_checkpoint_tx, upsert_git_operation_tx, upsert_item_tx, upsert_message_tx,
    upsert_run_tx, upsert_runtime_request_tx, upsert_thread_tx,
};
use super::protocol::{AppendOutcome, StoreError, StoreResult};
use super::{command_thread_id, rfc3339};
use chrono::Utc;
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, DomainEventKind, EffectIntent, OrchestrationCommand,
};
use rusqlite::{OptionalExtension, params};

pub(super) fn append_command_tx(
    tx: &rusqlite::Transaction<'_>,
    command: &OrchestrationCommand,
    decision: &CommandDecision,
    files: &[Vec<u8>],
) -> StoreResult<AppendOutcome> {
    let command_id = command.command_id().to_string();
    if let Some((first, last)) = tx
        .query_row(
            "SELECT first_sequence,last_sequence FROM command_receipts WHERE command_id=?1",
            params![command_id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
        )
        .optional()?
    {
        return Ok(AppendOutcome {
            duplicate: true,
            first_sequence: first,
            last_sequence: last,
        });
    }

    let mut first_sequence = 0_i64;
    let mut last_sequence = 0_i64;
    for event in &decision.events {
        let event_type = event_type(&event.kind).to_owned();
        let payload_json = serde_json::to_string(event)?;
        tx.execute(
            "INSERT INTO events(event_id,command_id,thread_id,run_id,event_type,occurred_at,payload_json)
             VALUES (?1,?2,?3,?4,?5,?6,?7)",
            params![
                event.id.to_string(),
                command_id,
                event.thread_id.to_string(),
                event.run_id.as_ref().map(ToString::to_string),
                event_type,
                rfc3339(event.occurred_at),
                payload_json,
            ],
        )?;
        let sequence = tx.last_insert_rowid();
        if first_sequence == 0 {
            first_sequence = sequence;
        }
        last_sequence = sequence;
        apply_projection(tx, event)?;
    }

    let submitted = command
        .submitted_message()
        .filter(|(_, _, attachments)| !attachments.is_empty());
    match (submitted, files.is_empty()) {
        (Some((message_id, _, attachments)), false) => {
            if attachments.len() != files.len()
                || attachments
                    .iter()
                    .zip(files)
                    .any(|(meta, file)| meta.size != file.len())
            {
                return Err(StoreError::InvalidAttachments);
            }
            let used: i64 = tx.query_row(
                "SELECT COALESCE(SUM(size), 0) FROM message_attachments",
                [],
                |row| row.get(0),
            )?;
            if used + files.iter().map(|file| file.len() as i64).sum::<i64>() > 1024 * 1024 * 1024 {
                return Err(StoreError::AttachmentQuota);
            }
            for (index, file) in files.iter().enumerate() {
                tx.execute(
                    "INSERT INTO message_attachments(message_id,ordinal,size,content) VALUES (?1,?2,?3,?4)",
                    params![message_id.as_str(), index as i64, file.len() as i64, file],
                )?;
            }
        }
        (None, true) => {}
        _ => return Err(StoreError::InvalidAttachments),
    }

    for effect in &decision.effects {
        let (run_id, effect_type) = match effect {
            EffectIntent::OpenProviderSession { .. } => (None, "open_provider_session"),
            EffectIntent::StartProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "start_provider_turn")
            }
            EffectIntent::SteerProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "steer_provider_turn")
            }
            EffectIntent::InterruptProviderTurn { run_id, .. } => {
                (Some(run_id.to_string()), "interrupt_provider_turn")
            }
            EffectIntent::CaptureCheckpoint { run_id, .. } => {
                (Some(run_id.to_string()), "capture_checkpoint")
            }
            EffectIntent::GenerateThreadTitle { .. } => (None, "generate_thread_title"),
            EffectIntent::CloseProviderSession { .. } => (None, "close_provider_session"),
            EffectIntent::DeleteThreadFiles { .. } => (None, "delete_thread_files"),
            EffectIntent::RunGitOperation { .. } => (None, "run_git_operation"),
            EffectIntent::RevertFiles { .. } => (None, "revert_files"),
            EffectIntent::StopSubAgent { run_id, .. } => {
                (Some(run_id.to_string()), "stop_sub_agent")
            }
            EffectIntent::MessageSubAgent { run_id, .. } => {
                (Some(run_id.to_string()), "message_sub_agent")
            }
            EffectIntent::DeliverUserInput { run_id, .. } => {
                (Some(run_id.to_string()), "deliver_user_input")
            }
        };
        let thread_id = match effect {
            EffectIntent::OpenProviderSession { thread_id }
            | EffectIntent::StartProviderTurn { thread_id, .. }
            | EffectIntent::SteerProviderTurn { thread_id, .. }
            | EffectIntent::InterruptProviderTurn { thread_id, .. }
            | EffectIntent::CaptureCheckpoint { thread_id, .. }
            | EffectIntent::GenerateThreadTitle { thread_id, .. }
            | EffectIntent::CloseProviderSession { thread_id, .. }
            | EffectIntent::DeleteThreadFiles { thread_id, .. }
            | EffectIntent::DeliverUserInput { thread_id, .. }
            | EffectIntent::RevertFiles { thread_id, .. }
            | EffectIntent::StopSubAgent { thread_id, .. }
            | EffectIntent::MessageSubAgent { thread_id, .. }
            | EffectIntent::RunGitOperation { thread_id, .. } => thread_id.to_string(),
        };
        tx.execute(
            "INSERT INTO outbox_effects(effect_id,command_id,thread_id,run_id,effect_type,status,input_json,created_at)
             VALUES (?1,?2,?3,?4,?5,'pending',?6,?7)
             ON CONFLICT(run_id) WHERE effect_type='steer_provider_turn' AND status IN ('pending','running') DO NOTHING",
            params![
                uuid::Uuid::new_v4().simple().to_string(),
                command_id,
                thread_id,
                run_id,
                effect_type,
                serde_json::to_string(effect)?,
                rfc3339(Utc::now()),
            ],
        )?;
    }

    let completed_at = rfc3339(Utc::now());
    tx.execute(
        "INSERT INTO command_receipts(command_id,command_type,thread_id,status,first_sequence,last_sequence,completed_at)
         VALUES (?1,?2,?3,'accepted',?4,?5,?6)",
        params![
            command_id,
            command.command_type(),
            command_thread_id(command).to_string(),
            first_sequence,
            last_sequence,
            completed_at,
        ],
    )?;
    Ok(AppendOutcome {
        duplicate: false,
        first_sequence,
        last_sequence,
    })
}

fn event_type(kind: &DomainEventKind) -> &'static str {
    match kind {
        DomainEventKind::ThreadCreated { .. } => "thread.created",
        DomainEventKind::ThreadUpdated { .. } => "thread.updated",
        DomainEventKind::MessageUpdated { .. } => "message.updated",
        DomainEventKind::RunUpdated { .. } => "run.updated",
        DomainEventKind::TurnItemUpdated { .. } => "turn-item.updated",
        DomainEventKind::RuntimeRequestUpdated { .. } => "runtime-request.updated",
        DomainEventKind::CheckpointUpdated { .. } => "checkpoint.updated",
        DomainEventKind::GitOperationUpdated { .. } => "git-operation.updated",
        DomainEventKind::ThreadDeleted => "thread.deleted",
    }
}

fn apply_projection(tx: &rusqlite::Transaction<'_>, event: &DomainEvent) -> StoreResult<()> {
    match &event.kind {
        DomainEventKind::ThreadCreated { thread } | DomainEventKind::ThreadUpdated { thread } => {
            upsert_thread_tx(tx, thread)?;
        }
        DomainEventKind::MessageUpdated { message } => upsert_message_tx(tx, message)?,
        DomainEventKind::RunUpdated { run } => upsert_run_tx(tx, run)?,
        DomainEventKind::TurnItemUpdated { item } => upsert_item_tx(tx, item)?,
        DomainEventKind::RuntimeRequestUpdated { request } => {
            upsert_runtime_request_tx(tx, request)?
        }
        DomainEventKind::CheckpointUpdated { checkpoint } => upsert_checkpoint_tx(tx, checkpoint)?,
        DomainEventKind::GitOperationUpdated { operation } => {
            upsert_git_operation_tx(tx, operation)?
        }
        DomainEventKind::ThreadDeleted => delete_thread_tx(tx, event)?,
    }
    Ok(())
}
