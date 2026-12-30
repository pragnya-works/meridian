use crate::McpError;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};

const MAX_MESSAGE_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(unix)]
const MAX_HOST_REPLY_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) struct Lines<R> {
    reader: BufReader<R>,
    limit: u64,
}

impl<R: AsyncRead + Unpin> Lines<R> {
    pub(crate) fn new(reader: R) -> Self {
        Self {
            reader: BufReader::new(reader),
            limit: MAX_MESSAGE_BYTES,
        }
    }

    #[cfg(unix)]
    pub(crate) fn from_host(reader: R) -> Self {
        Self {
            limit: MAX_HOST_REPLY_BYTES,
            ..Self::new(reader)
        }
    }

    #[cfg(unix)]
    pub(crate) fn into_inner(self) -> BufReader<R> {
        self.reader
    }

    pub(crate) async fn next(&mut self) -> std::io::Result<Option<Vec<u8>>> {
        loop {
            let mut line = Vec::new();
            let read = (&mut self.reader)
                .take(self.limit.saturating_add(1))
                .read_until(b'\n', &mut line)
                .await?;
            if read == 0 || read as u64 > self.limit {
                return Ok(None);
            }
            if !line.trim_ascii().is_empty() {
                return Ok(Some(line));
            }
        }
    }
}

pub(crate) async fn write_line<W>(writer: &mut W, message: &Value) -> Result<(), McpError>
where
    W: AsyncWrite + Unpin,
{
    let mut line = serde_json::to_vec(message)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await?;
    Ok(())
}

pub(crate) fn request_id(message: &Value) -> Option<Value> {
    message.get("method")?;
    message.get("id").cloned()
}

pub(crate) fn failure(id: Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

pub(crate) fn not_json() -> Value {
    failure(Value::Null, -32700, "parse error")
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    async fn read(mut lines: Lines<&[u8]>) -> Option<usize> {
        lines.next().await.unwrap().map(|line| line.len())
    }

    #[tokio::test]
    async fn host_replies_have_a_larger_finite_limit_than_requests() {
        let limit = usize::try_from(MAX_MESSAGE_BYTES).unwrap();
        let mut line = vec![b'x'; limit];
        line[limit - 1] = b'\n';
        assert_eq!(read(Lines::new(line.as_slice())).await, Some(limit));
        line.insert(0, b'x');
        assert_eq!(read(Lines::new(line.as_slice())).await, None);
        assert_eq!(
            read(Lines::from_host(line.as_slice())).await,
            Some(limit + 1)
        );
        let mut host = Lines::from_host(line.as_slice());
        assert_eq!(host.limit, 256 * 1024 * 1024);
        host.limit = MAX_MESSAGE_BYTES;
        assert_eq!(read(host).await, None);
    }
}
