use super::append::append_command_tx;
use super::projections::get_project;
use super::protocol::{AppendOutcome, StoreError, StoreResult};
use meridian_core::ids::{ProjectId, ThreadId};
use meridian_core::orchestration::{CommandDecision, DomainEvent, OrchestrationCommand};
use rusqlite::{Connection, TransactionBehavior, params};

pub(super) fn delete_project(
    connection: &mut Connection,
    project_id: &ProjectId,
    deletions: &[(OrchestrationCommand, CommandDecision)],
) -> StoreResult<Option<AppendOutcome>> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if get_project(&tx, project_id)?.is_none() {
        return Ok(None);
    }
    let mut outcome = AppendOutcome {
        duplicate: false,
        first_sequence: 0,
        last_sequence: 0,
    };
    for (command, decision) in deletions {
        let appended = append_command_tx(&tx, command, decision, &[])?;
        if outcome.first_sequence == 0 {
            outcome.first_sequence = appended.first_sequence;
        }
        outcome.last_sequence = outcome.last_sequence.max(appended.last_sequence);
    }
    let remaining: i64 = tx.query_row(
        "SELECT COUNT(*) FROM projection_threads WHERE project_id=?1",
        params![project_id.as_str()],
        |row| row.get(0),
    )?;
    if remaining > 0 {
        return Err(StoreError::ProjectNotEmpty);
    }
    tx.execute(
        "DELETE FROM projection_projects WHERE project_id=?1",
        params![project_id.as_str()],
    )?;
    tx.commit()?;
    Ok(Some(outcome))
}

pub(super) fn delete_thread_tx(
    tx: &rusqlite::Transaction<'_>,
    event: &DomainEvent,
) -> StoreResult<()> {
    let thread_id = event.thread_id.as_str();
    for table in [
        "projection_messages",
        "projection_runs",
        "projection_turn_items",
        "projection_runtime_requests",
        "projection_checkpoints",
        "projection_git_operations",
        "projection_threads",
        "command_receipts",
        "streamed_snapshots",
    ] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE thread_id=?1"),
            params![thread_id],
        )?;
    }
    tx.execute(
        "DELETE FROM events WHERE thread_id=?1 AND event_id<>?2",
        params![thread_id, event.id.to_string()],
    )?;
    forget_finished_effects(tx, &event.thread_id)
}

pub(super) fn forget_finished_effects(
    connection: &Connection,
    thread_id: &ThreadId,
) -> StoreResult<()> {
    connection.execute(
        "DELETE FROM outbox_effects WHERE thread_id=?1 AND status NOT IN ('pending','running')",
        params![thread_id.as_str()],
    )?;
    Ok(())
}
