use super::turn_summary::TurnOutcome;
use super::*;

fn is_finalizing_or_non_mutating_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "ask_user_question" | "ask_user" | "todo_write" | "exit_plan_mode" | "plan"
    )
}

/// Virtualized transcript item rendered by `transcript.rs`.
#[derive(Clone, Debug, PartialEq)]
pub enum TranscriptItem {
    UserMessage {
        id: String,
        text: String,
        images: Vec<MessageImageAttachmentDto>,
    },
    /// Logical assistant turn emitted by `build_transcript_items_with_timings` and
    /// flattened by `TranscriptView` into `AssistantWork`, optional `AssistantReasoningStep`,
    /// per-block `AssistantBlock`, and `AssistantFooter` items.
    AssistantTurn {
        id: String,
        turn_id: String,
        work: Option<Box<TurnWorkSummaryData>>,
        prose: String,
        is_streaming: bool,
        error: Option<String>,
    },
    /// Work/thinking header (plus live tail window while actively thinking) for an assistant turn.
    AssistantWork {
        id: String,
        turn_id: String,
        work: Box<TurnWorkSummaryData>,
    },
    /// Single flat reasoning step emitted as an outer `ListState` item when expanded or in
    /// `Thinking` / `Verbose` modes on completed turns (zero nested scrollbars).
    AssistantReasoningStep {
        id: String,
        turn_id: String,
        step_index: usize,
        text: String,
    },
    /// Single top-level Markdown block from `split_top_level_blocks`, virtualized as its own
    /// `ListState` item so completed prefix blocks stay immutable during streaming.
    AssistantBlock {
        id: String,
        turn_id: String,
        block_index: usize,
        raw_markdown: String,
        is_unclosed_fence: bool,
        is_streaming_tail: bool,
        is_first_in_turn: bool,
        turn_finished: bool,
    },
    /// Compact footer item rendered after a turn's blocks (PlanCard, FileChangeStrip,
    /// Copy response, Error callout, or initial `Thinking…` spinner).
    AssistantFooter {
        id: String,
        turn_id: String,
        full_prose: Arc<str>,
        work: Option<Box<TurnWorkSummaryData>>,
        is_streaming: bool,
        error: Option<String>,
        has_work: bool,
    },
    ApprovalCard {
        id: String,
        approval: Box<ApprovalNeededDto>,
    },
    /// Interactive clarifying question (`ask_user_question`), strictly separated
    /// from binary `Approve / Deny` approval cards.
    UserQuestionCard {
        id: String,
        question: Box<ApprovalNeededDto>,
    },
}

/// Project an `AgentSessionLiveDto` into ordered `TranscriptItem`s with default timing.
#[cfg(test)]
pub fn build_transcript_items(session: &AgentSessionLiveDto) -> Vec<TranscriptItem> {
    build_transcript_items_with_timings(session, &HashMap::new(), now_unix_ms())
}

/// Project an `AgentSessionLiveDto` into ordered `TranscriptItem`s:
/// - Strictly ONE `TurnWorkSummaryData` per user turn (merging all assistant rounds,
///   thinking steps, interim narration, and tool calls between a `User` prompt and
///   its final tool-free response).
/// - `TurnWorkSummary` always attached to the same `AssistantTurn` strictly ABOVE prose.
/// - Cumulative wall-clock duration from `turn_timings` when available.
/// - Recovered intermediate tool/subagent failures never raise a top-level red issue badge.
/// - Pending approval cards remain visibly pinned outside collapsed drawers.
pub fn build_transcript_items_with_timings(
    session: &AgentSessionLiveDto,
    turn_timings: &HashMap<String, TurnTiming>,
    now_ms: u64,
) -> Vec<TranscriptItem> {
    struct UserTurnSlot {
        user_id: String,
        user_text: String,
        images: Vec<MessageImageAttachmentDto>,
        durable_assistant: Vec<(String, String)>,
        events: Vec<AgentTimelineEventDto>,
    }

    let mut leading_durable: Vec<(String, String)> = Vec::new();
    let mut slots: Vec<UserTurnSlot> = Vec::new();
    let mut slot_by_msg_id: HashMap<String, usize> = HashMap::new();

    for msg in &session.messages {
        match msg.role {
            skarn_protocol::MessageRole::User => {
                slots.push(UserTurnSlot {
                    user_id: msg.message_id.as_str().to_string(),
                    user_text: msg.text.clone(),
                    images: msg.images.clone(),
                    durable_assistant: Vec::new(),
                    events: Vec::new(),
                });
            }
            skarn_protocol::MessageRole::Assistant => {
                let id = msg.message_id.as_str().to_string();
                if !slots.is_empty() {
                    let slot_idx = slots.len() - 1;
                    slot_by_msg_id.insert(id.clone(), slot_idx);
                    slots[slot_idx]
                        .durable_assistant
                        .push((id, msg.text.clone()));
                } else {
                    leading_durable.push((id, msg.text.clone()));
                }
            }
            skarn_protocol::MessageRole::Tool | skarn_protocol::MessageRole::System => {}
        }
    }

    let event_turn_id = |ev: &AgentTimelineEventDto| -> String {
        match ev {
            AgentTimelineEventDto::ToolCallStarted(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ToolResult(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::Message(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ChatCompleted(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::ChatFailed(e) => e.turn_id.as_str().to_string(),
            AgentTimelineEventDto::AgentTurnDone(e) => e.turn_id.as_str().to_string(),
        }
    };
    fn event_msg_id(ev: &AgentTimelineEventDto) -> Option<&str> {
        match ev {
            AgentTimelineEventDto::Message(e) => Some(e.message_id.as_str()),
            AgentTimelineEventDto::ChatCompleted(e) => Some(e.message_id.as_str()),
            _ => None,
        }
    }

    // Map each timeline `turn_id` to its anchor `UserTurnSlot` (if any of its message IDs
    // match a durable assistant message in that slot).
    let mut turn_anchor: HashMap<String, usize> = HashMap::new();
    let mut turn_order: Vec<String> = Vec::new();
    let mut turn_seen: HashSet<String> = HashSet::new();
    for entry in &session.timeline {
        let tid = event_turn_id(&entry.event);
        if turn_seen.insert(tid.clone()) {
            turn_order.push(tid.clone());
        }
        if let Some(mid) = event_msg_id(&entry.event) {
            if let Some(&slot_idx) = slot_by_msg_id.get(mid) {
                turn_anchor.entry(tid).or_insert(slot_idx);
            }
        }
    }

    let mut trailing_events: Vec<AgentTimelineEventDto> = Vec::new();
    if !slots.is_empty() {
        let mut turn_target: HashMap<String, usize> = HashMap::new();
        let mut pending_tids: Vec<String> = Vec::new();
        let mut last_anchored_slot: Option<usize> = None;

        for tid in &turn_order {
            if let Some(&anchor) = turn_anchor.get(tid) {
                // Any unanchored intermediate rounds preceding this anchor belong to
                // the SAME user turn (multi-round retry/relaunch before final answer).
                for pending in pending_tids.drain(..) {
                    turn_target.insert(pending, anchor);
                }
                turn_target.insert(tid.clone(), anchor);
                last_anchored_slot = Some(anchor);
            } else {
                pending_tids.push(tid.clone());
            }
        }

        // Remaining unanchored events belong to the last UserTurnSlot (if it does not
        // yet belong to an earlier completed anchor, or is the most recent user turn).
        let fallback_slot = match last_anchored_slot {
            Some(prev) if prev + 1 < slots.len() => slots.len() - 1,
            None => slots.len() - 1,
            Some(prev) => prev,
        };
        for pending in pending_tids.drain(..) {
            turn_target.insert(pending, fallback_slot);
        }

        for entry in &session.timeline {
            let tid = event_turn_id(&entry.event);
            if let Some(&slot_idx) = turn_target.get(&tid) {
                slots[slot_idx].events.push(entry.event.clone());
            } else {
                trailing_events.push(entry.event.clone());
            }
        }
    } else {
        trailing_events.extend(session.timeline.iter().map(|e| e.event.clone()));
    }

    let session_running = session.active_request_id.is_some()
        || session.launch_state.is_some()
        || matches!(
            session.state.as_ref().map(|s| s.state),
            Some(AgentPhase::Thinking | AgentPhase::RunningTool | AgentPhase::AwaitingApproval)
        );
    let subagent_elapsed_fallback_s: f64 = session
        .subagents
        .iter()
        .filter_map(|sa| sa.completed.as_ref().and_then(|c| c.elapsed_ms))
        .sum::<u64>() as f64
        / 1000.0;

    let build_single_assistant_turn = |fallback_id: String,
                                       durable_msgs: &[(String, String)],
                                       events: &[AgentTimelineEventDto],
                                       is_last_slot: bool|
     -> Option<TranscriptItem> {
        if durable_msgs.is_empty() && events.is_empty() && !(is_last_slot && session_running) {
            return None;
        }

        enum RawItem {
            Message { msg_id: String, text: String },
            Tool { index: usize },
        }

        let mut tools: Vec<ToolWorkItem> = Vec::new();
        let mut tool_index: HashMap<String, usize> = HashMap::new();
        let mut msg_pos: HashMap<String, usize> = HashMap::new();
        let mut raw_items: Vec<RawItem> = Vec::new();
        let mut turn_ids: Vec<String> = Vec::new();
        let mut seen_tids: HashSet<String> = HashSet::new();
        let mut error: Option<String> = None;
        let mut last_round_completed = false;
        let mut completed_msg_id: Option<String> = None;

        for ev in events {
            let tid = event_turn_id(ev);
            if seen_tids.insert(tid.clone()) {
                turn_ids.push(tid);
            }
            match ev {
                AgentTimelineEventDto::ToolCallStarted(started) => {
                    let idx = tools.len();
                    tool_index.insert(started.call_id.clone(), idx);
                    tools.push(ToolWorkItem {
                        call_id: started.call_id.clone(),
                        tool_name: started.tool_name.clone(),
                        args_summary: started.args_json.clone(),
                        result_summary: None,
                        is_err: false,
                        policy_blocked: false,
                        finished: false,
                    });
                    raw_items.push(RawItem::Tool { index: idx });
                    last_round_completed = false;
                }
                AgentTimelineEventDto::ToolResult(result) => {
                    if let Some(&idx) = tool_index.get(&result.call_id) {
                        if let Some(tool) = tools.get_mut(idx) {
                            tool.result_summary = Some(result.result_summary.clone());
                            tool.is_err = result.is_err;
                            tool.policy_blocked = result.policy_blocked;
                            tool.finished = true;
                        }
                    } else {
                        let idx = tools.len();
                        tool_index.insert(result.call_id.clone(), idx);
                        tools.push(ToolWorkItem {
                            call_id: result.call_id.clone(),
                            tool_name: "tool".to_string(),
                            args_summary: String::new(),
                            result_summary: Some(result.result_summary.clone()),
                            is_err: result.is_err,
                            policy_blocked: result.policy_blocked,
                            finished: true,
                        });
                        raw_items.push(RawItem::Tool { index: idx });
                    }
                }
                AgentTimelineEventDto::Message(delta) => {
                    let key = delta.message_id.as_str().to_string();
                    if let Some(&pos) = msg_pos.get(&key) {
                        if let Some(RawItem::Message { text, .. }) = raw_items.get_mut(pos) {
                            *text = delta.text.clone();
                        }
                    } else {
                        let pos = raw_items.len();
                        msg_pos.insert(key.clone(), pos);
                        raw_items.push(RawItem::Message {
                            msg_id: key,
                            text: delta.text.clone(),
                        });
                    }
                }
                AgentTimelineEventDto::ChatCompleted(done) => {
                    let key = done.message_id.as_str().to_string();
                    completed_msg_id = Some(key.clone());
                    if !done.text.is_empty() {
                        if let Some(&pos) = msg_pos.get(&key) {
                            if let Some(RawItem::Message { text, .. }) = raw_items.get_mut(pos) {
                                *text = done.text.clone();
                            }
                        } else {
                            let pos = raw_items.len();
                            msg_pos.insert(key.clone(), pos);
                            raw_items.push(RawItem::Message {
                                msg_id: key,
                                text: done.text.clone(),
                            });
                        }
                    }
                    error = None;
                    last_round_completed = true;
                }
                AgentTimelineEventDto::ChatFailed(fail) => {
                    error = Some(fail.error.message.clone());
                    last_round_completed = true;
                }
                AgentTimelineEventDto::AgentTurnDone(done) => {
                    last_round_completed = true;
                    if let Some(err) = &done.error {
                        error = Some(err.message.clone());
                    } else if done.completed {
                        error = None;
                    }
                }
            }
        }

        let is_streaming =
            is_last_slot && session_running && !last_round_completed && durable_msgs.is_empty();

        // Check if any durable assistant message serves as the canonical final response.
        let durable_final = durable_msgs.last().cloned();
        let durable_final_prose_nonempty = durable_final.as_ref().is_some_and(|(_, text)| {
            let (_, prose) = split_thinking_blocks_for_turn(text, is_streaming);
            !prose.trim().is_empty()
        });
        let has_durable_final = durable_final.is_some();

        // Pre-compute last non-finalizing tool index and last non-empty prose message index
        // so finalizing/non-mutating tools (`ask_user_question`, `todo_write`, `exit_plan_mode`,
        // `plan`) do NOT trap the visible question/message inside `TurnWorkSummary`.
        let mut combined_thought = String::new();
        let mut interim_narrations: Vec<String> = Vec::new();
        let mut timeline_steps: Vec<WorkStep> = Vec::new();
        let mut final_prose = String::new();

        let last_non_finalizing_tool_pos = raw_items.iter().rposition(|it| {
            matches!(it, RawItem::Tool { index } if tools
                .get(*index)
                .is_some_and(|t| !is_finalizing_or_non_mutating_tool(&t.tool_name)))
        });
        let mut parsed_msgs: Vec<(usize, String, String, String)> = Vec::new();
        for (pos, it) in raw_items.iter().enumerate() {
            if let RawItem::Message { msg_id, text } = it {
                let (thought, prose) = split_thinking_blocks_for_turn(text, is_streaming);
                parsed_msgs.push((pos, msg_id.clone(), thought, prose));
            }
        }
        let last_prose_pos = parsed_msgs
            .iter()
            .rev()
            .find(|(_, _, _, p)| !p.trim().is_empty())
            .map(|(pos, _, _, _)| *pos);

        let durable_final_id = durable_final.as_ref().map(|(id, _)| id.as_str());
        let mut parsed_map: HashMap<usize, (String, String, String)> = parsed_msgs
            .into_iter()
            .map(|(pos, mid, th, pr)| (pos, (mid, th, pr)))
            .collect();

        for (pos, it) in raw_items.iter().enumerate() {
            match it {
                RawItem::Tool { index } => {
                    if let Some(tool) = tools.get(*index) {
                        timeline_steps.push(WorkStep::Tool(tool.clone()));
                    }
                }
                RawItem::Message { .. } => {
                    if let Some((mid, thought, prose)) = parsed_map.remove(&pos) {
                        if !thought.trim().is_empty() {
                            if !combined_thought.is_empty() {
                                combined_thought.push_str("\n\n");
                            }
                            combined_thought.push_str(thought.trim());
                            for bullet in extract_reasoning_steps(&thought) {
                                timeline_steps.push(WorkStep::Reasoning(bullet));
                            }
                        }
                        let trimmed_prose = prose.trim();
                        if trimmed_prose.is_empty() {
                            continue;
                        }
                        let has_later_tool =
                            last_non_finalizing_tool_pos.is_some_and(|tp| tp > pos);
                        let has_later_msg = last_prose_pos.is_some_and(|mp| mp > pos);
                        let superseded_by_durable = has_durable_final
                            && durable_final_prose_nonempty
                            && durable_final_id != Some(mid.as_str())
                            && (has_later_tool
                                || has_later_msg
                                || completed_msg_id.as_deref() != Some(mid.as_str()));
                        // While a thinking or tool-calling turn is actively streaming,
                        // keep transitional prose inside the live work stream instead of
                        // flashing it as temporary final white body prose and collapsing
                        // the thinking well before the next tool call or reasoning delta.
                        // On turn end (`!is_streaming`), the Final-Answer Invariant below
                        // promotes the last message cleanly to top-level prose.
                        let is_tool_or_thinking_stream = is_streaming
                            && (!combined_thought.trim().is_empty() || !tools.is_empty())
                            && is_transient_pre_tool_narration(trimmed_prose);
                        let is_interim = has_later_tool
                            || has_later_msg
                            || superseded_by_durable
                            || is_tool_or_thinking_stream;
                        if is_interim {
                            interim_narrations.push(trimmed_prose.to_string());
                            timeline_steps
                                .push(WorkStep::InterimNarration(trimmed_prose.to_string()));
                        } else {
                            final_prose = prose;
                        }
                    }
                }
            }
        }

        // If durable assistant message(s) exist, fold any earlier durable assistant rounds
        // as interim narration and guarantee the final durable reply is the turn's prose.
        if durable_msgs.len() > 1 {
            for (_, text) in &durable_msgs[..durable_msgs.len() - 1] {
                let (thought, prose) = split_thinking_blocks_for_turn(text, is_streaming);
                if !thought.trim().is_empty() {
                    if !combined_thought.is_empty() {
                        combined_thought.push_str("\n\n");
                    }
                    combined_thought.push_str(thought.trim());
                    for bullet in extract_reasoning_steps(&thought) {
                        timeline_steps.push(WorkStep::Reasoning(bullet));
                    }
                }
                let t = prose.trim();
                if !t.is_empty() && !interim_narrations.iter().any(|existing| existing == t) {
                    interim_narrations.push(t.to_string());
                    timeline_steps.push(WorkStep::InterimNarration(t.to_string()));
                }
            }
        }
        if let Some((_, durable_text)) = durable_final {
            let (thought, prose) = split_thinking_blocks_for_turn(&durable_text, is_streaming);
            if !thought.trim().is_empty() && !combined_thought.contains(thought.trim()) {
                if !combined_thought.is_empty() {
                    combined_thought.push_str("\n\n");
                }
                combined_thought.push_str(thought.trim());
                for bullet in extract_reasoning_steps(&thought) {
                    timeline_steps.push(WorkStep::Reasoning(bullet));
                }
            }
            if !prose.trim().is_empty() {
                final_prose = prose;
            }
        }

        // Strict Final-Answer Invariant: whenever a user turn has completed (or paused
        // awaiting user input/approval), the last non-empty visible assistant text in
        // that turn MUST render as top-level prose below `TurnWorkSummary` — never
        // trapped inside `interim_narrations` or a collapsed thinking/work drawer.
        if !is_streaming && final_prose.trim().is_empty() {
            if let Some(promoted) = interim_narrations.pop() {
                if let Some(idx) = timeline_steps.iter().rposition(
                    |step| matches!(step, WorkStep::InterimNarration(s) if s == &promoted),
                ) {
                    timeline_steps.remove(idx);
                }
                final_prose = promoted;
            }
        }

        let canonical_turn_id = turn_ids
            .first()
            .cloned()
            .or_else(|| durable_msgs.last().map(|(id, _)| id.clone()))
            .unwrap_or_else(|| fallback_id.clone());

        // Compute cumulative wall-clock duration across all rounds in this user turn.
        let duration_seconds = {
            let mut matched_timing: Option<TurnTiming> = None;
            for tid in &turn_ids {
                if let Some(&t) = turn_timings.get(tid) {
                    matched_timing = Some(match matched_timing {
                        Some(prev) => TurnTiming {
                            started_at_ms: prev.started_at_ms.min(t.started_at_ms),
                            finished_at_ms: match (prev.finished_at_ms, t.finished_at_ms) {
                                (Some(a), Some(b)) => Some(a.max(b)),
                                (Some(a), None) => Some(a),
                                (None, Some(b)) => Some(b),
                                (None, None) => None,
                            },
                        },
                        None => t,
                    });
                }
            }
            if let Some(timing) = matched_timing {
                if is_streaming {
                    timing.elapsed_seconds(now_ms)
                } else {
                    let end = timing.finished_at_ms.unwrap_or(now_ms);
                    (end.saturating_sub(timing.started_at_ms) as f64) / 1000.0
                }
            } else if is_last_slot && subagent_elapsed_fallback_s > 0.0 {
                subagent_elapsed_fallback_s
            } else {
                (tools.len() as f64) * 0.6
            }
        };

        let resolved_cleanly = !is_streaming
            && error.is_none()
            && (has_durable_final || last_round_completed)
            && !final_prose.trim().is_empty();

        let work = TurnWorkSummaryData::from_detailed_parts(
            canonical_turn_id.clone(),
            combined_thought,
            interim_narrations,
            timeline_steps,
            tools,
            duration_seconds,
            if is_streaming {
                TurnOutcome::Streaming
            } else if resolved_cleanly {
                TurnOutcome::Resolved
            } else {
                TurnOutcome::Finished {
                    has_terminal_error: error.is_some(),
                }
            },
        )
        .map(|mut w| {
            w.has_visible_prose = !final_prose.trim().is_empty();
            Box::new(w)
        });

        if work.is_some() || !final_prose.trim().is_empty() || error.is_some() || is_streaming {
            Some(TranscriptItem::AssistantTurn {
                id: format!("turn-{canonical_turn_id}"),
                turn_id: canonical_turn_id,
                work,
                prose: final_prose,
                is_streaming,
                error,
            })
        } else {
            None
        }
    };

    let mut items = Vec::new();
    if !leading_durable.is_empty() {
        if let Some(item) = build_single_assistant_turn(
            "leading".to_string(),
            &leading_durable,
            &[],
            slots.is_empty() && trailing_events.is_empty(),
        ) {
            items.push(item);
        }
    }

    let slot_count = slots.len();
    for (idx, slot) in slots.into_iter().enumerate() {
        items.push(TranscriptItem::UserMessage {
            id: slot.user_id.clone(),
            text: slot.user_text,
            images: slot.images,
        });
        let is_last_slot = idx + 1 == slot_count && trailing_events.is_empty();
        if let Some(item) = build_single_assistant_turn(
            format!("slot-{idx}-{}", slot.user_id),
            &slot.durable_assistant,
            &slot.events,
            is_last_slot,
        ) {
            items.push(item);
        }
    }

    if !trailing_events.is_empty() {
        if let Some(item) =
            build_single_assistant_turn("trailing".to_string(), &[], &trailing_events, true)
        {
            items.push(item);
        }
    }

    // Hard safety invariant: pending approval cards and interactive user
    // questions stay visibly pinned outside drawers on separate variants so a
    // question can never be misrouted into a binary Approve / Deny card.
    for approval in &session.approvals {
        if approval.prompt.is_some() {
            items.push(TranscriptItem::UserQuestionCard {
                id: format!("question-{}", approval.approval_id.as_str()),
                question: Box::new(approval.clone()),
            });
        } else {
            items.push(TranscriptItem::ApprovalCard {
                id: format!("approval-{}", approval.approval_id.as_str()),
                approval: Box::new(approval.clone()),
            });
        }
    }

    items
}
