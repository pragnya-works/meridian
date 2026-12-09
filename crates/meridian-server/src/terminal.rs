//! Interactive pseudo-terminal sessions.
//!
//! Terminal output is ephemeral and potentially large, so it is broadcast on a
//! bounded live channel. Only a bounded trailing replay is retained for clients
//! attaching to an existing session; nothing enters the durable event log.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use meridian_core::ids::ThreadId;
use portable_pty::{CommandBuilder, MasterPty, PtySize, native_pty_system};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use tokio::sync::broadcast;

const MIN_ROWS: u16 = 2;
const MIN_COLS: u16 = 2;
const MAX_ROWS: u16 = 240;
const MAX_COLS: u16 = 640;
const MAX_INPUT_BYTES: usize = 64 * 1024;
const REPLAY_BYTES: usize = 512 * 1024;
const OUTPUT_CHUNK_BYTES: usize = 16 * 1024;
const WRITER_QUEUE: usize = 128;
const MAX_SESSIONS: usize = 16;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalOpenInput {
    pub thread_id: ThreadId,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInput {
    pub thread_id: ThreadId,
    /// Base64-encoded bytes so the websocket stays valid UTF-8 JSON.
    pub data: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalResizeInput {
    pub thread_id: ThreadId,
    pub rows: u16,
    pub cols: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalCloseInput {
    pub thread_id: ThreadId,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalSnapshot {
    pub thread_id: ThreadId,
    /// Identifies this shell. A thread's terminal can be closed and reopened,
    /// and the old shell's last output and exit can still be in flight.
    pub session: u64,
    pub rows: u16,
    pub cols: u16,
    pub running: bool,
    /// A bounded trailing byte stream for attaching clients. It can be empty
    /// for a newly spawned shell or after output overflowed earlier history.
    pub replay: String,
    /// Output sequence at the end of replay, counted within `session`.
    /// Clients ignore live chunks at or below it.
    pub sequence: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum TerminalEvent {
    Output {
        thread_id: ThreadId,
        session: u64,
        /// Monotonic chunk sequence within `session`.
        sequence: u64,
        /// Base64-encoded PTY bytes.
        data: String,
    },
    Exit {
        thread_id: ThreadId,
        session: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<String>,
    },
}

#[derive(Debug, thiserror::Error)]
pub enum TerminalError {
    #[error("terminal dimensions must be at least {MIN_ROWS}x{MIN_COLS}")]
    InvalidSize,
    #[error("terminal input is too large")]
    InputTooLarge,
    #[error("terminal input is backed up")]
    InputBusy,
    #[error("terminal input is not valid base64")]
    InvalidInputEncoding,
    #[error("terminal session is not open")]
    SessionMissing,
    #[error("too many terminal sessions are open")]
    TooManySessions,
    #[error("could not start the terminal")]
    SpawnFailed,
    #[error("terminal I/O failed")]
    Io,
}

fn checked_size(rows: u16, cols: u16) -> Result<PtySize, TerminalError> {
    if rows < MIN_ROWS || cols < MIN_COLS {
        return Err(TerminalError::InvalidSize);
    }
    Ok(PtySize {
        rows: rows.min(MAX_ROWS),
        cols: cols.min(MAX_COLS),
        pixel_width: 0,
        pixel_height: 0,
    })
}

#[derive(Debug)]
struct SessionState {
    rows: u16,
    cols: u16,
    /// A ring, so trimming the oldest bytes costs what was added, not the
    /// whole buffer, on every read.
    replay: VecDeque<u8>,
    sequence: u64,
    running: bool,
}

struct TerminalSession {
    id: u64,
    master: Mutex<Box<dyn MasterPty + Send>>,
    input: mpsc::SyncSender<Vec<u8>>,
    killer: Mutex<Box<dyn portable_pty::ChildKiller + Send + Sync>>,
    state: Arc<Mutex<SessionState>>,
}

impl TerminalSession {
    fn spawn(
        id: u64,
        rows: u16,
        cols: u16,
        cwd: &str,
        thread_id: ThreadId,
        events: broadcast::Sender<TerminalEvent>,
    ) -> Result<Self, TerminalError> {
        let size = checked_size(rows, cols)?;
        let pair = native_pty_system()
            .openpty(size)
            .map_err(|_| TerminalError::SpawnFailed)?;
        let mut command = CommandBuilder::new_default_prog();
        command.cwd(cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.env("TERM_PROGRAM", "Meridian");
        command.env("MERIDIAN_TERMINAL", "1");
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|_| TerminalError::SpawnFailed)?;
        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|_| TerminalError::SpawnFailed)?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|_| TerminalError::SpawnFailed)?;
        let (input, input_rx) = mpsc::sync_channel::<Vec<u8>>(WRITER_QUEUE);
        thread::Builder::new()
            .name("meridian-terminal-writer".to_owned())
            .spawn(move || {
                let mut writer = writer;
                while let Ok(bytes) = input_rx.recv() {
                    if writer.write_all(&bytes).is_err() {
                        break;
                    }
                }
            })
            .map_err(|_| TerminalError::SpawnFailed)?;

        let state = Arc::new(Mutex::new(SessionState {
            rows: size.rows,
            cols: size.cols,
            replay: VecDeque::with_capacity(REPLAY_BYTES),
            sequence: 0,
            running: true,
        }));
        let output_state = Arc::clone(&state);
        thread::Builder::new()
            .name("meridian-terminal-reader".to_owned())
            .spawn(move || {
                let mut buf = [0_u8; OUTPUT_CHUNK_BYTES];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) => break,
                        Ok(read) => {
                            let chunk = buf[..read].to_vec();
                            let sequence = {
                                let mut state =
                                    output_state.lock().expect("terminal state poisoned");
                                state.sequence += 1;
                                state.replay.extend(&chunk);
                                if state.replay.len() > REPLAY_BYTES {
                                    let extra = state.replay.len() - REPLAY_BYTES;
                                    state.replay.drain(..extra);
                                }
                                state.sequence
                            };
                            let data = BASE64.encode(chunk);
                            // There can legitimately be no attached clients.
                            let _ = events.send(TerminalEvent::Output {
                                thread_id: thread_id.clone(),
                                session: id,
                                sequence,
                                data,
                            });
                        }
                        Err(_) => break,
                    }
                }
                let status = child.wait().ok();
                {
                    output_state
                        .lock()
                        .expect("terminal state poisoned")
                        .running = false;
                }
                let _ = events.send(TerminalEvent::Exit {
                    thread_id,
                    session: id,
                    exit_code: status.as_ref().map(|status| status.exit_code()),
                    signal: status.and_then(|status| status.signal().map(str::to_owned)),
                });
            })
            .map_err(|_| TerminalError::SpawnFailed)?;

        Ok(Self {
            id,
            master: Mutex::new(pair.master),
            input,
            killer: Mutex::new(killer),
            state,
        })
    }

    fn resize(&self, rows: u16, cols: u16) -> Result<(), TerminalError> {
        let size = checked_size(rows, cols)?;
        self.master
            .lock()
            .expect("terminal master poisoned")
            .resize(size)
            .map_err(|_| TerminalError::Io)?;
        let mut state = self.state.lock().expect("terminal state poisoned");
        state.rows = size.rows;
        state.cols = size.cols;
        Ok(())
    }

    fn running(&self) -> bool {
        self.state.lock().expect("terminal state poisoned").running
    }

    fn write(&self, bytes: Vec<u8>) -> Result<(), TerminalError> {
        if bytes.len() > MAX_INPUT_BYTES {
            return Err(TerminalError::InputTooLarge);
        }
        if !self.running() {
            return Err(TerminalError::SessionMissing);
        }
        self.input.try_send(bytes).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => TerminalError::InputBusy,
            mpsc::TrySendError::Disconnected(_) => TerminalError::SessionMissing,
        })
    }

    fn kill(&self) {
        self.killer
            .lock()
            .expect("terminal killer poisoned")
            .kill()
            .ok();
    }

    fn snapshot(&self, thread_id: ThreadId) -> TerminalSnapshot {
        let mut state = self.state.lock().expect("terminal state poisoned");
        TerminalSnapshot {
            thread_id,
            session: self.id,
            rows: state.rows,
            cols: state.cols,
            running: state.running,
            replay: BASE64.encode(state.replay.make_contiguous()),
            sequence: state.sequence,
        }
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        if let Ok(mut killer) = self.killer.lock() {
            let _ = killer.kill();
        }
    }
}

/// Host-side terminal sessions keyed by their Meridian thread. The service is
/// intentionally small: transport validates workspace ownership, while this
/// type owns process lifetime, bounded replay, resize, and input ordering.
#[derive(Clone)]
pub struct TerminalService {
    sessions: Arc<Mutex<HashMap<ThreadId, Arc<TerminalSession>>>>,
    events: broadcast::Sender<TerminalEvent>,
    next_session: Arc<AtomicU64>,
}

impl Default for TerminalService {
    fn default() -> Self {
        let (events, _) = broadcast::channel(1024);
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            events,
            next_session: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl TerminalService {
    pub fn subscribe(&self) -> broadcast::Receiver<TerminalEvent> {
        self.events.subscribe()
    }

    pub fn open(
        &self,
        thread_id: ThreadId,
        rows: u16,
        cols: u16,
        cwd: &str,
    ) -> Result<TerminalSnapshot, TerminalError> {
        let mut sessions = self.sessions.lock().expect("terminal sessions poisoned");
        if let Some(existing) = sessions.get(&thread_id)
            && existing.running()
        {
            existing.resize(rows, cols)?;
            return Ok(existing.snapshot(thread_id));
        }
        // A shell that exited on its own holds no slot.
        sessions.retain(|_, session| session.running());
        if sessions.len() >= MAX_SESSIONS {
            return Err(TerminalError::TooManySessions);
        }
        let session = Arc::new(TerminalSession::spawn(
            self.next_session.fetch_add(1, Ordering::Relaxed),
            rows,
            cols,
            cwd,
            thread_id.clone(),
            self.events.clone(),
        )?);
        let snapshot = session.snapshot(thread_id.clone());
        sessions.insert(thread_id, session);
        Ok(snapshot)
    }

    pub fn input(&self, input: &TerminalInput) -> Result<(), TerminalError> {
        if input.data.len() > MAX_INPUT_BYTES * 4 / 3 + 8 {
            return Err(TerminalError::InputTooLarge);
        }
        let bytes = BASE64
            .decode(&input.data)
            .map_err(|_| TerminalError::InvalidInputEncoding)?;
        let session = self
            .sessions
            .lock()
            .expect("terminal sessions poisoned")
            .get(&input.thread_id)
            .cloned()
            .ok_or(TerminalError::SessionMissing)?;
        session.write(bytes)
    }

    pub fn resize(&self, input: &TerminalResizeInput) -> Result<(), TerminalError> {
        let session = self
            .sessions
            .lock()
            .expect("terminal sessions poisoned")
            .get(&input.thread_id)
            .cloned()
            .ok_or(TerminalError::SessionMissing)?;
        session.resize(input.rows, input.cols)
    }

    /// Ends the thread's shell. Closing a terminal that already exited, or
    /// was never opened, leaves the same state, so it is not an error.
    pub fn close(&self, thread_id: &ThreadId) {
        let session = self
            .sessions
            .lock()
            .expect("terminal sessions poisoned")
            .remove(thread_id);
        if let Some(session) = session {
            session.kill();
        }
    }

    #[cfg(test)]
    pub fn session_count(&self) -> usize {
        self.sessions
            .lock()
            .expect("terminal sessions poisoned")
            .len()
    }
}
