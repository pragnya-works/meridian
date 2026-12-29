use super::protocol::{OutboxEffect, StoreError, StoreResult};
use super::rfc3339;
use chrono::Utc;
use rusqlite::{Connection, TransactionBehavior, params};

pub(super) fn claim_effects(
    connection: &mut Connection,
    limit: usize,
) -> StoreResult<Vec<OutboxEffect>> {
    let tx = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let rows = {
        let mut statement = tx.prepare(
            "SELECT job.effect_id,job.thread_id,job.run_id,job.input_json
               FROM outbox_effects job LEFT JOIN projection_runs run ON run.run_id=job.run_id
               LEFT JOIN projection_threads thread ON thread.thread_id=job.thread_id
              WHERE job.status='pending'
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"'
                     OR COALESCE(json_extract(thread.payload_json,'$.queue_paused'),0)=0)
                AND (job.effect_type <> 'start_provider_turn' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects closing WHERE closing.thread_id=job.thread_id
                    AND closing.effect_type='close_provider_session' AND closing.status IN ('pending','running')
                ))
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"' OR NOT EXISTS (
                  SELECT 1 FROM projection_git_operations git WHERE git.thread_id=job.thread_id
                    AND git.action='commit' AND git.status IN ('\"pending\"','\"running\"')
                ))
                -- Turns wait for files being reverted, and a revert waits for
                -- the last turn's snapshot.
                AND (job.effect_type <> 'start_provider_turn' OR run.status <> '\"queued\"' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects revert WHERE revert.thread_id=job.thread_id
                    AND revert.effect_type='revert_files' AND revert.status IN ('pending','running')
                ))
                AND (job.effect_type <> 'revert_files' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects before WHERE before.thread_id=job.thread_id
                    AND before.effect_type IN ('capture_checkpoint','close_provider_session')
                    AND before.status IN ('pending','running')
                ))
                AND (job.effect_type NOT IN ('start_provider_turn','capture_checkpoint') OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier JOIN projection_runs prior ON prior.run_id=earlier.run_id
                   WHERE earlier.thread_id=job.thread_id AND earlier.status IN ('pending','running')
                     AND (earlier.effect_type='steer_provider_turn' OR (
                       earlier.effect_type IN ('start_provider_turn','interrupt_provider_turn','capture_checkpoint')
                       AND (prior.ordinal < run.ordinal OR (prior.ordinal = run.ordinal AND job.effect_type='capture_checkpoint'))
                     ))
                     AND earlier.effect_id <> job.effect_id
                ))
                AND (job.effect_type NOT IN ('start_provider_turn','revert_files') OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects pin WHERE pin.effect_type='pin_fork_files'
                    AND pin.status IN ('pending','running')
                    AND (pin.thread_id=job.thread_id
                      OR json_extract(pin.input_json,'$.fork_id')=job.thread_id)
                ))
                AND (job.effect_type <> 'pin_fork_files' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects asked JOIN projection_git_operations git
                    ON git.operation_id=json_extract(asked.input_json,'$.operation_id')
                   WHERE asked.thread_id=job.thread_id AND asked.effect_type='run_git_operation'
                     AND asked.status IN ('pending','running') AND git.action='commit'
                     AND asked.rowid < job.rowid
                ))
                AND (job.effect_type <> 'run_git_operation' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects pin JOIN projection_git_operations git
                    ON git.operation_id=json_extract(job.input_json,'$.operation_id')
                   WHERE pin.thread_id=job.thread_id AND pin.effect_type='pin_fork_files'
                     AND pin.status IN ('pending','running') AND git.action='commit'
                     AND pin.rowid < job.rowid
                ))
                AND (job.effect_type NOT IN ('pin_fork_files','delete_thread_files') OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects pin WHERE pin.effect_type='pin_fork_files'
                    AND pin.status IN ('pending','running')
                    AND json_extract(pin.input_json,'$.fork_id')=job.thread_id
                ))
                AND (job.effect_type <> 'delete_thread_files' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier WHERE earlier.thread_id=job.thread_id
                    AND earlier.status IN ('pending','running') AND earlier.effect_id <> job.effect_id
                ))
                AND (job.effect_type <> 'steer_provider_turn' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier JOIN projection_runs prior ON prior.run_id=earlier.run_id
                   WHERE earlier.thread_id=job.thread_id AND earlier.status IN ('pending','running')
                     AND earlier.effect_type='steer_provider_turn' AND prior.ordinal < run.ordinal
                ))
                -- Messages reach each sub-agent in the order they were written.
                AND (job.effect_type <> 'message_sub_agent' OR NOT EXISTS (
                  SELECT 1 FROM outbox_effects earlier WHERE earlier.thread_id=job.thread_id
                    AND earlier.effect_type='message_sub_agent' AND earlier.status IN ('pending','running')
                    AND json_extract(earlier.input_json,'$.item_id')=json_extract(job.input_json,'$.item_id')
                    AND earlier.rowid < job.rowid
                ))
              ORDER BY job.created_at,job.rowid LIMIT ?1",
        )?;
        statement
            .query_map(params![limit as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, Option<String>>(2)?,
                    row.get::<_, String>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let mut effects = Vec::with_capacity(rows.len());
    for (effect_id, thread_id, run_id, input_json) in rows {
        tx.execute(
            "UPDATE outbox_effects SET status='running',started_at=?2 WHERE effect_id=?1",
            params![effect_id, rfc3339(Utc::now())],
        )?;
        effects.push(OutboxEffect {
            effect_id,
            thread_id: thread_id
                .parse()
                .map_err(|_| StoreError::InvalidId(thread_id.clone()))?,
            run_id: run_id
                .map(|id| id.parse().map_err(|_| StoreError::InvalidId(id.clone())))
                .transpose()?,
            status: "running".to_owned(),
            intent: serde_json::from_str(&input_json)?,
        });
    }
    tx.commit()?;
    Ok(effects)
}

pub(super) fn has_running_effects(connection: &Connection) -> StoreResult<bool> {
    Ok(connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM outbox_effects WHERE status='running')",
        [],
        |row| row.get(0),
    )?)
}

pub(super) fn requeue_running_effects(connection: &mut Connection) -> StoreResult<usize> {
    let count = connection.execute(
        "UPDATE outbox_effects SET status='pending',started_at=NULL WHERE status='running'",
        [],
    )?;
    Ok(count)
}

pub(super) fn release_effect(connection: &mut Connection, effect_id: &str) -> StoreResult<()> {
    connection.execute(
        "UPDATE outbox_effects SET status='pending',started_at=NULL
          WHERE effect_id=?1 AND status='running'",
        params![effect_id],
    )?;
    Ok(())
}

pub(super) fn complete_effect(
    connection: &mut Connection,
    effect_id: &str,
    error: Option<&str>,
) -> StoreResult<()> {
    connection.execute(
        "UPDATE outbox_effects SET status=?2,completed_at=?3,error=?4 WHERE effect_id=?1",
        params![
            effect_id,
            if error.is_some() {
                "failed"
            } else {
                "completed"
            },
            rfc3339(Utc::now()),
            error
        ],
    )?;
    Ok(())
}
