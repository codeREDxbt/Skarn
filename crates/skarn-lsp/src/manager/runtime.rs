use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use skarn_core::Position;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::{sleep_until, Instant, Sleep};

use super::convert::{
    completion_items, definition_locations, shape_hover, to_lsp_range, to_lsp_severity,
};
use super::restart::RestartState;
use super::types::PositionRequest;
use super::{LspDiagnostic, LspEffect, LspEvent, LspManagerConfig, Notify};
use crate::client::{ClientEvent, LspClient, ServerStatus};
use crate::position;
use crate::registry::LanguageId;
use crate::uri::{path_to_uri, uri_to_path};

/// How far in the future the idle debounce timer sleeps (a year — never
/// fires; re-armed whenever a change lands).
const SLEEP_NEVER: Duration = Duration::from_secs(365 * 24 * 3600);

/// One open document (for change debouncing and post-restart replay).
pub(super) struct Doc {
    pub(super) language: LanguageId,
    pub(super) version: i32,
    /// The text as of the last `didOpen`/`didChange` sent.
    pub(super) sent_text: String,
    /// The latest text (edits land here first).
    pub(super) text: String,
}

impl Doc {
    /// The fields `flush_changes` needs, cloned out of the borrow.
    fn clone_map(&self) -> Doc {
        Doc {
            language: self.language,
            version: self.version,
            sent_text: self.sent_text.clone(),
            text: self.text.clone(),
        }
    }
}

pub(super) struct Manager {
    notify: Notify,
    event_tx: UnboundedSender<LspEvent>,
    pub(super) config: LspManagerConfig,
    pub(super) docs: HashMap<PathBuf, Doc>,
    pub(super) sessions: HashMap<LanguageId, (u64, LspClient)>,
    next_session_id: u64,
    /// Languages whose "server missing" toast was already sent (one-time).
    pub(super) missing_notified: HashSet<LanguageId>,
    /// The single bus all client actors report on (tagged by language and session id).
    client_rx: UnboundedReceiver<(LanguageId, u64, ClientEvent)>,
    pub(super) client_tx: UnboundedSender<(LanguageId, u64, ClientEvent)>,
    /// Paths with a pending debounced `didChange`.
    pending_changes: HashSet<PathBuf>,
    /// The debounce timer; reset to `SLEEP_NEVER` while idle.
    debounce_sleep: Pin<Box<Sleep>>,
    /// Per-language crash streak / backoff schedule.
    pub(super) restarts: HashMap<LanguageId, RestartState>,
    /// Fires when a backoff delay elapses (token-checked by the manager).
    pub(super) restart_tx: UnboundedSender<(LanguageId, u64)>,
    restart_rx: UnboundedReceiver<(LanguageId, u64)>,
    pub(super) next_restart_token: u64,
}

impl Manager {
    pub(super) fn new(
        notify: Notify,
        event_tx: UnboundedSender<LspEvent>,
        config: LspManagerConfig,
    ) -> Self {
        let (client_tx, client_rx) = unbounded_channel();
        let (restart_tx, restart_rx) = unbounded_channel();
        Self {
            notify,
            event_tx,
            config,
            docs: HashMap::new(),
            sessions: HashMap::new(),
            next_session_id: 0,
            missing_notified: HashSet::new(),
            client_rx,
            client_tx,
            pending_changes: HashSet::new(),
            debounce_sleep: Box::pin(sleep_until(Instant::now() + SLEEP_NEVER)),
            restarts: HashMap::new(),
            restart_tx,
            restart_rx,
            next_restart_token: 0,
        }
    }

    pub(super) fn alloc_session_id(&mut self) -> u64 {
        self.next_session_id = self.next_session_id.wrapping_add(1).max(1);
        self.next_session_id
    }

    pub(super) fn session_client(&self, language: LanguageId) -> Option<&LspClient> {
        self.sessions.get(&language).map(|(_, client)| client)
    }

    pub(super) async fn run(mut self, mut effect_rx: UnboundedReceiver<LspEffect>) {
        loop {
            tokio::select! {
                effect = effect_rx.recv() => {
                    match effect {
                        None => break, // app gone: sessions end with us
                        Some(effect) => self.handle_effect(effect).await,
                    }
                }
                event = self.client_rx.recv() => {
                    if let Some((language, session_id, event)) = event {
                        self.handle_client_event(language, session_id, event);
                    }
                }
                _ = &mut self.debounce_sleep => {
                    self.flush_changes().await;
                }
                due = self.restart_rx.recv() => {
                    if let Some((language, token)) = due {
                        self.retry_if_due(language, token).await;
                    }
                }
            }
        }
        // Graceful exit: every server gets shutdown + exit (best effort).
        for (_, client) in self.sessions.values() {
            client.shutdown();
        }
    }

    async fn handle_effect(&mut self, effect: LspEffect) {
        match effect {
            LspEffect::Open { path, text } => self.open_doc(path, text).await,
            LspEffect::Change { path, text } => self.change_doc(path, text),
            LspEffect::Save { path } => self.save_doc(&path).await,
            LspEffect::Close { path } => self.close_doc(&path).await,
            LspEffect::Hover { path, position } => self.hover(path, position).await,
            LspEffect::Definition { path, position } => self.definition(path, position).await,
            LspEffect::Completion { path, position } => self.completion(path, position).await,
            LspEffect::Restart(language) => self.restart(language).await,
        }
    }

    async fn open_doc(&mut self, path: PathBuf, text: String) {
        let Some(language) = LanguageId::from_path(&path) else {
            return; // no server for this language in Lite: nothing to track
        };
        self.ensure_session(language).await;
        let version = 0;
        if let Some(client) = self.session_client(language) {
            let _ = client
                .did_open(&path_to_uri(&path), language.as_str(), &text, version)
                .await;
        }
        self.docs.insert(
            path,
            Doc {
                language,
                version,
                sent_text: text.clone(),
                text,
            },
        );
    }

    fn change_doc(&mut self, path: PathBuf, text: String) {
        let Some(doc) = self.docs.get_mut(&path) else {
            return; // never opened (or no language): nothing to sync
        };
        if doc.text != text {
            doc.text = text;
            self.pending_changes.insert(path);
            // Sliding window: every keystroke re-arms, so only the last
            // revision inside the debounce window is sent.
            self.debounce_sleep
                .as_mut()
                .reset(Instant::now() + self.config.debounce);
        }
    }

    async fn flush_changes(&mut self) {
        self.debounce_sleep
            .as_mut()
            .reset(Instant::now() + SLEEP_NEVER);
        for path in std::mem::take(&mut self.pending_changes) {
            let Some(doc) = self.docs.get_mut(&path) else {
                continue;
            };
            if doc.text == doc.sent_text {
                continue; // a save already flushed this revision
            }
            doc.version += 1;
            doc.sent_text = doc.text.clone();
            let Doc {
                language,
                version,
                sent_text,
                ..
            } = doc.clone_map();
            if let Some(client) = self.session_client(language) {
                let _ = client
                    .did_change(&path_to_uri(&path), &sent_text, version)
                    .await;
            }
        }
    }

    async fn save_doc(&mut self, path: &Path) {
        // A save flushes any pending change first: the server's post-save
        // analysis must see the revision that hit the disk.
        if self.pending_changes.contains(path) {
            self.flush_changes().await;
        }
        let (language, text) = match self.docs.get(path) {
            Some(doc) => (doc.language, doc.sent_text.clone()),
            None => return,
        };
        if let Some(client) = self.session_client(language) {
            let _ = client.did_save(&path_to_uri(path), &text).await;
        }
    }

    async fn close_doc(&mut self, path: &Path) {
        self.pending_changes.remove(path);
        let language = self.docs.remove(path).map(|doc| doc.language);
        if let Some(language) = language {
            if let Some(client) = self.session_client(language) {
                let _ = client.did_close(&path_to_uri(path)).await;
            }
        }
    }

    async fn hover(&mut self, path: PathBuf, position: Position) {
        self.spawn_position_request(path, position, PositionRequest::Hover)
            .await;
    }

    async fn definition(&mut self, path: PathBuf, position: Position) {
        self.spawn_position_request(path, position, PositionRequest::Definition)
            .await;
    }

    async fn completion(&mut self, path: PathBuf, position: Position) {
        self.spawn_position_request(path, position, PositionRequest::Completion)
            .await;
    }

    /// The shared body of hover/definition/completion: find the session and
    /// document, convert the position, then run the request **off** the
    /// manager loop.
    ///
    /// A request runs in its own task with [`LspManagerConfig::request_timeout`],
    /// so a server that never answers cannot hold up later `didChange`/
    /// `didSave` effects. A failed, timed-out or dead-server request emits
    /// nothing here: the lifecycle events carry the real error (§5.5).
    async fn spawn_position_request(
        &mut self,
        path: PathBuf,
        position: Position,
        kind: PositionRequest,
    ) {
        // The debounced didChange may not have reached the server yet, while
        // the position below is converted against the newest text. Flush
        // first so the request is computed on a revision the server has
        // actually seen (otherwise hover/definition/completion can land on a
        // stale document).
        if self.pending_changes.contains(&path) {
            self.flush_changes().await;
        }
        let Some(language) = self.docs.get(&path).map(|doc| doc.language) else {
            return;
        };
        let Some(client) = self.session_client(language).cloned() else {
            return;
        };
        let Some(text) = self.docs.get(&path).map(|doc| doc.text.clone()) else {
            return;
        };
        let lsp_position = position::to_lsp(&text, position);
        let params = serde_json::json!({
            "textDocument": { "uri": path_to_uri(&path) },
            "position": { "line": lsp_position.line, "character": lsp_position.character },
        });
        let timeout = self.config.request_timeout;
        let event_tx = self.event_tx.clone();
        let notify = Arc::clone(&self.notify);
        tokio::spawn(async move {
            let Ok(value) = client
                .request_with_timeout(kind.method(), params, timeout)
                .await
            else {
                return;
            };
            let event = match kind {
                PositionRequest::Hover => LspEvent::Hover {
                    path,
                    position,
                    content: serde_json::from_value::<lsp_types::Hover>(value)
                        .ok()
                        .and_then(shape_hover),
                },
                PositionRequest::Definition => LspEvent::Definition {
                    path,
                    position,
                    locations: serde_json::from_value::<lsp_types::GotoDefinitionResponse>(value)
                        .ok()
                        .map(definition_locations)
                        .unwrap_or_default(),
                },
                PositionRequest::Completion => LspEvent::Completions {
                    path,
                    position,
                    items: serde_json::from_value::<lsp_types::CompletionResponse>(value)
                        .ok()
                        .map(completion_items)
                        .unwrap_or_default(),
                },
            };
            if event_tx.send(event).is_ok() {
                notify();
            }
        });
    }

    fn handle_client_event(&mut self, language: LanguageId, session_id: u64, event: ClientEvent) {
        // Ignore stale events from a superseded session after manual/auto restart.
        if self.sessions.get(&language).map(|(id, _)| *id) != Some(session_id) {
            return;
        }
        match event {
            ClientEvent::Status(status) => {
                let dead_reason = match &status {
                    ServerStatus::Dead(reason) => Some(reason.clone()),
                    _ => None,
                };
                if dead_reason.is_some() {
                    // §5.6: the session is gone; fail fast until a restart.
                    self.sessions.remove(&language);
                } else if matches!(status, ServerStatus::Ready) {
                    // Track uptime; the budget resets only after a stable run.
                    if let Some(state) = self.restarts.get_mut(&language) {
                        state.healthy_since = Some(Instant::now());
                        state.pending = None;
                    }
                }
                self.send(LspEvent::ServerStatus {
                    server: language,
                    status,
                });
                if let Some(reason) = dead_reason {
                    self.schedule_restart(language, &reason);
                }
            }
            ClientEvent::Diagnostics { uri, diagnostics } => {
                let Some(path) = uri_to_path(&uri) else {
                    return;
                };
                self.send(LspEvent::Diagnostics {
                    path,
                    diagnostics: diagnostics
                        .into_iter()
                        .map(|diagnostic| LspDiagnostic {
                            range: to_lsp_range(diagnostic.range),
                            severity: to_lsp_severity(diagnostic.severity),
                            source: diagnostic.source,
                            message: diagnostic.message,
                        })
                        .collect(),
                });
            }
            ClientEvent::Progress { message } => {
                self.send(LspEvent::Progress {
                    server: language,
                    message,
                });
            }
        }
    }

    pub(super) fn send(&self, event: LspEvent) {
        if self.event_tx.send(event).is_ok() {
            (self.notify)();
        }
    }
}
