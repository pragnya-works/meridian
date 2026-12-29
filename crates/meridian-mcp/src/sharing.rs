use crate::lines::{Lines, failure, not_json, request_id, write_line};
use crate::{McpError, McpServer};
use meridian_core::domain::RuntimeMode;
use meridian_server::Runtime;
use meridian_server::transport::{TransportConfig, serve};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs::Permissions;
use std::io;
use std::net::Ipv4Addr;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout};

const SOCKET: &str = "mcp.sock";
const MAX_CLIENTS: usize = 64;
const GREETING: Duration = Duration::from_secs(5);
const UNUSED: Duration = Duration::from_secs(3);
const DISCONNECT: Duration = Duration::from_secs(2);
const ALREADY_OPEN: &str = "Meridian is already open with this data directory.";
const AT_WORK: &str = "An agent started over MCP is still working. Open the Meridian app to follow it or to answer what it asks, wait for it to finish, or stop the MCP client that started it.";

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "want",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
enum Hello {
    Tools {
        max_access: RuntimeMode,
    },
    Database {
        #[serde(default)]
        attach: bool,
    },
}

#[derive(Default, Serialize, Deserialize)]
struct Welcome {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    server: Option<Server>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tenure {
    Permanent,
    Interim,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Server {
    pub url: String,
    pub auth_token: String,
}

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

    pub async fn run(self) -> io::Result<()> {
        let owner = tokio::fs::metadata(&self.path).await?.uid();
        let interim = self.tenure == Tenure::Interim;
        let mut clients = JoinSet::new();
        let claimed = Arc::default();
        loop {
            tokio::select! {
                accepted = self.listener.accept(), if clients.len() < MAX_CLIENTS => match accepted {
                    Ok((stream, _)) if stream.peer_cred().is_ok_and(|peer| peer.uid() == owner) => {
                        clients.spawn(attend(stream, self.runtime.clone(), self.tenure, Arc::clone(&claimed)));
                    }
                    Ok(_) => tracing::warn!("refused an MCP client of another user"),
                    Err(error) => {
                        tracing::warn!(%error, "could not accept an MCP client");
                        sleep(Duration::from_millis(100)).await;
                    }
                },
                Some(ended) = clients.join_next() => match ended {
                    Ok(Ok(Departure::WithDatabase(_))) => return Ok(()),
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
    WithDatabase(#[expect(dead_code, reason = "keeps others out while the host quits")] Claim),
}

struct Claim(Arc<AtomicBool>);

impl Claim {
    fn new(claimed: Arc<AtomicBool>) -> Option<Self> {
        let taken = claimed.swap(true, Ordering::SeqCst);
        if taken { None } else { Some(Self(claimed)) }
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

async fn attend(
    stream: UnixStream,
    runtime: Runtime,
    tenure: Tenure,
    claimed: Arc<AtomicBool>,
) -> Result<Departure, McpError> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = Lines::new(reader);
    let Ok(hello) = timeout(GREETING, lines.next()).await else {
        return Ok(Departure::Done);
    };
    let Some(hello) = hello? else {
        return Ok(Departure::Done);
    };
    let claim = match serde_json::from_slice::<Hello>(&hello) {
        Ok(Hello::Tools { max_access }) => {
            welcome(&mut writer, Welcome::default()).await?;
            let server = McpServer::new(runtime, max_access);
            server.serve(lines.into_inner(), writer).await?;
            return Ok(Departure::Done);
        }
        Ok(Hello::Database { attach }) => {
            let claim = (tenure == Tenure::Interim).then(|| Claim::new(claimed));
            match claim.flatten() {
                Some(claim) => match runtime.is_working().await {
                    Ok(false) => Ok(claim),
                    Ok(true) if attach => {
                        lend(runtime, lines, writer, claim).await?;
                        return Ok(Departure::Done);
                    }
                    Ok(true) => Err(AT_WORK.to_owned()),
                    Err(error) => Err(error.to_string()),
                },
                None => Err(ALREADY_OPEN.to_owned()),
            }
        }
        Err(_) => Err("This Meridian does not know what the client wants. Update both.".to_owned()),
    };
    match claim {
        Ok(claim) => {
            welcome(&mut writer, Welcome::default()).await?;
            Ok(Departure::WithDatabase(claim))
        }
        Err(error) => {
            let error = Some(error);
            welcome(
                &mut writer,
                Welcome {
                    error,
                    server: None,
                },
            )
            .await?;
            Ok(Departure::Done)
        }
    }
}

async fn welcome(writer: &mut OwnedWriteHalf, welcome: Welcome) -> Result<(), McpError> {
    write_line(writer, &serde_json::to_value(welcome)?).await
}

async fn lend(
    runtime: Runtime,
    mut lines: Lines<OwnedReadHalf>,
    mut writer: OwnedWriteHalf,
    claim: Claim,
) -> Result<(), McpError> {
    let auth_token = uuid::Uuid::new_v4().simple().to_string();
    let config = TransportConfig {
        bind_addr: (Ipv4Addr::LOCALHOST, 0).into(),
        auth_token: Some(auth_token.clone()),
    };
    let transport = match serve(runtime, config).await {
        Ok(transport) => transport,
        Err(error) => {
            let error = Some(error.to_string());
            return welcome(
                &mut writer,
                Welcome {
                    error,
                    server: None,
                },
            )
            .await;
        }
    };
    let server = Some(Server {
        url: format!("http://{}", transport.local_addr()),
        auth_token,
    });
    let welcomed = welcome(
        &mut writer,
        Welcome {
            error: None,
            server,
        },
    )
    .await;
    if welcomed.is_ok() {
        let _ = lines.next().await;
    }
    drop(claim);
    if timeout(DISCONNECT, transport.shutdown()).await.is_err() {
        tracing::warn!("the desktop's connection did not close in time");
    }
    welcomed
}

pub fn can_share(data_dir: &Path) -> bool {
    std::os::unix::net::SocketAddr::from_pathname(data_dir.join(SOCKET)).is_ok()
}

pub struct Link {
    lines: Lines<OwnedReadHalf>,
    writer: OwnedWriteHalf,
    server: Option<Server>,
}

async fn greet(data_dir: &Path, hello: &Hello) -> Result<Option<Result<Link, String>>, McpError> {
    if !can_share(data_dir) {
        return Ok(None);
    }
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
        lines: Lines::from_host(reader),
        writer,
        server: None,
    };
    let reply = timeout(GREETING, async {
        write_line(&mut link.writer, &serde_json::to_value(hello)?).await?;
        Ok::<_, McpError>(link.lines.next().await?)
    })
    .await;
    let reply = match reply {
        Ok(Ok(reply)) => reply,
        Ok(Err(McpError::Io(_))) => None,
        Ok(Err(error)) => return Err(error),
        Err(_) => return Err(io::Error::from(io::ErrorKind::TimedOut).into()),
    };
    let Some(reply) = reply else {
        return Ok(None);
    };
    let welcome = serde_json::from_slice::<Welcome>(&reply)?;
    link.server = welcome.server;
    Ok(Some(match welcome.error {
        Some(refusal) => Err(refusal),
        None => Ok(link),
    }))
}

pub async fn connect(
    data_dir: &Path,
    max_access: RuntimeMode,
) -> Result<Option<Link>, SharingError> {
    let link = greet(data_dir, &Hello::Tools { max_access }).await?;
    link.transpose().map_err(SharingError::Refused)
}

pub async fn take_over(data_dir: &Path) -> Result<(), SharingError> {
    claim(data_dir, false).await.map(|_| ())
}

pub async fn take_over_or_attach(data_dir: &Path) -> Result<Option<Attachment>, SharingError> {
    claim(data_dir, true).await
}

async fn claim(data_dir: &Path, attach: bool) -> Result<Option<Attachment>, SharingError> {
    let link = greet(data_dir, &Hello::Database { attach }).await?;
    let Some(mut link) = link.transpose().map_err(SharingError::Refused)? else {
        return Ok(None);
    };
    if let Some(server) = link.server.take() {
        return Ok(Some(Attachment {
            server,
            _link: link,
        }));
    }
    let _ = timeout(GREETING, link.lines.next()).await;
    Ok(None)
}

pub struct Attachment {
    pub server: Server,
    _link: Link,
}

#[derive(Debug, thiserror::Error)]
pub enum SharingError {
    #[error("{0}")]
    Refused(String),
    #[error("could not reach the Meridian that owns this data directory: {0}")]
    Unreachable(#[from] McpError),
}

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
    if let Some(open) = link
        && write_line(&mut open.writer, message).await.is_ok()
    {
        return answer(open).await;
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
