use super::attachments::{save_attachments, share_attachments};
use super::deletion::delete_thread_tx;
use super::projections::{
    create_thread_tx, upsert_checkpoint_tx, upsert_git_operation_tx, upsert_item_tx,
    upsert_message_tx, upsert_run_tx, upsert_runtime_request_tx, upsert_thread_tx,
};
use super::protocol::{AppendOutcome, StoreError, StoreResult};
use super::streamed::replace_last_snapshot;
use super::{command_thread_id, rfc3339};
use chrono::Utc;
use meridian_core::ids::MessageId;
use meridian_core::orchestration::{
    CommandDecision, DomainEvent, DomainEventKind, EffectIntent, Inherited, InheritedMessage,
    OrchestrationCommand,
};
use rusqlite::{OptionalExtension, params};

impl super::Store {
    pub async fn receipt(
        &self,
        command: OrchestrationCommand,
    ) -> StoreResult<Option<AppendOutcome>> {
        self.send(|reply| super::StoreRequest::Receipt {
            command: Box::new(command),
            reply,
        })
        .await
    }
}

pub(super) fn receipt(
    connection: &rusqlite::Connection,
    command: &OrchestrationCommand,
) -> StoreResult<Option<AppendOutcome>> {
    let saved = connection
        .query_row(
            "SELECT first_sequence,last_sequence,thread_id,command_type,fingerprint
             FROM command_receipts LEFT JOIN command_fingerprints USING (command_id)
             WHERE command_id=?1",
            params![command.command_id().as_str()],
            |row| {
                let sequences = (row.get(0)?, row.get(1)?);
                let thread = row.get::<_, String>(2)?;
                let kind = row.get::<_, String>(3)?;
                Ok((sequences, thread, kind, row.get::<_, Option<String>>(4)?))
            },
        )
        .optional()?;
    let Some(((first_sequence, last_sequence), thread, kind, saved_fingerprint)) = saved else {
        return Ok(None);
    };
    if thread != command.thread_id().as_str()
        || kind != command.command_type()
        || saved_fingerprint != fingerprint(command)?
    {
        return Err(StoreError::CommandIdConflict);
    }
    Ok(Some(AppendOutcome {
        duplicate: true,
        first_sequence,
        last_sequence,
        ..AppendOutcome::default()
    }))
}

fn fingerprint(command: &OrchestrationCommand) -> StoreResult<Option<String>> {
    let replayable = matches!(
        command,
        OrchestrationCommand::ThreadRewind { .. } | OrchestrationCommand::ThreadRewindUndo { .. }
    );
    let fingerprint = replayable.then(|| serde_json::to_string(command));
    Ok(fingerprint.transpose()?)
}

pub(super) fn append_command_tx(
    tx: &rusqlite::Transaction<'_>,
    command: &OrchestrationCommand,
    decision: &CommandDecision,
    files: &[Vec<u8>],
) -> StoreResult<AppendOutcome> {
    let command_id = command.command_id().to_string();
    if let Some(saved) = receipt(tx, command)? {
        return Ok(saved);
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
        replace_last_snapshot(tx, event, sequence)?;
        apply_projection(tx, event)?;
    }

    let mislabeled = store_inherited(tx, &decision.inherited)?;
    save_attachments(tx, command, files)?;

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
            EffectIntent::PinForkFiles { .. } => (None, "pin_fork_files"),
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
            | EffectIntent::PinForkFiles { thread_id, .. }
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
    if let Some(fingerprint) = fingerprint(command)? {
        tx.execute(
            "INSERT INTO command_fingerprints(command_id,fingerprint) VALUES (?1,?2)",
            params![command_id, fingerprint],
        )?;
    }
    Ok(AppendOutcome {
        duplicate: false,
        first_sequence,
        last_sequence,
        mislabeled,
    })
}

fn store_inherited(
    tx: &rusqlite::Transaction<'_>,
    inherited: &Inherited,
) -> StoreResult<Vec<MessageId>> {
    let mut mislabeled = Vec::new();
    for run in &inherited.runs {
        upsert_run_tx(tx, run)?;
    }
    for InheritedMessage { from, message } in &inherited.messages {
        upsert_message_tx(tx, message)?;
        tx.execute(
            "INSERT INTO message_origins(message_id,origin_id)
             VALUES (?2,COALESCE((SELECT origin_id FROM message_origins WHERE message_id=?1),?1))",
            params![from.as_str(), message.id.as_str()],
        )?;
        mislabeled.extend(share_attachments(tx, from, &message.id)?);
    }
    for item in &inherited.turn_items {
        upsert_item_tx(tx, item)?;
    }
    for request in &inherited.runtime_requests {
        upsert_runtime_request_tx(tx, request)?;
    }
    for checkpoint in &inherited.checkpoints {
        upsert_checkpoint_tx(tx, checkpoint)?;
    }
    Ok(mislabeled)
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
        DomainEventKind::ThreadCreated { thread } => create_thread_tx(tx, thread)?,
        DomainEventKind::ThreadUpdated { thread } => upsert_thread_tx(tx, thread)?,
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
