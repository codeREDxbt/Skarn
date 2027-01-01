use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::ChildStderr;

use super::sanitize::sanitize_diagnostic_text;
use super::{MAX_STDERR_BYTES, STDERR_DRAIN_GRACE};

/// Rolling tail ring buffer capturing at most [`MAX_STDERR_BYTES`] from child stderr.
#[derive(Clone)]
pub struct StderrRing {
    inner: Arc<Mutex<VecDeque<u8>>>,
}

impl Default for StderrRing {
    fn default() -> Self {
        Self::new()
    }
}

impl StderrRing {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    pub fn push(&self, bytes: &[u8]) {
        let mut guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if bytes.len() >= MAX_STDERR_BYTES {
            guard.clear();
            let tail = &bytes[bytes.len() - MAX_STDERR_BYTES..];
            guard.extend(tail);
            return;
        }
        let overflow = (guard.len() + bytes.len()).saturating_sub(MAX_STDERR_BYTES);
        if overflow > 0 {
            guard.drain(..overflow);
        }
        guard.extend(bytes);
    }

    pub fn snapshot_raw(&self) -> String {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let bytes: Vec<u8> = guard.iter().copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    pub fn snapshot_sanitized(&self) -> String {
        sanitize_diagnostic_text(&self.snapshot_raw())
    }
}

/// Continuously drain child stderr into a bounded [`StderrRing`] so the child
/// never deadlocks on a full OS pipe.
pub fn spawn_stderr_drain(mut stderr: ChildStderr) -> (StderrRing, tokio::task::JoinHandle<()>) {
    let ring = StderrRing::new();
    let ring_clone = ring.clone();
    let handle = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        loop {
            match stderr.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => ring_clone.push(&buf[..n]),
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    });
    (ring, handle)
}

/// Await the stderr drain task briefly after child exit without hanging forever
/// if a stray descendant kept the stderr write handle open.
pub async fn finish_stderr_drain(handle: tokio::task::JoinHandle<()>, ring: &StderrRing) -> String {
    finish_pipe_task(handle, STDERR_DRAIN_GRACE).await;
    ring.snapshot_sanitized()
}

/// A timed-out JoinHandle detaches on drop. Cancel and reap the pipe task instead.
pub(crate) async fn finish_pipe_task<T>(
    mut handle: tokio::task::JoinHandle<T>,
    grace: std::time::Duration,
) -> Option<T> {
    match tokio::time::timeout(grace, &mut handle).await {
        Ok(result) => result.ok(),
        Err(_) => {
            handle.abort();
            let _ = handle.await;
            None
        }
    }
}

/// Outcome of reading one newline-delimited frame with a strict byte bound.
#[derive(Debug, Eq, PartialEq)]
pub enum BoundedLine {
    Line(String),
    TooLong(usize),
    Eof,
}

/// Read one line terminated by `\n` (stripping trailing `\r`), never allocating
/// more than `max_bytes`. Oversized lines are drained to the next `\n` and
/// reported as [`BoundedLine::TooLong`] so framing stays synchronized.
pub async fn read_bounded_line<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    read_frame(reader, buf, &mut 0, max_bytes).await
}

/// Keep progress outside the future: an approval or cancellation branch can
/// win select after a partial read, including while draining an oversized line.
pub(crate) async fn read_frame<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    buf: &mut Vec<u8>,
    consumed: &mut usize,
    max_bytes: usize,
) -> io::Result<BoundedLine> {
    if *consumed == 0 {
        buf.clear();
    }
    loop {
        let chunk = reader.fill_buf().await?;
        if chunk.is_empty() {
            if *consumed == 0 {
                return Ok(BoundedLine::Eof);
            }
            break;
        }
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let len = newline.unwrap_or(chunk.len());
        *consumed = consumed.saturating_add(len);
        if *consumed <= max_bytes {
            buf.extend_from_slice(&chunk[..len]);
        }
        reader.consume(len + usize::from(newline.is_some()));
        if newline.is_some() {
            break;
        }
    }
    let total = std::mem::take(consumed);
    if total > max_bytes {
        return Ok(BoundedLine::TooLong(total));
    }
    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    Ok(BoundedLine::Line(String::from_utf8_lossy(buf).into_owned()))
}

/// Parsed incoming newline-delimited JSON-RPC 2.0 frame.
///
/// Accepts both strict `"jsonrpc": "2.0"` envelopes (ACP v1) and envelopes
/// where `"jsonrpc"` is omitted (OpenAI `codex app-server`).
#[derive(Debug, Clone, PartialEq)]
pub enum JsonRpcFrame {
    Response {
        id: Value,
        result: Option<Value>,
        error: Option<JsonRpcError>,
    },
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    Notification {
        method: String,
        params: Value,
    },
    Unknown,
}

#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    pub data: Option<Value>,
}

/// Parse one JSON-RPC line into a typed frame.
pub fn parse_jsonrpc_frame(line: &str) -> Result<JsonRpcFrame, serde_json::Error> {
    let val: Value = serde_json::from_str(line)?;
    let Some(obj) = val.as_object() else {
        return Ok(JsonRpcFrame::Unknown);
    };
    let method = obj.get("method").and_then(Value::as_str);
    let id = obj.get("id").filter(|v| !v.is_null());

    match (method, id) {
        (Some(method), Some(id)) => Ok(JsonRpcFrame::Request {
            id: id.clone(),
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (Some(method), None) => Ok(JsonRpcFrame::Notification {
            method: method.to_owned(),
            params: obj.get("params").cloned().unwrap_or(Value::Null),
        }),
        (None, Some(id)) => {
            let error = obj.get("error").map(|err| JsonRpcError {
                code: err.get("code").and_then(Value::as_i64).unwrap_or(-32000),
                message: err
                    .get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("Unknown JSON-RPC error")
                    .to_owned(),
                data: err.get("data").cloned(),
            });
            let result = obj.get("result").cloned();
            Ok(JsonRpcFrame::Response {
                id: id.clone(),
                result,
                error,
            })
        }
        (None, None) => Ok(JsonRpcFrame::Unknown),
    }
}

/// Serialize `value` as compact single-line JSON terminated by `\n` and flush.
pub async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
) -> io::Result<()> {
    let mut line =
        serde_json::to_vec(value).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

/// Cancellation writes share the existing turn deadline, including all parked replies.
pub(crate) async fn write_cancel_frame<W: AsyncWrite + Unpin>(
    writer: &mut W,
    value: &Value,
    deadline: tokio::time::Instant,
) -> io::Result<()> {
    tokio::time::timeout_at(deadline, write_json_line(writer, value))
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
}
