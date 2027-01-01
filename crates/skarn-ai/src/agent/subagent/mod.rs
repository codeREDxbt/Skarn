//! Background subagent runs (ARCHITECTURE.md §19.3, Phase 9e).
//!
//! A subagent is a conversation, not a process. This module owns the *run
//! state* around one child conversation: who the parent is, the policy it
//! was granted, whether it is still running, and the one terminal result.
//! The conversation itself still runs through Phase 5c's loop (or Phase 8's
//! engine); the runtime keeps that work alive after the parent turn's future
//! has ended.
//!
//! The contract the rest of the app consumes:
//!
//! * [`SubagentRuntime::spawn_background`] starts work on the tokio runtime
//!   and does **not** join it into the parent turn. The runtime must outlive
//!   the turn; the desktop session engine owns one runtime for the whole
//!   session.
//! * [`SubagentRuntime::complete`] accepts exactly one terminal outcome per
//!   child. A duplicate is dropped. A result for a cancelled child (or a
//!   child whose parent was cancelled) is discarded, never resurrected.
//! * Every accepted terminal outcome emits one [`SubagentEvent::Completed`]
//!   carrying child id, parent session, policy, success/error, final message
//!   and artifact refs.
//! * [`SubagentRuntime::wait`] blocks on a watch channel, not a spin loop.
//!   It returns completed results, a truthful timeout, or an unknown-id
//!   error, and wakes on parent cancellation.
//!
//! The `wait` tool is routed here through [`wait_tool_result`] so the model
//! gets a bounded, structured answer instead of inventing one.

mod control;
mod runtime;
#[cfg(test)]
mod tests;
mod types;

pub use control::{wait_tool_result, wait_tool_spec};
pub use runtime::SubagentRuntime;
pub use types::{
    ArtifactRef, CancelToken, ChildOutcome, ChildState, CompletionDisposition, SpawnError,
    SpawnRequest, SubagentActivity, SubagentActivityKind, SubagentCard, SubagentCompletion,
    SubagentControlError, SubagentEvent, SubagentHandle, SubagentPolicy, SubagentProgress,
    SubagentRunState, SubagentTerminalStatus, WaitError, WaitOutcome,
};

use std::time::Duration;

/// A subagent is identified by an opaque id minted by the host. Script
/// names (Phase 8) and model-supplied ids are validated by the host before
/// they reach this runtime.
pub type ChildId = String;

/// The default `wait` bound. A parent turn is bounded anyway; this keeps the
/// tool from parking forever when a child never reports.
pub const DEFAULT_WAIT_TIMEOUT: Duration = Duration::from_secs(30);

/// The hard ceiling on a single `wait` call (`timeout` arguments clamp here).
pub const MAX_WAIT_TIMEOUT: Duration = Duration::from_secs(300);

/// The tool name added to the manifest for Phase 9e.
pub const WAIT_TOOL_NAME: &str = "wait";
