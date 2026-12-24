use tokio::io::{self, AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

pub const ADDRESS_VAR: &str = "MERIDIAN_DELEGATE_ADDRESS";
pub const TOKEN_VAR: &str = "MERIDIAN_DELEGATE_TOKEN";

pub async fn relay(
    mut input: impl AsyncRead + Unpin,
    mut output: impl AsyncWrite + Unpin,
) -> io::Result<()> {
    let var = |name: &str| {
        std::env::var(name)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, format!("{name} is not set")))
    };
    let stream = TcpStream::connect(var(ADDRESS_VAR)?).await?;
    let (mut from_host, mut to_host) = stream.into_split();
    let hello = format!("{}\n", var(TOKEN_VAR)?);
    to_host.write_all(hello.as_bytes()).await?;
    tokio::select! {
        sent = io::copy(&mut input, &mut to_host) => sent.map(drop),
        received = io::copy(&mut from_host, &mut output) => received.map(drop),
    }
}
