//! Stop/deadline-gated awaits, streaming accumulation, events, and wire sanitization.

use std::future::Future;
use std::time::Duration;

use skarn_core::SkarnError;
use tokio::sync::mpsc;

use super::super::plan;
use super::super::AgentDecision;
use super::traits::{ChatStream, ToolRunner};
use super::types::{AgentEvent, TurnDecision};
use crate::chat_types::{ToolCall, ToolCallAccumulator};
use crate::types::{ChatEvent, ChatMessage, ChatReceipt, ChatRequest};

/// How long the loop waits, after [`ToolRunner::abort`], for a running
/// tool future to settle before dropping it outright. A cooperating runner
/// kills its bash child and returns in milliseconds; the Stop button must
/// still end the turn within ~1s even if it does not.
const ABORT_GRACE: Duration = Duration::from_millis(500);

/// Chars/4 token estimate over the conversation (the same fallback the
/// client's receipts use, RISKS.md §3) — coarse, but it keeps the
/// context cap honest without shipping a tokenizer.
pub fn estimate_conversation_tokens(conversation: &[ChatMessage]) -> u64 {
    conversation
        .iter()
        .map(|message| {
            let mut chars = message.content.chars().count();
            if let Some(calls) = &message.tool_calls {
                for call in calls {
                    chars += call.name.chars().count() + call.arguments.chars().count() + 8;
                }
            }
            (chars / 4) as u64
        })
        .sum()
}

// ---------------------------------------------------------------------------
// The gated awaits (Stop + the turn deadline race everything)
// ---------------------------------------------------------------------------

/// How a gated await ended.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Gated<T> {
    /// The awaited future resolved normally.
    Done(T),
    /// The user pressed Stop. The runner was aborted; the future was
    /// given its grace period and its outcome discarded — the turn ends
    /// regardless.
    Stopped,
    /// The turn's wall-clock cap fired.
    TimeUp,
}

/// A stand-in deadline for "no cap": a year out is beyond any turn (the
/// caps themselves are bounded by `max_turn_secs`). `tokio`'s private
/// `Instant::far_future` is not reachable from here.
pub(super) fn far_future() -> tokio::time::Instant {
    tokio::time::Instant::now() + Duration::from_secs(365 * 24 * 60 * 60)
}

/// Which abort path fired inside [`gated`].
enum AbortReason {
    Stop,
    Deadline,
}

/// Await `fut` while watching the Stop decisions and the turn deadline.
/// On Stop or the deadline the runner is aborted and the future gets
/// [`ABORT_GRACE`] to settle (a cooperating runner kills its child and
/// returns); past the grace it is simply dropped.
pub(super) async fn gated<T, F>(
    fut: F,
    tools: &mut dyn ToolRunner,
    decisions: &mut mpsc::UnboundedReceiver<TurnDecision>,
    deadline: Option<tokio::time::Instant>,
) -> Gated<T>
where
    F: Future<Output = T> + Send + Unpin,
{
    let mut fut = fut;
    let mut decisions_open = true;
    let sleep = tokio::time::sleep_until(deadline.unwrap_or_else(far_future));
    tokio::pin!(sleep);

    let reason = loop {
        tokio::select! {
            biased;
            decision = decisions.recv(), if decisions_open => match decision {
                Some((_, AgentDecision::Stop)) => break AbortReason::Stop,
                // A decision while no card is pending is not ours to apply
                // (the UI only enables card buttons while we are parked).
                Some(_) => {}
                None => { decisions_open = false; }
            },
            _ = &mut sleep, if deadline.is_some() => break AbortReason::Deadline,
            outcome = &mut fut => return Gated::Done(outcome),
        }
    };

    // The turn is over: abort the runner (the bash-child kill, §17.3) and
    // give it a grace period to clean up. The settled outcome is never
    // used — the loop ends with Stopped/TimeUp either way.
    tools.abort();
    let _ = tokio::time::timeout(ABORT_GRACE, &mut fut).await;

    match reason {
        AbortReason::Stop => Gated::Stopped,
        AbortReason::Deadline => Gated::TimeUp,
    }
}

pub(super) fn emit_traces(tools: &mut dyn ToolRunner, events: &mpsc::UnboundedSender<AgentEvent>) {
    for trace in tools.drain_traces() {
        let _ = emit(events, AgentEvent::DecisionTrace(trace));
    }
}

// ---------------------------------------------------------------------------
// One streaming round
// ---------------------------------------------------------------------------

/// How a streaming round ended.
pub(super) enum StreamEnd {
    Receipt(Result<ChatReceipt, SkarnError>),
    Stopped,
    TimeUp,
}

/// What one streaming round produced.
pub(super) struct RoundOutcome {
    pub(super) end: StreamEnd,
    /// The round's content deltas, concatenated.
    pub(super) text: String,
    /// The round's accumulated tool calls (empty → the round was a final
    /// answer, i.e. `finish_reason == "stop"`).
    pub(super) tool_calls: Vec<ToolCall>,
    /// `true` when the UI dropped the event channel mid-stream.
    pub(super) ui_gone: bool,
}

/// Absorb one `ChatEvent` into the round's state, forwarding deltas to
/// the UI.
fn absorb(
    event: ChatEvent,
    accumulator: &mut ToolCallAccumulator,
    text: &mut String,
    events: &mpsc::UnboundedSender<AgentEvent>,
    ui_gone: &mut bool,
) {
    match event {
        ChatEvent::Delta(delta) => {
            text.push_str(&delta);
            if events.send(AgentEvent::Delta(delta)).is_err() {
                *ui_gone = true;
            }
        }
        // The accumulator ignores everything but ToolCallDelta.
        other => accumulator.feed(&other),
    }
}

/// Stream one round while gated on Stop and the turn deadline. Deltas and
/// tool-call fragments are absorbed (deltas forwarded live); on Stop or
/// the deadline the stream future is dropped, which cancels the in-flight
/// request.
pub(super) async fn stream_round_gated<C: ChatStream>(
    chat: &mut C,
    request: ChatRequest,
    events: &mpsc::UnboundedSender<AgentEvent>,
    decisions: &mut mpsc::UnboundedReceiver<TurnDecision>,
    deadline: Option<tokio::time::Instant>,
) -> RoundOutcome {
    let (tx, mut rx) = mpsc::unbounded_channel::<ChatEvent>();
    let mut fut = chat.stream_round(request, tx);
    let mut accumulator = ToolCallAccumulator::default();
    let mut text = String::new();
    let mut rx_open = true;
    let mut decisions_open = true;
    let mut ui_gone = false;
    let sleep = tokio::time::sleep_until(deadline.unwrap_or_else(far_future));
    tokio::pin!(sleep);

    let end = loop {
        tokio::select! {
            biased;
            // Stop and the deadline are polled before the delta channel:
            // a chatty stream must not starve the user's cancel.
            decision = decisions.recv(), if decisions_open => match decision {
                Some((_, AgentDecision::Stop)) => break StreamEnd::Stopped,
                Some(_) => {}
                None => { decisions_open = false; }
            },
            _ = &mut sleep, if deadline.is_some() => break StreamEnd::TimeUp,
            event = rx.recv(), if rx_open => match event {
                Some(event) => absorb(event, &mut accumulator, &mut text, events, &mut ui_gone),
                None => { rx_open = false; }
            },
            receipt = &mut fut => break StreamEnd::Receipt(receipt),
        }
    };

    // The receipt arm can win while the round's last events are still
    // buffered: drain before consulting the accumulator.
    if matches!(end, StreamEnd::Receipt(_)) {
        while let Ok(event) = rx.try_recv() {
            absorb(event, &mut accumulator, &mut text, events, &mut ui_gone);
        }
    }

    RoundOutcome {
        end,
        text,
        tool_calls: accumulator.finish(),
        ui_gone,
    }
}

/// Send one event; `false` means the UI dropped the channel (the turn
/// should end rather than stream into the void).
pub(super) fn emit(events: &mpsc::UnboundedSender<AgentEvent>, event: AgentEvent) -> bool {
    events.send(event).is_ok()
}

/// Phase 9b: after each tool, compare the runner's session snapshot with
/// the last one and emit the additive plan/todo events. Todo events are
/// separate so the plan spine can update without re-rendering the plan
/// card (and vice versa).
pub(super) fn emit_plan_changes(
    tools: &dyn ToolRunner,
    last: &mut Option<plan::PlanSnapshot>,
    events: &mpsc::UnboundedSender<AgentEvent>,
) {
    let Some(snapshot) = tools.plan_snapshot() else {
        return;
    };
    let (phase_changed, todos_changed) = match last.as_ref() {
        None => (true, true),
        Some(previous) => (
            previous.phase != snapshot.phase || previous.plan != snapshot.plan,
            previous.todos != snapshot.todos,
        ),
    };
    if phase_changed {
        let _ = emit(
            events,
            AgentEvent::PlanChanged {
                phase: snapshot.phase,
                plan: snapshot.plan.clone(),
            },
        );
    }
    if todos_changed {
        let _ = emit(events, AgentEvent::TodosChanged(snapshot.todos.clone()));
    }
    *last = Some(snapshot);
}

// ---------------------------------------------------------------------------
// The loop
// ---------------------------------------------------------------------------

/// Ensure every `Role::Assistant` message declaring `tool_calls` is
/// immediately followed by matching `Role::Tool` results for all declared call
/// IDs, dropping any incomplete `assistant(tool_calls)` batch (and its partial
/// results) as well as any orphaned or duplicate `Role::Tool` messages.
///
/// Keeps OpenAI-compatible, Anthropic, and Gemini message serialization valid
/// across iteration caps, mid-flight cancellations, and resumed transcripts.
pub fn sanitize_tool_call_pairs(messages: &mut Vec<ChatMessage>) {
    let original = std::mem::take(messages);
    messages.reserve(original.len());
    let mut i = 0;
    while i < original.len() {
        let msg = &original[i];
        if msg.role == crate::types::Role::Tool {
            // Stray Tool result with no owning Assistant(tool_calls).
            i += 1;
            continue;
        }
        if msg.role == crate::types::Role::Assistant {
            if let Some(calls) = msg.tool_calls.as_ref().filter(|c| !c.is_empty()) {
                let declared: std::collections::HashSet<&str> =
                    calls.iter().map(|c| c.id.as_str()).collect();
                let mut j = i + 1;
                let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
                while j < original.len() && original[j].role == crate::types::Role::Tool {
                    if let Some(id) = original[j].tool_call_id.as_deref() {
                        if declared.contains(id) {
                            seen.insert(id);
                        }
                    }
                    j += 1;
                }
                let all_answered = calls.iter().all(|c| seen.contains(c.id.as_str()));
                if all_answered {
                    messages.push(original[i].clone());
                    let mut emitted: std::collections::HashSet<&str> =
                        std::collections::HashSet::new();
                    for tool_msg in &original[i + 1..j] {
                        if let Some(id) = tool_msg.tool_call_id.as_deref() {
                            if declared.contains(id) && emitted.insert(id) {
                                messages.push(tool_msg.clone());
                            }
                        }
                    }
                }
                i = j;
                continue;
            }
        }
        messages.push(original[i].clone());
        i += 1;
    }
}
