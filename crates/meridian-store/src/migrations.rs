use super::protocol::StoreResult;
use super::rfc3339;
use chrono::Utc;
use rusqlite::{Connection, params};

pub(super) fn migrated(mut connection: Connection) -> StoreResult<Connection> {
    migrate(&mut connection)?;
    Ok(connection)
}

fn migrate(connection: &mut Connection) -> StoreResult<()> {
    connection.pragma_update(None, "journal_mode", "WAL")?;
    connection.pragma_update(None, "synchronous", "NORMAL")?;
    connection.pragma_update(None, "foreign_keys", "ON")?;
    connection.execute_batch(
        r#"
        CREATE TABLE IF NOT EXISTS schema_migrations (
          version INTEGER PRIMARY KEY,
          applied_at TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS events (
          sequence INTEGER PRIMARY KEY AUTOINCREMENT,
          event_id TEXT NOT NULL UNIQUE,
          command_id TEXT,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          event_type TEXT NOT NULL,
          occurred_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_events_thread_sequence ON events(thread_id, sequence);
        CREATE INDEX IF NOT EXISTS idx_events_command ON events(command_id);
        CREATE INDEX IF NOT EXISTS idx_events_type_sequence ON events(event_type, sequence);
        CREATE INDEX IF NOT EXISTS idx_message_events_run ON events(run_id, sequence) WHERE event_type='message.updated';

        CREATE TABLE IF NOT EXISTS streamed_snapshots (
          entity_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          latest_sequence INTEGER
        );
        CREATE INDEX IF NOT EXISTS idx_streamed_snapshots_thread ON streamed_snapshots(thread_id);

        CREATE TABLE IF NOT EXISTS command_receipts (
          command_id TEXT PRIMARY KEY,
          command_type TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          status TEXT NOT NULL,
          error TEXT,
          first_sequence INTEGER NOT NULL,
          last_sequence INTEGER NOT NULL,
          completed_at TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_command_receipts_thread ON command_receipts(thread_id, completed_at);

        CREATE TABLE IF NOT EXISTS command_fingerprints (
          command_id TEXT PRIMARY KEY REFERENCES command_receipts(command_id) ON DELETE CASCADE,
          fingerprint TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS attachment_blobs (
          sha256 TEXT PRIMARY KEY,
          size INTEGER NOT NULL CHECK (size = length(content)),
          content BLOB NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_attachment_blobs_size ON attachment_blobs(size);
        CREATE TABLE IF NOT EXISTS attachment_refs (
          message_id TEXT NOT NULL REFERENCES projection_messages(message_id) ON DELETE CASCADE,
          ordinal INTEGER NOT NULL,
          sha256 TEXT NOT NULL REFERENCES attachment_blobs(sha256),
          PRIMARY KEY (message_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_attachment_refs_sha256 ON attachment_refs(sha256);
        CREATE TRIGGER IF NOT EXISTS attachment_refs_deleted AFTER DELETE ON attachment_refs
        BEGIN
          DELETE FROM attachment_blobs WHERE sha256=OLD.sha256
            AND NOT EXISTS (SELECT 1 FROM attachment_refs WHERE sha256=OLD.sha256);
        END;
        CREATE TRIGGER IF NOT EXISTS attachment_refs_repointed AFTER UPDATE OF sha256 ON attachment_refs
        BEGIN
          DELETE FROM attachment_blobs WHERE sha256=OLD.sha256
            AND NOT EXISTS (SELECT 1 FROM attachment_refs WHERE sha256=OLD.sha256);
        END;

        CREATE TABLE IF NOT EXISTS message_origins (
          message_id TEXT PRIMARY KEY REFERENCES projection_messages(message_id) ON DELETE CASCADE,
          origin_id TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS outbox_effects (
          effect_id TEXT PRIMARY KEY,
          command_id TEXT NOT NULL,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          effect_type TEXT NOT NULL,
          status TEXT NOT NULL,
          input_json TEXT NOT NULL,
          created_at TEXT NOT NULL,
          started_at TEXT,
          completed_at TEXT,
          error TEXT
        );
        CREATE INDEX IF NOT EXISTS idx_outbox_status_created ON outbox_effects(status, created_at);
        CREATE INDEX IF NOT EXISTS idx_outbox_thread ON outbox_effects(thread_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_outbox_unfinished_run ON outbox_effects(thread_id, run_id, effect_type)
          WHERE status IN ('pending', 'running');
        CREATE UNIQUE INDEX IF NOT EXISTS idx_outbox_one_steer_per_run ON outbox_effects(run_id)
          WHERE effect_type='steer_provider_turn' AND status IN ('pending', 'running');

        CREATE TABLE IF NOT EXISTS projection_projects (
          project_id TEXT PRIMARY KEY,
          title TEXT NOT NULL,
          workspace_root TEXT NOT NULL,
          archived_at TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS projection_threads (
          thread_id TEXT PRIMARY KEY,
          project_id TEXT NOT NULL,
          title TEXT NOT NULL,
          provider_instance_id TEXT NOT NULL,
          model TEXT,
          runtime_mode TEXT NOT NULL,
          interaction_mode TEXT NOT NULL,
          branch TEXT,
          worktree_path TEXT,
          archived_at TEXT,
          settled_at TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_threads_project ON projection_threads(project_id, updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_projection_threads_updated ON projection_threads(updated_at DESC);
        CREATE INDEX IF NOT EXISTS idx_projection_threads_archived ON projection_threads(archived_at, thread_id)
          WHERE archived_at IS NOT NULL;

        CREATE TRIGGER IF NOT EXISTS preserve_active_rewind
        BEFORE UPDATE OF payload_json ON projection_threads
        WHEN json_type(OLD.payload_json,'$.rewind') = 'object'
          AND json_type(NEW.payload_json,'$.rewind') IS NULL
        BEGIN
          SELECT RAISE(ABORT, 'Use a version of Meridian that supports thread rewind.');
        END;

        CREATE TABLE IF NOT EXISTS projection_messages (
          message_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          role TEXT NOT NULL,
          status TEXT NOT NULL,
          text TEXT NOT NULL,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_messages_thread ON projection_messages(thread_id, created_at, message_id);
        CREATE INDEX IF NOT EXISTS idx_projection_messages_run ON projection_messages(run_id);

        CREATE TABLE IF NOT EXISTS projection_runs (
          run_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          ordinal INTEGER NOT NULL,
          status TEXT NOT NULL,
          trigger_message_id TEXT,
          created_at TEXT NOT NULL,
          started_at TEXT,
          completed_at TEXT,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_runs_thread ON projection_runs(thread_id, ordinal);
        CREATE INDEX IF NOT EXISTS idx_projection_runs_trigger ON projection_runs(trigger_message_id);
        CREATE INDEX IF NOT EXISTS idx_projection_runs_active ON projection_runs(thread_id, status) WHERE completed_at IS NULL;

        CREATE TRIGGER IF NOT EXISTS preserve_rewound_turns
        BEFORE INSERT ON projection_runs
        WHEN json_extract(NEW.payload_json,'$.metadata.after_rewind') IS NULL
          AND NOT EXISTS (SELECT 1 FROM projection_runs WHERE run_id = NEW.run_id)
          AND EXISTS (
            SELECT 1 FROM projection_threads
            WHERE thread_id = NEW.thread_id AND json_type(payload_json,'$.rewind') = 'object'
          )
        BEGIN
          SELECT RAISE(ABORT, 'Use a version of Meridian that supports thread rewind.');
        END;

        CREATE TABLE IF NOT EXISTS projection_turn_items (
          item_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          ordinal INTEGER NOT NULL,
          kind TEXT NOT NULL,
          status TEXT NOT NULL,
          title TEXT,
          text TEXT,
          created_at TEXT NOT NULL,
          updated_at TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_items_thread ON projection_turn_items(thread_id, ordinal);
        CREATE INDEX IF NOT EXISTS idx_projection_items_run ON projection_turn_items(run_id, ordinal);

        CREATE TABLE IF NOT EXISTS projection_runtime_requests (
          request_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT,
          kind TEXT NOT NULL,
          prompt TEXT NOT NULL,
          payload_json TEXT,
          created_at TEXT NOT NULL,
          resolved_at TEXT,
          decision TEXT,
          full_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_requests_thread ON projection_runtime_requests(thread_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_projection_requests_open ON projection_runtime_requests(thread_id) WHERE resolved_at IS NULL;

        CREATE TABLE IF NOT EXISTS projection_checkpoints (
          checkpoint_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          run_id TEXT NOT NULL,
          ordinal INTEGER NOT NULL,
          status TEXT NOT NULL,
          commit_id TEXT,
          created_at TEXT NOT NULL,
          payload_json TEXT NOT NULL,
          UNIQUE(thread_id, ordinal)
        );
        CREATE INDEX IF NOT EXISTS idx_projection_checkpoints_thread ON projection_checkpoints(thread_id, ordinal);

        CREATE TABLE IF NOT EXISTS projection_git_operations (
          operation_id TEXT PRIMARY KEY,
          thread_id TEXT NOT NULL,
          action TEXT NOT NULL,
          status TEXT NOT NULL,
          created_at TEXT NOT NULL,
          payload_json TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS idx_projection_git_operations_thread ON projection_git_operations(thread_id, created_at);
        "#,
    )?;
    connection.execute(
        "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES (1, ?1)",
        params![rfc3339(Utc::now())],
    )?;
    Ok(())
}
