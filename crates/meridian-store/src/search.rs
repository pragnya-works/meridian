use super::Store;
use super::protocol::{StoreError, StoreRequest, StoreResult};
use meridian_core::domain::{MessageRole, MessageStatus};
use meridian_core::ids::{MessageId, ThreadId};
use meridian_core::search::{SearchQuery, excerpt};
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

const BUSY_WAIT: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MessageMatch {
    pub thread_id: ThreadId,
    pub message_id: MessageId,
    pub role: MessageRole,
    pub excerpt: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MessageMatches {
    pub matches: Vec<MessageMatch>,
    pub more: bool,
}

impl Store {
    pub async fn search_messages(
        &self,
        query: SearchQuery,
        limit: usize,
    ) -> StoreResult<MessageMatches> {
        let Some(path) = self.path.clone() else {
            return self
                .send(|reply| StoreRequest::SearchMessages {
                    query,
                    limit,
                    reply,
                })
                .await;
        };
        let turn = self.searches.clone().acquire_owned().await;
        let turn = turn.map_err(|_| StoreError::WorkerStopped)?;
        tokio::task::spawn_blocking(move || {
            let _turn = turn;
            let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
            let connection = Connection::open_with_flags(path, flags)?;
            connection.busy_timeout(BUSY_WAIT)?;
            search_messages(&connection, &query, limit)
        })
        .await
        .map_err(|_| StoreError::WorkerStopped)?
    }
}

pub(super) fn search_messages(
    connection: &Connection,
    query: &SearchQuery,
    limit: usize,
) -> StoreResult<MessageMatches> {
    let forks = forks_beside_their_source(connection)?;
    let mut statement = connection.prepare(
        "SELECT thread_id,message_id,role,text,status,created_at FROM projection_messages
          ORDER BY rowid DESC",
    )?;
    let mut rows = statement.query([])?;
    let mut found = MessageMatches::default();
    let mut threads = HashSet::new();
    let mut buffer = String::new();
    while let Some(row) = rows.next()? {
        let thread = row.get_ref(0)?.as_str().map_err(rusqlite::Error::from)?;
        if threads.contains(thread) {
            continue;
        }
        if let Some(forked_at) = forks.get(thread)
            && row.get_ref(5)?.as_str().map_err(rusqlite::Error::from)? < forked_at.as_str()
        {
            continue;
        }
        let role: MessageRole = serde_json::from_str(&row.get::<_, String>(2)?)?;
        if !matches!(role, MessageRole::User | MessageRole::Assistant) {
            continue;
        }
        let text = row.get_ref(3)?.as_str().map_err(rusqlite::Error::from)?;
        let Some(at) = query.find(text, &mut buffer) else {
            continue;
        };
        if role == MessageRole::User
            && serde_json::from_str::<MessageStatus>(&row.get::<_, String>(4)?)?
                == MessageStatus::Cancelled
        {
            continue;
        }
        if found.matches.len() == limit {
            found.more = true;
            break;
        }
        let thread_id = ThreadId::parse(thread).map_err(|_| invalid(thread))?;
        let message_id: String = row.get(1)?;
        threads.insert(thread.to_owned());
        found.matches.push(MessageMatch {
            thread_id,
            message_id: MessageId::parse(message_id.as_str()).map_err(|_| invalid(&message_id))?,
            role,
            excerpt: excerpt(text, at),
        });
    }
    Ok(found)
}

fn forks_beside_their_source(connection: &Connection) -> StoreResult<HashMap<String, String>> {
    let mut statement = connection.prepare(
        "SELECT fork.thread_id,fork.created_at FROM projection_threads fork
           JOIN projection_threads source
             ON source.thread_id=fork.payload_json->>'$.forked_from.thread_id'
          WHERE source.archived_at IS NULL",
    )?;
    let forks = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(forks.collect::<rusqlite::Result<_>>()?)
}

fn invalid(id: &str) -> StoreError {
    StoreError::InvalidId(id.to_owned())
}
