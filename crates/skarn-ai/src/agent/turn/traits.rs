//! Streaming chat and tool-execution trait seams plus production adapters.

use tokio::sync::mpsc;

use super::super::plan;
use super::super::router::{self, ToolContext};
use super::{ChatRoundFuture, ToolApprovedFuture, ToolRunFuture};
use crate::chat_types::ToolCall;
use crate::types::{ChatEvent, ChatRequest};

/// One streaming round against the chat backend (§17.3): a `ChatRequest`
/// with the manifest armed → `ChatEvent`s on `events` (deltas *and*
/// `ToolCallDelta` fragments — §17.6's accumulate-then-parse) → a receipt.
///
/// The production adapter is [`ClientChatStream`] over 5a's
/// `SkarnClient::stream_chat`; tests script it (the mock gateway).
pub trait ChatStream: Send {
    fn stream_round(
        &mut self,
        request: ChatRequest,
        events: mpsc::UnboundedSender<ChatEvent>,
    ) -> ChatRoundFuture<'_>;
}

/// Production chat backend: 5a's `SkarnClient`, unmodified.
pub struct ClientChatStream {
    client: crate::SkarnClient,
}

impl ClientChatStream {
    pub fn new(client: crate::SkarnClient) -> Self {
        Self { client }
    }
}

impl ChatStream for ClientChatStream {
    fn stream_round(
        &mut self,
        request: ChatRequest,
        events: mpsc::UnboundedSender<ChatEvent>,
    ) -> ChatRoundFuture<'_> {
        Box::pin(self.client.stream_chat(request, events))
    }
}

/// The tool backend (5b's router), seen from the loop. The loop never
/// executes tools itself — it only sequences and gates (the Phase 5c
/// contract).
pub trait ToolRunner: Send {
    /// Route/execute one call. Read-type tools resolve immediately
    /// ([`ToolOutcome::Ready`]); side-effecting tools come back as
    /// [`ToolOutcome::NeedsApproval`] and the loop parks.
    fn run(&mut self, call: ToolCall) -> ToolRunFuture;
    /// Execute a call the user just approved — or that
    /// `ApproveAllThisTurn` pre-approves.
    fn run_approved(&mut self, call: ToolCall) -> ToolApprovedFuture;
    /// Kill any running bash child (§17.3's Stop button, §17.5's
    /// timeouts). Must be callable while a `run`/`run_approved` future is
    /// still in flight.
    fn abort(&mut self);
    /// Phase 9b: the session's plan/todo snapshot, when this runner owns
    /// one. The loop turns changes into [`AgentEvent::PlanChanged`] /
    /// [`AgentEvent::TodosChanged`]; a runner without session state (the
    /// test doubles) returns `None` and no such events are emitted.
    fn plan_snapshot(&self) -> Option<plan::PlanSnapshot> {
        None
    }
    /// Stage 3: evaluate any matching scoped grant for `(action_class, target, risk)`.
    fn evaluate_scoped_grant(
        &self,
        _action_class: skarn_decision::ActionClass,
        _target: &str,
        _risk: skarn_decision::RiskLevel,
    ) -> Option<skarn_decision::GrantDecision> {
        None
    }
    /// Stage 3: persist a scoped grant into the session/project store.
    fn insert_scoped_grant(
        &mut self,
        _entry: skarn_decision::ScopedGrantEntry,
    ) -> Result<Vec<skarn_decision::ScopedGrantEntry>, skarn_decision::PolicyError> {
        Ok(Vec::new())
    }
    /// Stage 3: drain decision traces produced by the most recent tool run.
    fn drain_traces(&mut self) -> Vec<router::ToolDecisionTrace> {
        Vec::new()
    }
    /// Stage 3: record the turn's file changes into `TurnCheckpointStore`.
    fn commit_turn_checkpoint(&mut self) -> Option<skarn_decision::TurnCheckpointManifest> {
        None
    }
}

/// Production tool backend: 5b's router. A thin adapter — the single
/// merge point for whatever entry points 5b lands.
pub struct RouterToolRunner {
    ctx: ToolContext,
}

impl RouterToolRunner {
    /// One runner per turn, over one [`ToolContext`] — the context's
    /// [`BashAbortHandle`] is turn-scoped and sticky (§17.3 Stop).
    pub fn new(ctx: ToolContext) -> Self {
        Self { ctx }
    }
}

impl ToolRunner for RouterToolRunner {
    fn run(&mut self, call: ToolCall) -> ToolRunFuture {
        // 5b's plan half: read tools resolve, side-effecting tools come
        // back as cards. `ToolContext` is `Clone` and the abort handle is
        // shared (Arc) — the clone keeps the Stop button wired to any
        // bash child this round spawns.
        let ctx = self.ctx.clone();
        Box::pin(async move { router::execute_tool(&ctx, call).await })
    }

    fn run_approved(&mut self, call: ToolCall) -> ToolApprovedFuture {
        // 5b's apply half — the ONLY executing path, and it re-validates.
        // The loop only routes card-producing calls here (routing a
        // Ready/allowlisted call would execute it a second time).
        let ctx = self.ctx.clone();
        Box::pin(async move { router::execute_approved(&ctx, call).await })
    }

    fn abort(&mut self) {
        // §17.3 Stop: sticky for the rest of the turn — a stopped turn
        // must not run further bash commands even if a straggler future
        // resolves.
        self.ctx.abort.kill();
        self.ctx.cancel_token.cancel();
        // §19.3: a parent Stop cancels its children, including a child a
        // blocking `wait` call is parked on.
        if let (Some(subagents), Some(parent)) = (&self.ctx.subagents, &self.ctx.parent_session) {
            subagents.cancel_parent(parent);
        }
    }

    fn plan_snapshot(&self) -> Option<plan::PlanSnapshot> {
        Some(plan::snapshot(&self.ctx.plan))
    }

    fn evaluate_scoped_grant(
        &self,
        action_class: skarn_decision::ActionClass,
        target: &str,
        risk: skarn_decision::RiskLevel,
    ) -> Option<skarn_decision::GrantDecision> {
        self.ctx.evaluate_scoped_grant(action_class, target, risk)
    }

    fn insert_scoped_grant(
        &mut self,
        entry: skarn_decision::ScopedGrantEntry,
    ) -> Result<Vec<skarn_decision::ScopedGrantEntry>, skarn_decision::PolicyError> {
        self.ctx.insert_scoped_grant(entry)
    }

    fn drain_traces(&mut self) -> Vec<router::ToolDecisionTrace> {
        self.ctx.drain_traces()
    }

    fn commit_turn_checkpoint(&mut self) -> Option<skarn_decision::TurnCheckpointManifest> {
        self.ctx.commit_turn_checkpoint()
    }
}
