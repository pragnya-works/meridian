//! Sharing one runtime between the processes that need it.
//!
//! Only one process can own a database. The owner listens on a socket in the
//! data directory, and each `meridian mcp` passes its client's messages on to
//! whoever owns the database at the time. The desktop and `meridian serve` own
//! theirs until they quit. When neither runs, `meridian mcp` starts a host of
//! its own, which quits with its last client or when the desktop wants the
//! database.
//!
//! The socket gives no more than the directory it is in: only the user who
//! owns the data can connect.

use crate::lines::{Lines, failure, not_json, request_id, write_line};
use crate::{McpError, McpServer};
use meridian_core::domain::RuntimeMode;
use meridian_server::Runtime;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

const SOCKET: &str = "mcp.sock";
const MAX_CLIENTS: usize = 64;
/// How long either side waits for the other to say who it is.
const GREETING: Duration = Duration::from_secs(5);
/// How long a host that nobody uses stays, so a client that restarts finds it.
const UNUSED: Duration = Duration::from_secs(3);

/// The first line a client sends.
#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "want",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum Hello {
    /// To use the tools, with threads up to this access.
    Tools { max_access: RuntimeMode },
    /// To own the database instead.
    Database,
}

/// The owner's reply to it. Without an error the client got what it wanted.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Welcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

/// Whether an owner gives the database up to one that asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tenure {
    /// Never. The desktop and `meridian serve` last until the user quits them.
    Permanent,
    /// Unless an agent is at work. It also ends when nobody uses it.
    Interim,
}

/// The owner's side: serves the runtime to other processes.
pub struct Host {
    listener: UnixListener,
    path: PathBuf,
    runtime: Runtime,
    tenure: Tenure,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Host {
    /// Starts to listen in `data_dir`. `runtime` must own the database there,
    /// so a socket that is already there was left by an owner that crashed.
    pub async fn bind(data_dir: &Path, runtime: Runtime, tenure: Tenure) -> io::Result<Self> {
        let path = data_dir.join(SOCKET);
        match tokio::fs::remove_file(&path).await {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let host = Self {
            listener: UnixListener::bind(&path)?,
            path,
            runtime,
            tenure,
        };
        tokio::fs::set_permissions(&host.path, Permissions::from_mode(0o600)).await?;
        Ok(host)
    }

    /// Serves clients until the tenure ends. A permanent one does not.
    pub async fn run(self) -> io::Result<()> {
        let owner = tokio::fs::metadata(&self.path).await?.uid();
        let interim = self.tenure == Tenure::Interim;
        let mut clients = JoinSet::new();
        loop {
            tokio::select! {
                accepted = self.listener.accept(), if clients.len() < MAX_CLIENTS => match accepted {
                    Ok((stream, _)) if stream.peer_cred().is_ok_and(|peer| peer.uid() == owner) => {
                        clients.spawn(attend(stream, self.runtime.clone(), self.tenure));
                    }
                    Ok(_) => tracing::warn!("refused an MCP client of another user"),
                    Err(error) => {
                        tracing::warn!(%error, "could not accept an MCP client");
                        // Such as too many open files, which would repeat at once.
                        sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(ended) = clients.join_next() => match ended {
                    Ok(Ok(Departure::WithDatabase)) => return Ok(()),
                    Ok(Ok(Departure::Done)) => {}
                    Ok(Err(error)) => tracing::debug!(%error, "MCP client disconnected"),
                    Err(error) => tracing::warn!(%error, "MCP client task failed"),
                },
                () = sleep(UNUSED), if interim && clients.is_empty() => return Ok(()),
            }
        }
    }
}

enum Departure {
    Done,
    WithDatabase,
}

async fn attend(
    stream: UnixStream,
    runtime: Runtime,
    tenure: Tenure,
) -> Result<Departure, McpError> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = Lines::new(reader);
    let Ok(hello) = timeout(GREETING, lines.next()).await else {
        return Ok(Departure::Done);
    };
    let Some(hello) = hello? else {
        return Ok(Departure::Done);
    };
    let hello = serde_json::from_slice::<Hello>(&hello);
    let error = match &hello {
        Ok(Hello::Tools { .. }) => None,
        Ok(Hello::Database) if tenure == Tenure::Permanent => {
            Some("Meridian is already open with this data directory.".to_owned())
        }
        Ok(Hello::Database) => match runtime.is_working().await {
            Ok(false) => None,
            Ok(true) => Some(
                "An agent started over MCP is still working. Wait for it to finish, or stop the MCP client that started it.".to_owned(),
            ),
            Err(error) => Some(error.to_string()),
        },
        Err(_) => Some("This Meridian does not know what the client wants. Update both.".to_owned()),
    };
    let refused = error.is_some();
    write_line(&mut writer, &serde_json::to_value(Welcome { error })?).await?;
    match hello {
        Ok(Hello::Tools { max_access }) => {
            let server = McpServer::new(runtime, max_access);
            server.serve(lines.into_inner(), writer).await?;
            Ok(Departure::Done)
        }
        Ok(Hello::Database) if !refused => Ok(Departure::WithDatabase),
        _ => Ok(Departure::Done),
    }
}

/// A client's connection to the owner of the database.
pub struct Link {
    lines: Lines<OwnedReadHalf>,
    writer: OwnedWriteHalf,
}

/// Greets the owner of the database in `data_dir`. `None` means that no owner
/// listens there. The inner error is the owner's refusal.
async fn greet(data_dir: &Path, hello: &Hello) -> Result<Option<Result<Link, String>>, McpError> {
    let stream = match UnixStream::connect(data_dir.join(SOCKET)).await {
        Ok(stream) => stream,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let (reader, writer) = stream.into_split();
    let mut link = Link {
        lines: Lines::new(reader),
        writer,
    };
    let reply = timeout(GREETING, async {
        write_line(&mut link.writer, &serde_json::to_value(hello)?).await?;
        Ok::<_, McpError>(link.lines.next().await?)
    })
    .await;
    let reply = match reply {
        Ok(Ok(reply)) => reply,
        // The owner quit just now.
        Ok(Err(McpError::Io(_))) => None,
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err(io::Error::from(io::ErrorKind::TimedOut).into()),
    };
    let Some(reply) = reply else {
        return Ok(None);
    };
    Ok(Some(
        match serde_json::from_slice::<Welcome>(&reply)?.error {
            Some(refusal) => Err(refusal),
            None => Ok(link),
        },
    ))
}

/// Connects to the owner of the database in `data_dir`, if there is one, to
/// use threads up to `max_access`.
pub async fn connect(
    data_dir: &Path,
    max_access: RuntimeMode,
) -> Result<Option<Link>, SharingError> {
    let link = greet(data_dir, &Hello::Tools { max_access }).await?;
    link.transpose().map_err(SharingError::Refused)
}

/// Asks the owner of the database in `data_dir` to give it up, and returns
/// once it has quit or if there was none.
pub async fn take_over(data_dir: &Path) -> Result<(), SharingError> {
    let link = greet(data_dir, &Hello::Database).await?;
    if let Some(mut link) = link.transpose().map_err(SharingError::Refused)? {
        // It says nothing more, so this waits for its end of the connection
        // to close. Any error means the same.
        let _ = timeout(GREETING, link.lines.next()).await;
    }
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum SharingError {
    #[error("{0}")]
    Refused(String),
    #[error("could not reach the Meridian that owns this data directory: {0}")]
    Unreachable(#[from] McpError),
}

/// Passes messages from a client to the owner of the database and its answers
/// back, until the client is done. `link` is the first owner. It can change in
/// between: tools keep nothing from one call to the next, so `connect` finds
/// the new one.
pub async fn relay<R, W>(
    reader: R,
    mut writer: W,
    link: Link,
    mut connect: impl AsyncFnMut() -> Result<Link, String>,
) -> Result<(), McpError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let mut link = Some(link);
    let mut lines = Lines::new(reader);
    while let Some(line) = lines.next().await? {
        let Ok(message) = serde_json::from_slice::<Value>(&line) else {
            write_line(&mut writer, &not_json()).await?;
            continue;
        };
        // Tools take no notice of anything but requests.
        let Some(id) = request_id(&message) else {
            continue;
        };
        let answer = match ask(&mut link, &message, &mut connect).await {
            Ok(answer) => answer,
            Err(error) => {
                link = None;
                failure(id, -32603, &error)
            }
        };
        write_line(&mut writer, &answer).await?;
    }
    Ok(())
}

async fn ask(
    link: &mut Option<Link>,
    message: &Value,
    connect: &mut impl AsyncFnMut() -> Result<Link, String>,
) -> Result<Value, String> {
    if let Some(open) = link {
        // An owner that quit since the last request did not get this one.
        if write_line(&mut open.writer, message).await.is_ok() {
            return answer(open).await;
        }
    }
    let open = link.insert(connect().await?);
    write_line(&mut open.writer, message)
        .await
        .map_err(|error| error.to_string())?;
    answer(open).await
}

async fn answer(link: &mut Link) -> Result<Value, String> {
    let lost = || {
        "Meridian closed before it answered. The request may have taken effect, so check before you repeat it."
            .to_owned()
    };
    let line = link.lines.next().await.ok().flatten().ok_or_else(lost)?;
    serde_json::from_slice(&line).map_err(|_| lost())
}
