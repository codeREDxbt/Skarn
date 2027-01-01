//! The agent turn state machine (ARCHITECTURE.md §17.3–17.4) — Phase
//! 5c's file.
//!
//! One [`AgentTurn`] is a user message turned into a tool loop: stream a
//! `ChatRequest` with the manifest armed; on `finish_reason ==
//! "tool_calls"` run the calls in order via the router (5b); on a card,
//! park in [`AgentTurnState::AwaitingApproval`] until the user's decision
//! arrives; repeat until a tool-free answer. Caps (100 tool calls /
//! 10 minutes / $1 / the model's context window minus a 20% reserve —
//! user-tunable in settings `agent.*`) abort with the partial answer and
//! a toast-able reason.
//!
//! The loop never talks HTTP and never executes a tool itself. Both are
//! injected as traits ([`ChatStream`], [`ToolRunner`]) so the production
//! backends are 5a's `SkarnClient` and 5b's router behind thin adapters,
//! and the tests script both sides (the mock-gateway seam — no network).
//! The UI side is equally one channel: [`AgentEvent`] out (5d renders the
//! states and cards), [`TurnDecision`] in (the shell maps
//! `Effect::AgentDecision` onto it).

mod approval;
mod engine;
mod gating;
mod traits;
mod types;

#[cfg(test)]
mod tests;

pub use engine::{run_agent_turn, spawn_agent_turn};
pub use gating::{estimate_conversation_tokens, sanitize_tool_call_pairs};
pub use traits::{ChatStream, ClientChatStream, RouterToolRunner, ToolRunner};
pub use types::{
    AgentEvent, AgentSummary, AgentTurn, AgentTurnReport, AgentTurnState, CompactionConfig,
    TurnCaps, TurnDecision, TurnEnd, TurnInput,
};

use std::future::Future;
use std::pin::Pin;

use skarn_core::SkarnError;

use super::router::ToolOutcome;
use crate::chat_types::ToolResult;
use crate::types::ChatReceipt;

// ---------------------------------------------------------------------------
// Caps (§17.3 — defaults; the user tunes them via settings `agent.*`)
// ---------------------------------------------------------------------------

/// Default maximum tool calls per turn (settings `agent.max_iterations`).
pub const DEFAULT_MAX_TOOL_ITERATIONS: u32 = 100;
/// Max wall-clock seconds per turn (§17.3: 600 = 10 min; settings
/// `agent.max_turn_secs`). `0` disables the time cap.
pub const DEFAULT_MAX_TURN_SECS: u64 = 600;
/// Max estimated USD per turn (§17.3: $1.00; settings `agent.max_cost_usd`).
pub const DEFAULT_MAX_COST_USD: f64 = 1.0;
/// The context reserve: the conversation is capped at the model's context
/// window minus 20% (the acceptance contract; `agent.*` has no field for
/// it — see the module docs in the Phase 5c report).
pub const CONTEXT_RESERVE: f64 = 0.20;
/// The §17.4 words a denied tool returns to the model (it usually adapts).
pub const DENIED_MESSAGE: &str = "user denied this action";
/// Default countdown for non-destructive `Question` cards (5 minutes).
pub const DEFAULT_QUESTION_TIMEOUT_SECS: u64 = 300;
/// Tool result recorded into history when a non-destructive Question times out.
pub const QUESTION_AUTO_CONTINUE_MESSAGE: &str = "Unanswered, auto-continued";

/// The boxed future shape of one streaming round.
pub type ChatRoundFuture<'a> =
    Pin<Box<dyn Future<Output = Result<ChatReceipt, SkarnError>> + Send + 'a>>;

/// The boxed future shapes of the router's two entry points. Deliberately
/// `'static` (they own their inputs): the loop must be able to call
/// [`ToolRunner::abort`] while a run future is still alive.
pub type ToolRunFuture = Pin<Box<dyn Future<Output = ToolOutcome> + Send>>;
pub type ToolApprovedFuture = Pin<Box<dyn Future<Output = ToolResult> + Send>>;
