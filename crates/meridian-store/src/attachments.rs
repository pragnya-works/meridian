use super::Store;
use super::protocol::{StoreError, StoreRequest, StoreResult};
use meridian_core::domain::{Attachment, Message};
use meridian_core::ids::MessageId;
use meridian_core::orchestration::OrchestrationCommand;
use rusqlite::{
    Connection, OptionalExtension, Transaction, TransactionBehavior, params, params_from_iter,
};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[cfg(test)]
mod tests;

const QUOTA: i64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttachmentUpgrade {
    Moved { mislabeled: Option<MessageId> },
    Finished { unplaced: usize },
}

impl Store {
    pub async fn attachment_bytes(
        &self,
        message_id: MessageId,
        index: usize,
    ) -> StoreResult<Vec<u8>> {
        self.find_attachment_bytes(message_id, index)
            .await?
            .ok_or_else(|| rusqlite::Error::QueryReturnedNoRows.into())
    }

    pub async fn find_attachment_bytes(
        &self,
        message_id: MessageId,
        index: usize,
    ) -> StoreResult<Option<Vec<u8>>> {
        self.send(|reply| StoreRequest::AttachmentBytes {
            message_id,
            index,
            reply,
        })
        .await
    }

    pub async fn unused_attachments(
        &self,
        hashes: HashSet<String>,
    ) -> StoreResult<HashSet<String>> {
        self.send(|reply| StoreRequest::UnusedAttachments { hashes, reply })
            .await
    }

    pub async fn upgrade_next_attachment(&self) -> StoreResult<AttachmentUpgrade> {
        self.send(|reply| StoreRequest::UpgradeNextAttachment { reply })
            .await
    }
}

pub(super) fn attachment_bytes(
    connection: &Connection,
    message_id: &MessageId,
    index: usize,
) -> StoreResult<Option<Vec<u8>>> {
    let key = params![message_id.as_str(), index as i64];
    let found = connection
        .query_row(
            "SELECT blob.content FROM attachment_refs ref JOIN attachment_blobs blob USING(sha256)
              WHERE ref.message_id=?1 AND ref.ordinal=?2",
            key,
            |row| row.get(0),
        )
        .optional()?;
    if found.is_some() || !awaits_upgrade(connection)? {
        return Ok(found);
    }
    let found = connection.query_row(
        "SELECT content FROM message_attachments WHERE message_id=?1 AND ordinal=?2",
        key,
        |row| row.get(0),
    );
    Ok(found.optional()?)
}

pub(super) fn unused_attachments(
    connection: &Connection,
    hashes: HashSet<String>,
) -> StoreResult<HashSet<String>> {
    if awaits_upgrade(connection)?
        && connection.query_row(
            "SELECT EXISTS(SELECT 1 FROM message_attachments
               JOIN projection_messages USING(message_id))",
            [],
            |row| row.get(0),
        )?
    {
        return Ok(HashSet::new());
    }
    let mut uses = connection.prepare("SELECT 1 FROM attachment_refs WHERE sha256=?1")?;
    let mut unused = HashSet::new();
    for sha256 in hashes {
        if !uses.exists(params![sha256])? {
            unused.insert(sha256);
        }
    }
    Ok(unused)
}

pub(super) fn save_attachments(
    tx: &Transaction<'_>,
    command: &OrchestrationCommand,
    files: &[Vec<u8>],
) -> StoreResult<()> {
    let submitted = command
        .submitted_message()
        .filter(|(_, _, attachments)| !attachments.is_empty());
    let (message_id, attachments) = match (submitted, files.is_empty()) {
        (Some((message_id, _, attachments)), false) => (message_id, attachments),
        (None, true) => return Ok(()),
        _ => return Err(StoreError::InvalidAttachments),
    };
    if attachments.len() != files.len() {
        return Err(StoreError::InvalidAttachments);
    }
    for (index, (meta, file)) in attachments.iter().zip(files).enumerate() {
        save(tx, message_id, index, meta, file)?;
    }
    if stored_bytes(tx)? > QUOTA {
        return Err(StoreError::AttachmentQuota);
    }
    Ok(())
}

pub(super) fn share_attachments(
    tx: &Transaction<'_>,
    from: &MessageId,
    to: &MessageId,
) -> StoreResult<Vec<MessageId>> {
    let mut mislabeled = Vec::new();
    if awaits_upgrade(tx)? {
        while let Some(old) = old_attachment(tx, Some(from))? {
            mislabeled.extend(move_attachment(tx, &old)?);
        }
    }
    tx.execute(
        "INSERT INTO attachment_refs(message_id,ordinal,sha256)
         SELECT ?2,ordinal,sha256 FROM attachment_refs WHERE message_id=?1",
        params![from.as_str(), to.as_str()],
    )?;
    Ok(mislabeled)
}

fn save(
    tx: &Transaction<'_>,
    message_id: &MessageId,
    index: usize,
    meta: &Attachment,
    file: &[u8],
) -> StoreResult<()> {
    let sha256 = hash(file);
    if meta.size != file.len() || meta.sha256 != sha256 {
        return Err(StoreError::InvalidAttachments);
    }
    tx.execute(
        "INSERT INTO attachment_blobs(sha256,size,content) VALUES (?1,?2,?3)
         ON CONFLICT(sha256) DO UPDATE SET size=excluded.size,content=excluded.content
          WHERE content IS NOT excluded.content",
        params![sha256, file.len() as i64, file],
    )?;
    tx.execute(
        "INSERT INTO attachment_refs(message_id,ordinal,sha256) VALUES (?1,?2,?3)",
        params![message_id.as_str(), index as i64, sha256],
    )?;
    Ok(())
}

fn stored_bytes(connection: &Connection) -> StoreResult<i64> {
    let sum = |query: &str| connection.query_row(query, [], |row| row.get::<_, i64>(0));
    let stored = sum("SELECT COALESCE(SUM(size),0) FROM attachment_blobs")?;
    if !awaits_upgrade(connection)? {
        return Ok(stored);
    }
    Ok(stored + sum("SELECT COALESCE(SUM(size),0) FROM message_attachments")?)
}

fn awaits_upgrade(connection: &Connection) -> StoreResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='message_attachments')",
        [],
        |row| row.get(0),
    )?)
}

fn hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

pub(super) fn upgrade_next(connection: &mut Connection) -> StoreResult<AttachmentUpgrade> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if !awaits_upgrade(&tx)? {
        return Ok(AttachmentUpgrade::Finished { unplaced: 0 });
    }
    let next = old_attachment(&tx, None)?;
    let done = match next {
        Some(old) => AttachmentUpgrade::Moved {
            mislabeled: move_attachment(&tx, &old)?,
        },
        None => AttachmentUpgrade::Finished {
            unplaced: retire_old_table(&tx)?,
        },
    };
    tx.commit()?;
    Ok(done)
}

struct OldAttachment {
    row: i64,
    message_id: String,
    ordinal: i64,
    sha256: String,
    message: String,
}

fn old_attachment(
    tx: &Transaction<'_>,
    of: Option<&MessageId>,
) -> StoreResult<Option<OldAttachment>> {
    let next = match of {
        Some(_) => "WHERE old.message_id=?1 ORDER BY old.ordinal LIMIT 1",
        None => "ORDER BY old.rowid LIMIT 1",
    };
    let query = format!(
        "SELECT old.rowid,old.message_id,old.ordinal,old.content,message.payload_json
           FROM message_attachments old JOIN projection_messages message USING(message_id)
          {next}"
    );
    let found = tx.query_row(&query, params_from_iter(of.map(MessageId::as_str)), |row| {
        let content = row.get_ref(3)?.as_blob()?;
        Ok(OldAttachment {
            row: row.get(0)?,
            message_id: row.get(1)?,
            ordinal: row.get(2)?,
            sha256: hash(content),
            message: row.get(4)?,
        })
    });
    Ok(found.optional()?)
}

fn move_attachment(tx: &Transaction<'_>, old: &OldAttachment) -> StoreResult<Option<MessageId>> {
    tx.execute(
        "INSERT INTO attachment_blobs(sha256,size,content)
         SELECT ?1,length(content),content FROM message_attachments WHERE rowid=?2
         ON CONFLICT(sha256) DO UPDATE SET size=excluded.size,content=excluded.content
          WHERE content IS NOT excluded.content",
        params![old.sha256, old.row],
    )?;
    tx.execute(
        "INSERT INTO attachment_refs(message_id,ordinal,sha256) VALUES (?1,?2,?3)
         ON CONFLICT(message_id,ordinal) DO UPDATE SET sha256=excluded.sha256",
        params![old.message_id, old.ordinal, old.sha256],
    )?;
    let kept: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM message_attachments old
           JOIN attachment_refs ref USING(message_id,ordinal)
           JOIN attachment_blobs blob USING(sha256)
          WHERE old.rowid=?1 AND blob.content IS old.content)",
        params![old.row],
        |row| row.get(0),
    )?;
    if !kept {
        return Err(StoreError::AttachmentNotMoved);
    }
    tx.execute(
        "DELETE FROM message_attachments WHERE rowid=?1",
        params![old.row],
    )?;
    let message = serde_json::from_str::<Message>(&old.message).ok();
    let label = message
        .as_ref()
        .zip(usize::try_from(old.ordinal).ok())
        .and_then(|(message, index)| message.attachments.get(index));
    if label.is_some_and(|label| label.sha256 == old.sha256) {
        return Ok(None);
    }
    Ok(MessageId::parse(old.message_id.as_str()).ok())
}

fn retire_old_table(tx: &Transaction<'_>) -> StoreResult<usize> {
    let unplaced: i64 = tx.query_row("SELECT COUNT(*) FROM message_attachments", [], |row| {
        row.get(0)
    })?;
    if unplaced == 0 {
        tx.execute_batch("DROP TABLE message_attachments")?;
    }
    Ok(usize::try_from(unplaced).unwrap_or_default())
}
