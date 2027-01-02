use std::path::PathBuf;
use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;
use tokio::time::{sleep_until, Instant};

use super::runtime::Manager;
use super::{LspEvent, MAX_RESTART_DELAY};
use crate::client::{ClientEvent, LspClient, ServerStatus};
use crate::registry::LanguageId;
use crate::uri::path_to_uri;

/// The bounded retry state of one language's automatic restarts.
#[derive(Default)]
pub(super) struct RestartState {
    /// Retries already scheduled for the current crash streak.
    attempts: u32,
    /// The cap was reached; only a manual restart may spawn again.
    exhausted: bool,
    /// When the last successful handshake completed; the budget resets once
    /// this is older than `stable_after` at the next death.
    pub(super) healthy_since: Option<Instant>,
    /// The scheduled retry: `(token, due)`. A stale timer's token no longer
    /// matches and is ignored (manual restart supersedes it).
    pub(super) pending: Option<(u64, Instant)>,
}

impl Manager {
    pub(super) async fn restart(&mut self, language: LanguageId) {
        // A manual restart is an explicit user action: clear the crash streak,
        // retry the missing-server lookup, and supersede any pending backoff timer.
        self.restarts.remove(&language);
        self.missing_notified.remove(&language);
        if let Some((_, client)) = self.sessions.remove(&language) {
            client.shutdown();
        }
        self.ensure_session(language).await;
        if self.sessions.contains_key(&language) {
            self.replay_open_docs(language).await;
        }
    }

    /// Schedule the next automatic restart for a dead server. Exponential
    /// backoff (base doubling, capped) and a hard retry cap; a run that
    /// stayed healthy for `stable_after` resets the budget first.
    pub(super) fn schedule_restart(&mut self, language: LanguageId, reason: &str) {
        let now = Instant::now();
        let stable_after = self.config.stable_after;
        let max_restarts = self.config.max_restarts;
        let base = self.config.restart_base;
        let schedule = {
            let state = self.restarts.entry(language).or_default();
            if state
                .healthy_since
                .take()
                .is_some_and(|since| now.duration_since(since) >= stable_after)
            {
                state.attempts = 0;
                state.exhausted = false;
            }
            // Any manual or earlier schedule is superseded by this death.
            state.pending = None;
            if state.attempts >= max_restarts {
                state.exhausted = true;
                None
            } else {
                state.exhausted = false;
                let delay = backoff_delay(base, state.attempts);
                state.attempts += 1;
                self.next_restart_token += 1;
                Some((delay, self.next_restart_token))
            }
        };

        let Some((delay, token)) = schedule else {
            self.send(LspEvent::ServerStatus {
                server: language,
                status: ServerStatus::Dead(format!(
                    "{reason}; automatic restart stopped after {max_restarts} attempts \
                     (restart manually to retry)"
                )),
            });
            return;
        };
        let note = if let Some(state) = self.restarts.get_mut(&language) {
            state.pending = Some((token, now + delay));
            // Surface the scheduled retry: the status model has no separate
            // "restarting" state, so the failed reason says what happens next
            // instead of leaving the shell on a bare crash.
            Some(format!(
                "{reason}; restarting in {} ms (attempt {}/{max_restarts})",
                delay.as_millis(),
                state.attempts
            ))
        } else {
            None
        };
        if let Some(reason) = note {
            self.send(LspEvent::ServerStatus {
                server: language,
                status: ServerStatus::Dead(reason),
            });
        }
        let tx = self.restart_tx.clone();
        tokio::spawn(async move {
            sleep_until(Instant::now() + delay).await;
            let _ = tx.send((language, token));
        });
    }

    /// A backoff timer fired: restart only if this is still the live
    /// schedule (a manual restart clears `pending`, so its stale token loses).
    pub(super) async fn retry_if_due(&mut self, language: LanguageId, token: u64) {
        let live = self
            .restarts
            .get(&language)
            .and_then(|state| state.pending)
            .is_some_and(|(scheduled, _)| scheduled == token);
        if !live {
            return;
        }
        if let Some(state) = self.restarts.get_mut(&language) {
            state.pending = None;
        }
        self.ensure_session(language).await;
        if self.sessions.contains_key(&language) {
            self.replay_open_docs(language).await;
        }
    }

    /// Re-`didOpen` every document of a language into a fresh server
    /// (post-restart, §5.6). Versions restart at 0 like a first open.
    async fn replay_open_docs(&mut self, language: LanguageId) {
        let docs: Vec<(PathBuf, String)> = self
            .docs
            .iter()
            .filter(|(_, doc)| doc.language == language)
            .map(|(path, doc)| (path.clone(), doc.text.clone()))
            .collect();
        for (path, text) in docs {
            if let Some(doc) = self.docs.get_mut(&path) {
                doc.version = 0;
                doc.sent_text = text.clone();
            }
            if let Some(client) = self.session_client(language) {
                let _ = client
                    .did_open(&path_to_uri(&path), language.as_str(), &text, 0)
                    .await;
            }
        }
    }

    /// Make sure a session exists for `language` (spawn on first need).
    /// Absent command → one-time [`LspEvent::ServerMissing`]; failed spawn
    /// → [`LspEvent::ServerStatus`] with the error.
    pub(super) async fn ensure_session(&mut self, language: LanguageId) {
        if self.sessions.contains_key(&language) {
            return;
        }
        // A crash streak owns spawning: while a retry is pending (or the cap
        // is reached) an `Open`/`Change` must not bypass the backoff. Typing
        // stays local; document sync resumes with the retry.
        if self
            .restarts
            .get(&language)
            .is_some_and(|state| state.pending.is_some() || state.exhausted)
        {
            return;
        }
        if !self.config.registry.enabled() {
            // The settings master switch is off: stay silent rather than
            // claiming the server is missing.
            return;
        }
        let Some(spec) = self.config.registry.resolve(language) else {
            if self.missing_notified.insert(language) {
                self.send(LspEvent::ServerMissing { server: language });
            }
            return;
        };
        let launched = match (self.config.launcher)(&spec) {
            Ok(launched) => launched,
            Err(error) => {
                let reason = format!("spawn failed: {error}");
                self.send(LspEvent::ServerStatus {
                    server: language,
                    status: ServerStatus::Dead(reason.clone()),
                });
                self.schedule_restart(language, &reason);
                return;
            }
        };
        // The actor reports on the shared bus, tagged with its language and session id.
        let session_id = self.alloc_session_id();
        let (relay_tx, mut relay_rx) = unbounded_channel::<ClientEvent>();
        let bus_tx = self.client_tx.clone();
        tokio::spawn(async move {
            while let Some(event) = relay_rx.recv().await {
                if bus_tx.send((language, session_id, event)).is_err() {
                    break;
                }
            }
        });
        let root = self.config.root.as_deref();
        let client = LspClient::spawn_io(spec.name, launched, root, relay_tx);
        self.sessions.insert(language, (session_id, client));
    }
}

/// Exponential backoff for retry number `attempt` (0-based): base, 2×base,
/// 4×base, … capped at [`MAX_RESTART_DELAY`].
pub(super) fn backoff_delay(base: Duration, attempt: u32) -> Duration {
    base.saturating_mul(1u32 << attempt.min(16))
        .min(MAX_RESTART_DELAY)
}
