use std::collections::HashMap;
use std::time::Duration;

use lsp_types::notification::Notification as _;
use serde_json::{json, Value};
use skarn_core::SkarnError;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::oneshot;

use super::{
    dead, ClientEvent, Command, LaunchedServer, ServerStatus, INITIALIZE_ID, INITIALIZE_TIMEOUT,
};
use crate::framing::{write_message, MessageReader};
use crate::jsonrpc::{self, Incoming, RpcId};

/// The actor task. One per server.
pub(super) struct Actor {
    pub(super) name: String,
    pub(super) launched: LaunchedServer,
    pub(super) events: UnboundedSender<ClientEvent>,
    /// Request id → the caller waiting for its response.
    pub(super) pending: HashMap<u64, oneshot::Sender<Result<Value, SkarnError>>>,
    pub(super) next_id: u64,
    pub(super) rx: mpsc::UnboundedReceiver<Command>,
    pub(super) root_uri: Option<String>,
}

impl Actor {
    pub(super) async fn run(mut self) {
        // Take the streams out of `self` so the borrows in the loop below
        // don't fight with `&mut self` in the message handlers.
        let reader = std::mem::replace(&mut self.launched.reader, Box::new(NoopReader));
        let mut writer = std::mem::replace(&mut self.launched.writer, Box::new(NoopWriter));
        let mut reader = MessageReader::new(reader);
        let mut initialized = false;

        // Handshake first: commands wait in the inbox until Ready.
        let _ = self
            .events
            .send(ClientEvent::Status(ServerStatus::Starting));
        if let Err(error) = self.send_initialize(&mut writer).await {
            self.die(format!("{}: initialize write failed: {error}", self.name))
                .await;
            return;
        }
        let mut handshake_deadline = Box::pin(tokio::time::sleep_until(
            tokio::time::Instant::now() + INITIALIZE_TIMEOUT,
        ));
        // Commands that arrived before the handshake completed. LSP requires
        // client→server traffic to start after `initialized`; the unbounded
        // inbox would otherwise let a `didOpen` race the handshake
        // (`select!` polls whichever branch is ready first).
        let mut deferred: Vec<Command> = Vec::new();

        'run: loop {
            tokio::select! {
                message = reader.next() => {
                    match message {
                        Err(error) => {
                            self.die(format!("{}: read failed: {error}", self.name)).await;
                            break;
                        }
                        Ok(None) => {
                            // §5.6: stdout closed = the server process died.
                            self.die(format!("{} exited (stdout closed)", self.name)).await;
                            break;
                        }
                        Ok(Some(value)) => {
                            if !self.handle_message(&mut writer, value, &mut initialized).await {
                                break;
                            }
                            // The handshake completing releases the deferred
                            // commands, in arrival order.
                            if initialized && !deferred.is_empty() {
                                for command in deferred.drain(..) {
                                    if !self.apply_command(&mut writer, command).await {
                                        break 'run;
                                    }
                                }
                            }
                        }
                    }
                }
                command = self.rx.recv() => {
                    let command = match command {
                        None | Some(Command::Shutdown) => {
                            // The app dropped the client (window closed) or
                            // asked for shutdown: exit the server politely.
                            self.graceful_exit(&mut writer).await;
                            break;
                        }
                        Some(command) => command,
                    };
                    if initialized {
                        if !self.apply_command(&mut writer, command).await {
                            break;
                        }
                    } else {
                        deferred.push(command);
                    }
                }
                // A server that never answers initialize is dead, not stuck.
                _ = &mut handshake_deadline, if !initialized => {
                    self.die(format!("{}: initialize timed out", self.name)).await;
                    break;
                }
            }
        }
        // Nobody is left to answer these: fail loudly rather than hang.
        for (_, reply) in self.pending.drain() {
            let _ = reply.send(Err(dead(&self.name)));
        }
        for command in deferred {
            // A deferred request would otherwise hang on a dropped reply
            // channel; notifications need no reply.
            if let Command::Request { reply, .. } = command {
                let _ = reply.send(Err(dead(&self.name)));
            }
        }
    }

    /// Execute one inbox command. Returns `false` when the actor should stop
    /// (a fatal write).
    async fn apply_command(
        &mut self,
        writer: &mut Box<dyn AsyncWrite + Unpin + Send>,
        command: Command,
    ) -> bool {
        match command {
            Command::Notify { method, params } => {
                if let Err(error) =
                    write_message(writer, &jsonrpc::client_notification(&method, &params)).await
                {
                    self.die(format!("{}: write failed: {error}", self.name))
                        .await;
                    return false;
                }
            }
            Command::Request {
                method,
                params,
                reply,
            } => {
                let id = self.next_id;
                self.next_id = self.next_id.wrapping_add(1).max(1);
                // A timed-out caller drops its reply receiver; prune those
                // slots so a server that never answers cannot grow the table
                // without bound.
                self.pending.retain(|_, reply| !reply.is_closed());
                self.pending.insert(id, reply);
                if let Err(error) =
                    write_message(writer, &jsonrpc::client_request(id, &method, &params)).await
                {
                    if let Some(reply) = self.pending.remove(&id) {
                        let _ = reply.send(Err(SkarnError::Lsp(format!("write failed: {error}"))));
                    }
                    self.die(format!("{}: write failed: {error}", self.name))
                        .await;
                    return false;
                }
            }
            // Handled by the caller (the loop breaks before we get here).
            Command::Shutdown => {}
        }
        true
    }

    /// Returns `false` when the actor should stop (a fatal write during
    /// message handling).
    async fn handle_message(
        &mut self,
        writer: &mut Box<dyn AsyncWrite + Unpin + Send>,
        value: Value,
        initialized: &mut bool,
    ) -> bool {
        match jsonrpc::classify(value) {
            Some(Incoming::Response { id, outcome }) => {
                if id == RpcId::Number(INITIALIZE_ID as i64) && !*initialized {
                    match outcome {
                        Ok(_) => {
                            *initialized = true;
                            let notified = write_message(
                                writer,
                                &jsonrpc::client_notification(
                                    lsp_types::notification::Initialized::METHOD,
                                    &json!({}),
                                ),
                            )
                            .await;
                            if let Err(error) = notified {
                                self.die(format!("{}: write failed: {error}", self.name))
                                    .await;
                                return false;
                            }
                            let _ = self.events.send(ClientEvent::Status(ServerStatus::Ready));
                        }
                        Err(error) => {
                            self.die(format!(
                                "{}: initialize rejected: {}",
                                self.name,
                                error.describe()
                            ))
                            .await;
                            return false;
                        }
                    }
                    return true;
                }
                // Route by request id; unknown ids are stale (§5.5), dropped
                // silently.
                let id = match id {
                    RpcId::Number(number) if number >= 0 => number as u64,
                    _ => return true, // a string id we never issued
                };
                if let Some(reply) = self.pending.remove(&id) {
                    let outcome = outcome.map_err(|error| {
                        SkarnError::Lsp(format!("server error: {}", error.describe()))
                    });
                    let _ = reply.send(outcome);
                }
                if self.pending.len() > 64 {
                    self.pending.retain(|_, reply| !reply.is_closed());
                }
            }
            Some(Incoming::ServerRequest { id, method, params }) => {
                // The Lite client answers every server request with a benign
                // result: workDoneProgress/create, registerCapability
                // (we ignore registrations), configuration (one null
                // section per requested item).
                let result = match method.as_str() {
                    "workspace/configuration" => Value::Array(
                        params
                            .get("items")
                            .and_then(Value::as_array)
                            .map(|items| vec![Value::Null; items.len()])
                            .unwrap_or_default(),
                    ),
                    _ => Value::Null,
                };
                if let Err(error) =
                    write_message(writer, &jsonrpc::client_response(&id, result)).await
                {
                    self.die(format!("{}: write failed: {error}", self.name))
                        .await;
                    return false;
                }
            }
            Some(Incoming::Notification { method, params }) => {
                self.handle_notification(method, params);
            }
            None => {} // not JSON-RPC shaped; tolerate and continue
        }
        true
    }

    fn handle_notification(&mut self, method: String, params: Value) {
        match method.as_str() {
            "textDocument/publishDiagnostics" => {
                if let Ok(params) =
                    serde_json::from_value::<lsp_types::PublishDiagnosticsParams>(params)
                {
                    let _ = self.events.send(ClientEvent::Diagnostics {
                        uri: params.uri.as_str().to_owned(),
                        diagnostics: params.diagnostics,
                    });
                }
            }
            "$/progress" => {
                if let Ok(params) = serde_json::from_value::<lsp_types::ProgressParams>(params) {
                    if let Some(message) = format_progress(&self.name, &params.value) {
                        let _ = self.events.send(ClientEvent::Progress { message });
                    }
                }
            }
            // window/logMessage, telemetry, $/cancelRequest, …: tolerated.
            _ => {}
        }
    }

    async fn send_initialize(
        &mut self,
        writer: &mut Box<dyn AsyncWrite + Unpin + Send>,
    ) -> Result<(), std::io::Error> {
        // Built as raw JSON (not `InitializeParams`) so we send exactly the
        // capability set Lite implements and nothing else.
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "skarn", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": self.root_uri,
            "capabilities": {
                "textDocument": {
                    "hover": { "contentFormat": ["markdown", "plaintext"] },
                    "completion": {
                        "completionItem": {
                            "snippetSupport": false,
                            "documentationFormat": ["markdown", "plaintext"]
                        }
                    }
                },
                "window": { "workDoneProgress": true }
            }
        });
        let message = jsonrpc::client_request(INITIALIZE_ID, "initialize", &params);
        write_message(writer, &message).await
    }

    async fn graceful_exit(&mut self, writer: &mut Box<dyn AsyncWrite + Unpin + Send>) {
        // Best-effort polite shutdown with bounded writes so a hung server
        // with a full stdin pipe cannot prevent `kill_child()` from running.
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            write_message(
                writer,
                &jsonrpc::client_request(self.next_id, "shutdown", &Value::Null),
            ),
        )
        .await;
        let _ = tokio::time::timeout(
            Duration::from_millis(500),
            write_message(
                writer,
                &jsonrpc::client_notification(lsp_types::notification::Exit::METHOD, &Value::Null),
            ),
        )
        .await;
        self.kill_child().await;
    }

    async fn die(&mut self, reason: String) {
        let _ = self
            .events
            .send(ClientEvent::Status(ServerStatus::Dead(reason)));
        self.kill_child().await;
    }

    async fn kill_child(&mut self) {
        if let Some(mut child) = self.launched.child.take() {
            // Give the server a moment to exit on its own after `exit`.
            if tokio::time::timeout(Duration::from_millis(500), child.wait())
                .await
                .is_err()
            {
                let _ = child.kill().await;
            }
        }
    }
}

/// A stand-in stream pair used only while the actor owns the real ones (the
/// actor never reads/writes these — it exits before touching them again).
struct NoopWriter;

impl AsyncWrite for NoopWriter {
    fn poll_write(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        std::task::Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

struct NoopReader;

impl AsyncRead for NoopReader {
    fn poll_read(
        self: std::pin::Pin<&mut Self>,
        _cx: &mut std::task::Context<'_>,
        _buf: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

/// Shape a `$/progress` report into status-bar text:
/// `"rust-analyzer: Indexing 42%"` (deliverable 7's exact format).
pub(super) fn format_progress(
    server: &str,
    value: &lsp_types::ProgressParamsValue,
) -> Option<String> {
    let lsp_types::ProgressParamsValue::WorkDone(progress) = value;
    let (title, message, percentage) = match progress {
        lsp_types::WorkDoneProgress::Begin(begin) => (
            Some(begin.title.clone()),
            begin.message.clone(),
            begin.percentage,
        ),
        lsp_types::WorkDoneProgress::Report(report) => {
            (None, report.message.clone(), report.percentage)
        }
        lsp_types::WorkDoneProgress::End(end) => (None, end.message.clone(), None),
    };
    let base = title.or(message)?;
    Some(match percentage {
        Some(percentage) => format!("{server}: {base} {percentage}%"),
        None => format!("{server}: {base}"),
    })
}
