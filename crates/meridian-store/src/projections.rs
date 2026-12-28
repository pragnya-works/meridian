use super::protocol::{StoreError, StoreResult, StoredEvent};
use super::rfc3339;
use chrono::{DateTime, Utc};
use meridian_core::domain::{
    Checkpoint, Message, Project, Run, RuntimeRequest, Thread, ThreadState, TurnItem,
};
use meridian_core::git::{GitAction, GitOperation};
use meridian_core::ids::{ProjectId, ThreadId};
use rusqlite::{Connection, OptionalExtension, params};

pub(super) fn upsert_project(connection: &mut Connection, project: &Project) -> StoreResult<()> {
    connection.execute(
        "INSERT INTO projection_projects(project_id,title,workspace_root,archived_at,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7)
         ON CONFLICT(project_id) DO UPDATE SET title=excluded.title,workspace_root=excluded.workspace_root,
           archived_at=excluded.archived_at,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            project.id.to_string(), project.title, project.workspace_root,
            project.archived_at.map(rfc3339), rfc3339(project.created_at), rfc3339(project.updated_at), serde_json::to_string(project)?
        ],
    )?;
    Ok(())
}

pub(super) fn get_project(
    connection: &Connection,
    project_id: &ProjectId,
) -> StoreResult<Option<Project>> {
    let payload = connection
        .query_row(
            "SELECT payload_json FROM projection_projects WHERE project_id=?1",
            params![project_id.to_string()],
            |row| row.get::<_, String>(0),
        )
        .optional()?;
    payload
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .transpose()
}

pub(super) fn upsert_thread_tx(tx: &rusqlite::Transaction<'_>, thread: &Thread) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_threads(thread_id,project_id,title,provider_instance_id,model,runtime_mode,interaction_mode,branch,worktree_path,archived_at,settled_at,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
         ON CONFLICT(thread_id) DO UPDATE SET title=excluded.title,provider_instance_id=excluded.provider_instance_id,
           model=excluded.model,runtime_mode=excluded.runtime_mode,interaction_mode=excluded.interaction_mode,branch=excluded.branch,
           worktree_path=excluded.worktree_path,archived_at=excluded.archived_at,settled_at=excluded.settled_at,
           updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            thread.id.to_string(), thread.project_id.to_string(), thread.title,
            thread.model_selection.provider_instance_id, thread.model_selection.model,
            serde_json::to_string(&thread.runtime_mode)?, serde_json::to_string(&thread.interaction_mode)?,
            thread.branch, thread.worktree_path, thread.archived_at.map(rfc3339), thread.settled_at.map(rfc3339),
            rfc3339(thread.created_at), rfc3339(thread.updated_at), serde_json::to_string(thread)?
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_message_tx(
    tx: &rusqlite::Transaction<'_>,
    message: &Message,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_messages(message_id,thread_id,run_id,role,status,text,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(message_id) DO UPDATE SET run_id=excluded.run_id,role=excluded.role,status=excluded.status,
           text=excluded.text,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            message.id.to_string(), message.thread_id.to_string(), message.run_id.as_ref().map(ToString::to_string),
            serde_json::to_string(&message.role)?, serde_json::to_string(&message.status)?, message.text,
            rfc3339(message.created_at), rfc3339(message.updated_at), serde_json::to_string(message)?
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_run_tx(tx: &rusqlite::Transaction<'_>, run: &Run) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_runs(run_id,thread_id,ordinal,status,trigger_message_id,created_at,started_at,completed_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
         ON CONFLICT(run_id) DO UPDATE SET ordinal=excluded.ordinal,status=excluded.status,trigger_message_id=excluded.trigger_message_id,
           started_at=excluded.started_at,completed_at=excluded.completed_at,payload_json=excluded.payload_json",
        params![
            run.id.to_string(), run.thread_id.to_string(), run.ordinal, serde_json::to_string(&run.status)?,
            run.trigger_message_id.as_ref().map(ToString::to_string), rfc3339(run.created_at),
            run.started_at.map(rfc3339), run.completed_at.map(rfc3339), serde_json::to_string(run)?
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_item_tx(tx: &rusqlite::Transaction<'_>, item: &TurnItem) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_turn_items(item_id,thread_id,run_id,ordinal,kind,status,title,text,created_at,updated_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
         ON CONFLICT(item_id) DO UPDATE SET run_id=excluded.run_id,ordinal=excluded.ordinal,kind=excluded.kind,status=excluded.status,title=excluded.title,
           text=excluded.text,updated_at=excluded.updated_at,payload_json=excluded.payload_json",
        params![
            item.id.to_string(), item.thread_id.to_string(), item.run_id.as_ref().map(ToString::to_string), item.ordinal,
            serde_json::to_string(&item.kind)?, serde_json::to_string(&item.status)?, item.title, item.text,
            rfc3339(item.created_at), rfc3339(item.updated_at), serde_json::to_string(item)?
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_runtime_request_tx(
    tx: &rusqlite::Transaction<'_>,
    request: &RuntimeRequest,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_runtime_requests(request_id,thread_id,run_id,kind,prompt,payload_json,created_at,resolved_at,decision,full_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10)
         ON CONFLICT(request_id) DO UPDATE SET resolved_at=excluded.resolved_at,decision=excluded.decision,full_json=excluded.full_json",
        params![
            request.id.to_string(), request.thread_id.to_string(), request.run_id.as_ref().map(ToString::to_string),
            serde_json::to_string(&request.kind)?, request.prompt,
            request.payload.as_ref().map(serde_json::to_string).transpose()?,
            rfc3339(request.created_at), request.resolved_at.map(rfc3339),
            request.decision.as_ref().map(serde_json::to_string).transpose()?,
            serde_json::to_string(request)?
        ],
    )?;
    Ok(())
}

pub(super) fn upsert_checkpoint_tx(
    tx: &rusqlite::Transaction<'_>,
    checkpoint: &Checkpoint,
) -> StoreResult<()> {
    tx.execute(
        "INSERT INTO projection_checkpoints(checkpoint_id,thread_id,run_id,ordinal,status,commit_id,created_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8)
         ON CONFLICT(checkpoint_id) DO UPDATE SET status=excluded.status,commit_id=excluded.commit_id,payload_json=excluded.payload_json",
        params![
            checkpoint.id.to_string(), checkpoint.thread_id.to_string(), checkpoint.run_id.to_string(),
            checkpoint.ordinal, serde_json::to_string(&checkpoint.status)?, checkpoint.commit_id,
            rfc3339(checkpoint.created_at), serde_json::to_string(checkpoint)?
        ],
    )?;
    Ok(())
}

pub(super) fn create_thread_tx(tx: &rusqlite::Transaction<'_>, thread: &Thread) -> StoreResult<()> {
    let taken: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM projection_threads WHERE thread_id=?1)",
        params![thread.id.as_str()],
        |row| row.get(0),
    )?;
    if taken {
        return Err(StoreError::ThreadExists);
    }
    upsert_thread_tx(tx, thread)
}

pub(super) fn upsert_git_operation_tx(
    tx: &rusqlite::Transaction<'_>,
    operation: &GitOperation,
) -> StoreResult<()> {
    let action = match operation.action {
        GitAction::Commit { .. } => "commit",
        GitAction::Push => "push",
        GitAction::CreatePullRequest { .. } => "create-pull-request",
    };
    tx.execute(
        "INSERT INTO projection_git_operations(operation_id,thread_id,action,status,created_at,payload_json)
         VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT(operation_id) DO UPDATE SET status=excluded.status,payload_json=excluded.payload_json",
        params![
            operation.id.to_string(), operation.thread_id.to_string(), action,
            serde_json::to_string(&operation.status)?, rfc3339(operation.created_at),
            serde_json::to_string(operation)?
        ],
    )?;
    Ok(())
}

pub(super) fn get_thread(
    connection: &Connection,
    thread_id: &ThreadId,
) -> StoreResult<Option<Thread>> {
    let thread_payload: Option<String> = connection
        .query_row(
            "SELECT payload_json FROM projection_threads WHERE thread_id=?1",
            params![thread_id.to_string()],
            |row| row.get(0),
        )
        .optional()?;
    Ok(thread_payload
        .map(|payload| serde_json::from_str(&payload))
        .transpose()?)
}

pub(super) fn load_thread(
    connection: &Connection,
    thread_id: &ThreadId,
) -> StoreResult<ThreadState> {
    let thread = get_thread(connection, thread_id)?;

    let mut statement = connection.prepare("SELECT payload_json FROM projection_messages WHERE thread_id=?1 ORDER BY created_at,message_id")?;
    let messages = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Message>, _>>()?;

    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_runs WHERE thread_id=?1 ORDER BY ordinal")?;
    let runs = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Run>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_turn_items WHERE thread_id=?1 ORDER BY ordinal",
    )?;
    let turn_items = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<TurnItem>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT full_json FROM projection_runtime_requests WHERE thread_id=?1 ORDER BY created_at,request_id",
    )?;
    let runtime_requests = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<RuntimeRequest>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_checkpoints WHERE thread_id=?1 ORDER BY ordinal",
    )?;
    let checkpoints = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<Checkpoint>, _>>()?;

    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_git_operations WHERE thread_id=?1 ORDER BY created_at,operation_id",
    )?;
    let git_operations = statement
        .query_map(params![thread_id.to_string()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload))
        .collect::<Result<Vec<GitOperation>, _>>()?;

    Ok(ThreadState {
        thread,
        messages,
        runs,
        turn_items,
        runtime_requests,
        checkpoints,
        git_operations,
    })
}

pub(super) fn list_threads(connection: &Connection) -> StoreResult<Vec<Thread>> {
    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_threads ORDER BY updated_at DESC")?;
    statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

pub(super) fn archived_before(
    connection: &Connection,
    cutoff: DateTime<Utc>,
    after: Option<(DateTime<Utc>, ThreadId)>,
    limit: usize,
) -> StoreResult<Vec<Thread>> {
    let mut statement = connection.prepare(
        "SELECT payload_json FROM projection_threads
          WHERE archived_at IS NOT NULL AND archived_at<=?1 AND (archived_at,thread_id)>(?2,?3)
          ORDER BY archived_at,thread_id LIMIT ?4",
    )?;
    let (after_time, after_id) = after
        .map(|(time, id)| (rfc3339(time), id.to_string()))
        .unwrap_or_default();
    statement
        .query_map(
            params![rfc3339(cutoff), after_time, after_id, limit as i64],
            |row| row.get::<_, String>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

pub(super) fn list_projects(connection: &Connection) -> StoreResult<Vec<Project>> {
    let mut statement = connection
        .prepare("SELECT payload_json FROM projection_projects ORDER BY updated_at DESC")?;
    statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|payload| serde_json::from_str(&payload).map_err(StoreError::from))
        .collect()
}

pub(super) fn events_after(
    connection: &Connection,
    sequence: i64,
    limit: usize,
) -> StoreResult<Vec<StoredEvent>> {
    let mut statement = connection.prepare(
        "SELECT sequence,payload_json FROM events WHERE sequence>?1 ORDER BY sequence LIMIT ?2",
    )?;
    statement
        .query_map(params![sequence, limit as i64], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|(sequence, payload)| {
            Ok(StoredEvent {
                sequence,
                event: serde_json::from_str(&payload)?,
            })
        })
        .collect()
}
