//! The LSP manager (the app-facing half of the client, ARCHITECTURE.md §2
//! message flow).
//!
//! One task owns every language session. The app's runtime dispatches
//! [`LspEffect`]s into it (the same role `wiring.rs`'s dispatcher plays for
//! the file/Skarn effects — the orchestrator maps its own `Effect`
//! variants onto these; the verbatim proposal is in the crate docs); the
//! manager replies with [`LspEvent`]s on a single unbounded channel plus a
//! repaint-notify callback, exactly like the other workers.
//!
//! What the manager adds on top of raw [`LspClient`]s:
//! - **lifecycle**: spawns a server the first time a file of its language
//!   opens (resolving the command via [`LspRegistry`]), reports status for
//!   the status bar, restarts a dead server with exponential backoff and a
//!   retry cap (§5.6), resets the budget after a stable run and replays every
//!   open document into the fresh server;
//! - **isolation**: position requests run in their own tasks with a deadline,
//!   so a hung server can never stall the manager's document-sync loop;
//! - **debounce**: `didChange` is held for [`DEBOUNCE`] after the last edit
//!   (deliverable 4: full text per commit, 250 ms) so a fast typist doesn't
//!   flood the server;
//! - **translation**: LSP wire types (UTF-16 positions, `Uri`s, `Hover`
//!   contents, …) become the plain app-side data in [`LspEvent`] — the app
//!   never needs a `lsp-types` dependency.

mod convert;
mod restart;
mod runtime;
#[cfg(test)]
mod tests;
mod types;

pub use types::{
    Launcher, LspCompletionItem, LspDiagnostic, LspEffect, LspEvent, LspLocation, LspManagerConfig,
    LspPosition, LspRange, LspSeverity, Notify, DEBOUNCE, MAX_RESTARTS, MAX_RESTART_DELAY,
    RESTART_BASE_DELAY, STABLE_AFTER,
};

use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use runtime::Manager;

/// Spawn the manager task. It ends when the app drops the effect sender.
pub fn spawn_manager(
    handle: &Handle,
    notify: Notify,
    effect_rx: UnboundedReceiver<LspEffect>,
    event_tx: UnboundedSender<LspEvent>,
    config: LspManagerConfig,
) {
    handle.spawn(async move {
        Manager::new(notify, event_tx, config).run(effect_rx).await;
    });
}
