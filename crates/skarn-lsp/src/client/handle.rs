use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use lsp_types::request::{Completion, GotoDefinition, HoverRequest, Request as _};
use lsp_types::{
    CompletionItem, CompletionParams, CompletionResponse, DidChangeTextDocumentParams,
    DidCloseTextDocumentParams, DidOpenTextDocumentParams, DidSaveTextDocumentParams,
    GotoDefinitionResponse, Hover, HoverParams, TextDocumentContentChangeEvent,
    TextDocumentIdentifier, TextDocumentItem, TextDocumentPositionParams,
    VersionedTextDocumentIdentifier, WorkDoneProgressParams,
};
use serde_json::Value;
use skarn_core::SkarnError;
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::sync::oneshot;

use super::actor::Actor;
use super::{
    dead, spawn_process, ClientEvent, Command, LaunchedServer, INITIALIZE_ID, REQUEST_TIMEOUT,
};
use crate::registry::ServerSpec;

/// A clonable handle to one server's actor (ARCHITECTURE.md §10.4: typed
/// methods, fire-and-forget notifications, requests that resolve later).
///
/// Every method fails with [`SkarnError::Lsp`] once the actor is gone — a
/// dead server is never a silent no-op (PLAN.md §8).
#[derive(Clone)]
pub struct LspClient {
    name: String,
    tx: mpsc::UnboundedSender<Command>,
}

impl LspClient {
    /// Spawn a real server process (the PLAN.md §5.3 table) and run its
    /// actor.
    ///
    /// The server's stderr is routed to `Stdio::null()`: piping it without a
    /// reader would let a chatty server block on a full pipe (the app-level
    /// log-file tap is the orchestrator's wiring, §7 of the persistence
    /// model).
    pub fn spawn(
        spec: &ServerSpec,
        root: Option<&Path>,
        events: UnboundedSender<ClientEvent>,
    ) -> Result<Self, SkarnError> {
        let launched = spawn_process(spec)?;
        Ok(Self::spawn_io(spec.name.clone(), launched, root, events))
    }

    /// Run the actor over already-connected streams (tests and in-memory
    /// servers). Same protocol, no process to kill.
    pub fn spawn_io(
        name: String,
        launched: LaunchedServer,
        root: Option<&Path>,
        events: UnboundedSender<ClientEvent>,
    ) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let root_uri = root.map(crate::uri::path_to_uri);
        let actor = Actor {
            name: name.clone(),
            launched,
            events,
            pending: HashMap::new(),
            next_id: INITIALIZE_ID + 1,
            rx,
            root_uri,
        };
        tokio::spawn(actor.run());
        Self { name, tx }
    }

    /// The server's display name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Fire-and-forget notification (no response will arrive).
    pub async fn notify(&self, method: &str, params: Value) -> Result<(), SkarnError> {
        self.tx
            .send(Command::Notify {
                method: method.to_owned(),
                params,
            })
            .map_err(|_| dead(&self.name))
    }

    /// A request: returns when the server answers, or with an error when the
    /// server dies (or answered with a JSON-RPC error). Bounded by
    /// [`REQUEST_TIMEOUT`].
    pub async fn request(&self, method: &str, params: Value) -> Result<Value, SkarnError> {
        self.request_with_timeout(method, params, REQUEST_TIMEOUT)
            .await
    }

    /// [`Self::request`] with an explicit deadline. A timeout is a typed
    /// error, not a silent hang; the server stays alive and later responses
    /// for the abandoned id are dropped as stale.
    pub async fn request_with_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, SkarnError> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.tx
            .send(Command::Request {
                method: method.to_owned(),
                params,
                reply: reply_tx,
            })
            .map_err(|_| dead(&self.name))?;
        match tokio::time::timeout(timeout, reply_rx).await {
            Ok(reply) => reply.map_err(|_| dead(&self.name))?,
            Err(_) => Err(SkarnError::Lsp(format!(
                "{} request `{method}` timed out after {timeout:?}",
                self.name
            ))),
        }
    }

    /// Graceful shutdown (`shutdown` request, `exit` notification, kill).
    /// Fire-and-forget: the actor exits on its own.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Shutdown);
    }

    // ------------------------------------------------------------------
    // Typed surface (ARCHITECTURE.md §5.4, §10.4)
    // ------------------------------------------------------------------

    /// `textDocument/didOpen`.
    pub async fn did_open(
        &self,
        uri: &str,
        language_id: &str,
        text: &str,
        version: i32,
    ) -> Result<(), SkarnError> {
        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri: parse_uri(uri)?,
                language_id: language_id.to_owned(),
                version,
                text: text.to_owned(),
            },
        };
        self.notify("textDocument/didOpen", to_params(params)?)
            .await
    }

    /// `textDocument/didChange` — full-document sync (Lite sends the whole
    /// text; the server applies it as one range-less change).
    pub async fn did_change(&self, uri: &str, text: &str, version: i32) -> Result<(), SkarnError> {
        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: parse_uri(uri)?,
                version,
            },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text: text.to_owned(),
            }],
        };
        self.notify("textDocument/didChange", to_params(params)?)
            .await
    }

    /// `textDocument/didSave` (with the saved text — servers that don't ask
    /// for it ignore the field).
    pub async fn did_save(&self, uri: &str, text: &str) -> Result<(), SkarnError> {
        let params = DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier {
                uri: parse_uri(uri)?,
            },
            text: Some(text.to_owned()),
        };
        self.notify("textDocument/didSave", to_params(params)?)
            .await
    }

    /// `textDocument/didClose`.
    pub async fn did_close(&self, uri: &str) -> Result<(), SkarnError> {
        let params = DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier {
                uri: parse_uri(uri)?,
            },
        };
        self.notify("textDocument/didClose", to_params(params)?)
            .await
    }

    /// `textDocument/hover` — `None` when the server has nothing at that
    /// position (a legal null result).
    pub async fn hover(
        &self,
        uri: &str,
        position: lsp_types::Position,
    ) -> Result<Option<Hover>, SkarnError> {
        let params = HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: parse_uri(uri)?,
                },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        let value = self
            .request(HoverRequest::METHOD, to_params(params)?)
            .await?;
        if value.is_null() {
            return Ok(None);
        }
        serde_json::from_value(value)
            .map(Some)
            .map_err(|error| SkarnError::Lsp(format!("malformed hover response: {error}")))
    }

    /// `textDocument/definition`, normalized to locations (links included).
    pub async fn definition(
        &self,
        uri: &str,
        position: lsp_types::Position,
    ) -> Result<Vec<lsp_types::Location>, SkarnError> {
        let params = TextDocumentPositionParams {
            text_document: TextDocumentIdentifier {
                uri: parse_uri(uri)?,
            },
            position,
        };
        let value = self
            .request(GotoDefinition::METHOD, to_params(params)?)
            .await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let response: GotoDefinitionResponse = serde_json::from_value(value)
            .map_err(|error| SkarnError::Lsp(format!("malformed definition response: {error}")))?;
        Ok(match response {
            GotoDefinitionResponse::Scalar(location) => vec![location],
            GotoDefinitionResponse::Array(locations) => locations,
            GotoDefinitionResponse::Link(links) => links
                .into_iter()
                .map(|link| lsp_types::Location::new(link.target_uri, link.target_range))
                .collect(),
        })
    }

    /// `textDocument/completion` — both response shapes (bare array and
    /// `CompletionList`) normalized to items.
    pub async fn completion(
        &self,
        uri: &str,
        position: lsp_types::Position,
    ) -> Result<Vec<CompletionItem>, SkarnError> {
        let params = CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier {
                    uri: parse_uri(uri)?,
                },
                position,
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: Default::default(),
            context: None,
        };
        let value = self.request(Completion::METHOD, to_params(params)?).await?;
        if value.is_null() {
            return Ok(Vec::new());
        }
        let response: CompletionResponse = serde_json::from_value(value)
            .map_err(|error| SkarnError::Lsp(format!("malformed completion response: {error}")))?;
        Ok(match response {
            CompletionResponse::Array(items) => items,
            CompletionResponse::List(list) => list.items,
        })
    }
}

fn parse_uri(uri: &str) -> Result<lsp_types::Uri, SkarnError> {
    uri.parse()
        .map_err(|error| SkarnError::Lsp(format!("invalid document uri {uri:?}: {error}")))
}

fn to_params<T: serde::Serialize>(params: T) -> Result<Value, SkarnError> {
    serde_json::to_value(params).map_err(|error| SkarnError::Lsp(format!("params: {error}")))
}
