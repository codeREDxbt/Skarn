//! Public turn configuration, event, state-machine, and report types.

use serde::{Deserialize, Serialize};

use super::super::router;
use super::super::session;
use super::super::{plan, AgentDecision, ApprovalCard, ApprovalId};
use super::{
    CONTEXT_RESERVE, DEFAULT_MAX_COST_USD, DEFAULT_MAX_TOOL_ITERATIONS, DEFAULT_MAX_TURN_SECS,
    DEFAULT_QUESTION_TIMEOUT_SECS,
};
use crate::chat_types::{ToolCall, ToolResult, ToolSpec};
use crate::types::{ChatMessage, LatestRoundUsage, Model};

/// The loop's hard limits for one turn. The shell builds this from
/// `settings.agent` (the three §17.3 caps) plus the active model's
/// context window; the tests prove the mapping.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnCaps {
    /// Maximum individual tool calls per turn, including calls in a batch.
    pub max_tool_iterations: u32,
    /// Max wall-clock seconds per turn (`0` = no cap).
    pub max_turn_secs: u64,
    /// Max estimated USD per turn.
    pub max_cost_usd: f64,
    /// The model's context window in tokens (`0` = unknown → no context
    /// cap, never a false abort).
    pub context_window: u32,
    /// The fraction of the window held back as reserve (default 20%).
    pub context_reserve: f64,
}

impl TurnCaps {
    /// The §17.3 spec defaults for a model with `context_window` tokens.
    pub fn spec_defaults(context_window: u32) -> Self {
        Self {
            max_tool_iterations: DEFAULT_MAX_TOOL_ITERATIONS,
            max_turn_secs: DEFAULT_MAX_TURN_SECS,
            max_cost_usd: DEFAULT_MAX_COST_USD,
            context_window,
            context_reserve: CONTEXT_RESERVE,
        }
    }

    /// The conversation's token budget: the context window minus the
    /// reserve. `None` when the window is unknown.
    pub fn context_budget_tokens(&self) -> Option<u64> {
        if self.context_window == 0 {
            return None;
        }
        let reserve = self.context_reserve.clamp(0.0, 0.9);
        Some((f64::from(self.context_window) * (1.0 - reserve)).floor() as u64)
    }
}

/// When and how the turn compacts its conversation (ARCHITECTURE §19.5).
///
/// Opt-in: `TurnInput::new` leaves compaction off so a turn's request count
/// stays caller-controlled. The desktop enables it with the §19.5 threshold.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionConfig {
    /// Fraction of the context budget that triggers the summarize round.
    pub threshold: f64,
    /// Messages carried after the summary.
    pub keep_last: usize,
}

impl Default for CompactionConfig {
    fn default() -> Self {
        Self {
            threshold: session::COMPACTION_THRESHOLD,
            keep_last: session::COMPACTION_KEEP_LAST,
        }
    }
}

impl CompactionConfig {
    /// True when `estimated_tokens` has reached this config's threshold.
    pub fn should_compact(&self, estimated_tokens: u64, budget_tokens: u64) -> bool {
        if budget_tokens == 0 {
            return false;
        }
        let threshold = if self.threshold.is_finite() {
            self.threshold.clamp(0.0, 1.0)
        } else {
            session::COMPACTION_THRESHOLD
        };
        (estimated_tokens as f64) >= (budget_tokens as f64 * threshold)
    }
}

// ---------------------------------------------------------------------------
// End states and events
// ---------------------------------------------------------------------------

/// How a turn ended. Everything but [`TurnEnd::Completed`] follows a
/// partial answer; the shell toasts [`TurnEnd::toast`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum TurnEnd {
    /// A tool-free answer arrived (§17.3: the normal exit).
    Completed,
    /// The tool iteration cap fired before the model stopped calling tools.
    IterationCap { limit: u32 },
    /// The turn's wall-clock cap fired (streaming, a tool, or an approval
    /// park — the clock runs from the turn's start).
    TimeCap { limit_secs: u64 },
    /// The estimated-cost cap fired (from the streamed receipts, with the
    /// model's price table as the fallback estimate).
    CostCap { limit_usd: f64 },
    /// The conversation outgrew the model's context budget.
    ContextOverflow {
        estimated_tokens: u64,
        budget_tokens: u64,
    },
    /// The user pressed Stop (§17.4): any running bash child was killed,
    /// the stream cancelled.
    StoppedByUser,
    /// The ~80% summarize round failed. The typed error is also emitted as
    /// [`AgentEvent::CompactionFailed`]; the partial summary is retained so
    /// the caller surfaces it instead of silently truncating history.
    CompactionFailed {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        partial_summary: Option<String>,
    },
    /// The stream or a tool failed; the message is the surfaced error.
    Failed(String),
}

impl TurnEnd {
    /// The words the shell toasts when a turn ends this way (§17.3:
    /// "abort the loop, surface a toast + final partial answer").
    pub fn toast(&self) -> String {
        match self {
            TurnEnd::Completed => "agent turn complete".to_owned(),
            TurnEnd::IterationCap { limit } => {
                format!("agent turn stopped: tool iteration cap ({limit}) reached")
            }
            TurnEnd::TimeCap { limit_secs } => {
                format!("agent turn stopped: {limit_secs}s time cap reached")
            }
            TurnEnd::CostCap { limit_usd } => {
                format!("agent turn stopped: ${limit_usd:.2} estimated cost cap reached")
            }
            TurnEnd::ContextOverflow {
                estimated_tokens,
                budget_tokens,
            } => format!(
                "agent turn stopped: conversation (~{estimated_tokens} tokens) exceeds the context budget ({budget_tokens} tokens)"
            ),
            TurnEnd::StoppedByUser => "agent turn stopped by user".to_owned(),
            TurnEnd::CompactionFailed { message, .. } => {
                format!("agent turn stopped: context compaction failed ({message})")
            }
            TurnEnd::Failed(message) => format!("agent turn failed: {message}"),
        }
    }

    /// `true` only for the normal exit.
    pub fn is_completed(&self) -> bool {
        matches!(self, TurnEnd::Completed)
    }
}

/// A decision routed back into a running turn. The shell maps
/// `Effect::AgentDecision(chat_id, approval_id, decision)` onto this;
/// `Stop` is honored regardless of which card it names (the Stop button
/// is live for the whole turn, not just while a card is pending).
pub type TurnDecision = (ApprovalId, AgentDecision);

/// What the loop tells the UI. The shell reduces these onto
/// `AppMessage` (`ToolCallStarted` / `ToolResult` / `ApprovalNeeded` /
/// `AgentTurnDone`, §17.6); 5d renders them per UI_SPEC.md §4.2.
#[derive(Debug, Clone, PartialEq)]
pub enum AgentEvent {
    /// A state transition — the agent status line under the last bubble.
    State(AgentTurnState),
    /// One content delta of the model's current reply (the live bubble).
    Delta(String),
    /// The loop started one tool call (the tool card header appears).
    ToolCallStarted(ToolCall),
    /// One tool finished (executed, denied, or errored) — the card body.
    ToolResult(ToolResult),
    /// The loop parked on an approval card (§17.4) — 5d paints the card.
    ApprovalNeeded {
        approval_id: ApprovalId,
        card: ApprovalCard,
    },
    /// The context-compaction summarize round failed. Typed for the shell:
    /// `SummaryFailed` carries the partial summary (never silently dropped).
    CompactionFailed(session::CompactionError),
    /// One summarize round completed; the caller records the cursor (the
    /// full transcript on disk is untouched).
    Compacted(session::CompactionCursor),
    /// The turn ended: the summary, the reason, the (partial) answer, and
    /// the grown conversation.
    TurnDone(AgentTurnReport),
    /// Phase 9b: the session's plan phase or proposed plan changed (set by
    /// `enter_plan_mode`, or by approving `exit_plan_mode`). Additive: a
    /// pre-9b consumer can ignore it.
    PlanChanged {
        phase: plan::PlanPhase,
        plan: Option<plan::PlanDraft>,
    },
    /// Phase 9b: the session's stored todo list changed. Additive.
    TodosChanged(Vec<plan::TodoItem>),
    /// Stage 3: decision-engine trace for one tool call.
    DecisionTrace(router::ToolDecisionTrace),
    /// Stage 3: clocked non-destructive Question countdown state change.
    QuestionCountdown {
        approval_id: ApprovalId,
        deadline_ms: u64,
        auto_continue_allowed: bool,
        timed_out: bool,
        paused: bool,
    },
    /// Stage 3: active scoped grants changed in-turn (session/project grant added).
    ScopedGrantsUpdated(Vec<skarn_decision::ScopedGrantEntry>),
    /// Stage 3: content-addressed turn checkpoint persisted on turn end.
    TurnCheckpointRecorded(skarn_decision::TurnCheckpointManifest),
}

/// The turn's result: what [`AgentSummary`] counts, how it ended, the
/// model's last (possibly partial) answer, and the grown transcript.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentTurnReport {
    pub summary: AgentSummary,
    pub end: TurnEnd,
    /// The model's last answer text — complete on [`TurnEnd::Completed`],
    /// partial (the last streamed text) on any abort.
    pub final_message: String,
    /// The conversation with this turn's assistant tool-call and
    /// tool-result messages appended — what the shell persists as the
    /// transcript.
    pub conversation: Vec<ChatMessage>,
    /// Actual wire model id used for this turn.
    pub model_id: Option<String>,
    /// Structured error classification when the turn failed.
    pub error_code: Option<String>,
    /// True only when the turn failed due to 401/403 authentication/authorization.
    pub is_auth_error: bool,
    /// HTTP status code when the turn failed on an HTTP error response.
    pub http_status: Option<u16>,
    /// Latest provider token usage observed on the final round of this turn.
    pub latest_usage: Option<LatestRoundUsage>,
}

// ---------------------------------------------------------------------------
// The state machine's live state
// ---------------------------------------------------------------------------

/// One step of the loop — painted as the agent status line under the
/// last bubble (UI_SPEC.md §4.2: `thinking` / `reading src/main.rs` /
/// `awaiting your approval` / `running cargo test`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentTurnState {
    /// Streaming the model's reply.
    Thinking,
    /// Executing one tool (its name rides along for the status line).
    RunningTool(String),
    /// Parked on an approval card.
    AwaitingApproval(crate::agent::ApprovalId),
    /// The turn ended (answer, cap, or user stop).
    Done,
}

/// The turn summary footer (UI_SPEC.md §4.2: `6 tools · 3 approved · 1
/// denied · 12.4k tokens · $0.041`) — carried by
/// `AppMessage::AgentTurnDone`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentSummary {
    pub iterations: u32,
    pub tools_used: u32,
    pub approved: u32,
    pub denied: u32,
    pub tokens: u64,
    pub cost_usd: f64,
    /// `false` when a cap or the Stop button aborted it (the summary then
    /// follows a partial answer).
    pub completed: bool,
}

/// The state machine's live state, owned by the loop task. The UI never
/// holds this — it renders the [`AgentEvent`] stream.
#[derive(Debug, Clone, PartialEq)]
pub struct AgentTurn {
    pub state: AgentTurnState,
    /// Streaming rounds completed so far this turn.
    pub iterations: u32,
    /// Tool calls processed (executed, denied, or errored).
    pub tools_used: u32,
    /// Cards the user approved — including `ApproveAllThisTurn` itself
    /// and every card it pre-approved.
    pub approved: u32,
    /// Cards the user denied.
    pub denied: u32,
    /// Tokens across every round (prompt + completion, per receipt).
    pub tokens: u64,
    /// Estimated USD across every round.
    pub cost_usd: f64,
    /// `ApproveAllThisTurn` is armed: the remaining write/bash cards this
    /// turn are pre-approved (§17.4). Turn-local by construction — a
    /// plain field on this turn's state, never persisted anywhere.
    pub approve_all: bool,
}

impl AgentTurn {
    /// A turn starting in `Thinking`.
    pub fn new() -> Self {
        Self {
            state: AgentTurnState::Thinking,
            iterations: 0,
            tools_used: 0,
            approved: 0,
            denied: 0,
            tokens: 0,
            cost_usd: 0.0,
            approve_all: false,
        }
    }
}

impl Default for AgentTurn {
    fn default() -> Self {
        Self::new()
    }
}

// Input
// ---------------------------------------------------------------------------

/// Everything one turn needs. `conversation` carries the prior agent-mode
/// turns plus the user's new message as the last entry.
#[derive(Clone)]
pub struct TurnInput {
    pub conversation: Vec<ChatMessage>,
    pub model: Model,
    pub caps: TurnCaps,
    /// The fixed §17.1 manifest. Defaults to `router::tool_manifest()`
    /// (5b's); tests pass their own fixture.
    pub manifest: Vec<ToolSpec>,
    pub temperature: Option<f64>,
    pub reasoning_effort: Option<String>,
    /// Stage 3: canonical 4-mode permission policy (replaces binary `auto_approve_writes`).
    pub permission_mode: skarn_decision::PermissionMode,
    /// Optional live-updated permission mode cell shared with the runtime so
    /// mid-turn switches (e.g. to `Turbo`) take effect immediately.
    pub live_permission_mode: Option<std::sync::Arc<std::sync::atomic::AtomicU8>>,
    /// Stage 3: countdown duration in seconds for non-destructive Question cards (default 300s).
    pub question_timeout_secs: u64,
    /// Stage 3: cooperative cancel token wired to Stop and live trust revocation.
    pub cancel_token: skarn_decision::DecisionCancelToken,
    /// Opt-in context compaction (§19.5). `None` keeps the request sequence
    /// caller-controlled (tests, short turns).
    pub compaction: Option<CompactionConfig>,
    /// Open todos carried into the compacted summary.
    pub open_todos: Vec<session::TodoItem>,
}

impl TurnInput {
    /// A turn over `conversation` on `model`, with §17.3's default caps
    /// and the fixed manifest.
    pub fn new(model: Model, conversation: Vec<ChatMessage>) -> Self {
        let caps = TurnCaps::spec_defaults(model.context_window.unwrap_or(0));
        Self {
            conversation,
            model,
            caps,
            manifest: router::tool_manifest(),
            temperature: None,
            reasoning_effort: None,
            permission_mode: skarn_decision::PermissionMode::Review,
            live_permission_mode: None,
            question_timeout_secs: DEFAULT_QUESTION_TIMEOUT_SECS,
            cancel_token: skarn_decision::DecisionCancelToken::new(),
            compaction: None,
            open_todos: Vec::new(),
        }
    }

    /// Builder-style caps override (the shell maps `settings.agent`
    /// plus the active model onto this).
    pub fn with_caps(mut self, caps: TurnCaps) -> Self {
        self.caps = caps;
        self
    }

    /// Builder-style manifest override.
    pub fn with_manifest(mut self, manifest: Vec<ToolSpec>) -> Self {
        self.manifest = manifest;
        self
    }

    /// Stage 3: set the canonical 4-mode permission policy.
    pub fn with_permission_mode(mut self, mode: skarn_decision::PermissionMode) -> Self {
        self.permission_mode = mode;
        self
    }

    /// Attach a shared live permission mode cell read before each approval check.
    pub fn with_live_permission_mode(
        mut self,
        mode: std::sync::Arc<std::sync::atomic::AtomicU8>,
    ) -> Self {
        self.live_permission_mode = Some(mode);
        self
    }

    /// Stage 3: configure the non-destructive Question countdown seconds (`0` disables timeout).
    pub fn with_question_timeout_secs(mut self, secs: u64) -> Self {
        self.question_timeout_secs = secs;
        self
    }

    /// Stage 3: attach a cooperative decision cancel token.
    pub fn with_cancel_token(mut self, cancel_token: skarn_decision::DecisionCancelToken) -> Self {
        self.cancel_token = cancel_token;
        self
    }

    /// Opt in to §19.5 context compaction at the configured threshold.
    pub fn with_compaction(mut self, config: CompactionConfig) -> Self {
        self.compaction = Some(config);
        self
    }

    /// The session's open todos, carried into the compacted summary.
    pub fn with_open_todos(mut self, todos: Vec<session::TodoItem>) -> Self {
        self.open_todos = todos;
        self
    }

    /// Builder-style temperature override.
    pub fn with_temperature(mut self, temperature: f64) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Builder-style reasoning effort override.
    pub fn with_reasoning_effort(mut self, reasoning_effort: impl Into<String>) -> Self {
        self.reasoning_effort = Some(reasoning_effort.into());
        self
    }
}

impl std::fmt::Debug for TurnInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnInput")
            .field("conversation_len", &self.conversation.len())
            .field("model", &self.model)
            .field("caps", &self.caps)
            .field("permission_mode", &self.permission_mode)
            .field("question_timeout_secs", &self.question_timeout_secs)
            .field("cancelled", &self.cancel_token.is_cancelled())
            .finish()
    }
}
