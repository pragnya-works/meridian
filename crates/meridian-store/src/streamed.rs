use super::protocol::StoreResult;
use meridian_core::domain::MessageStatus;
use meridian_core::orchestration::{DomainEvent, DomainEventKind};
use rusqlite::{OptionalExtension, Transaction, params};

pub(super) fn replace_last_snapshot(
    tx: &Transaction<'_>,
    event: &DomainEvent,
    sequence: i64,
) -> StoreResult<()> {
    let (entity, streaming) = match &event.kind {
        DomainEventKind::MessageUpdated { message } => (
            message.id.as_str(),
            message.status == MessageStatus::Streaming,
        ),
        DomainEventKind::TurnItemUpdated { item } => (item.id.as_str(), item.status.is_open()),
        _ => return Ok(()),
    };
    let known = tx
        .query_row(
            "SELECT latest_sequence FROM streamed_snapshots WHERE entity_id=?1",
            params![entity],
            |row| row.get::<_, Option<i64>>(0),
        )
        .optional()?;
    let Some(latest) = known else {
        if streaming {
            tx.execute(
                "INSERT INTO streamed_snapshots(entity_id,thread_id) VALUES (?1,?2)",
                params![entity, event.thread_id.as_str()],
            )?;
        }
        return Ok(());
    };
    if let Some(latest) = latest {
        tx.execute("DELETE FROM events WHERE sequence=?1", params![latest])?;
    }
    if streaming {
        tx.execute(
            "UPDATE streamed_snapshots SET latest_sequence=?2 WHERE entity_id=?1",
            params![entity, sequence],
        )?;
    } else {
        tx.execute(
            "DELETE FROM streamed_snapshots WHERE entity_id=?1",
            params![entity],
        )?;
    }
    Ok(())
}
