use super::*;

impl TranscriptView {
    /// O(1) tail-only streaming updater:
    /// - Updates ONLY the active `AssistantWork` (including `timeline_steps`) when thinking advances.
    /// - Updates/splices ONLY the final `AssistantBlock` while streaming inside a block.
    /// - Seals the previous block once and appends a new `AssistantBlock` when a new top-level block opens.
    /// - Prefix blocks remain completely immutable and are NEVER spliced or re-shaped.
    ///
    /// Returns `None` on structural transitions (tool calls, multi-message turn, turn completion,
    /// new `<think>` drawer insertion, or shrinking block count) so callers fall back to full rebuild.
    pub(super) fn patch_streaming_tail(&mut self, cx: &gpui::App) -> Option<bool> {
        if self.list_state.item_count() != self.cached_items.len() || self.cached_items.is_empty() {
            return None;
        }

        // Identify the active tail turn slice in `cached_items`.
        let tail_turn_id = match self.cached_items.last()? {
            TranscriptItem::AssistantBlock {
                turn_id,
                turn_finished,
                ..
            } if !*turn_finished => turn_id.clone(),
            TranscriptItem::AssistantWork { turn_id, work, .. } if work.is_streaming => {
                turn_id.clone()
            }
            TranscriptItem::AssistantFooter {
                turn_id,
                is_streaming: true,
                ..
            } => turn_id.clone(),
            _ => return None,
        };

        let mut turn_start = self.cached_items.len();
        while turn_start > 0 {
            let matches_turn = match &self.cached_items[turn_start - 1] {
                TranscriptItem::AssistantWork { turn_id, .. }
                | TranscriptItem::AssistantReasoningStep { turn_id, .. }
                | TranscriptItem::AssistantBlock { turn_id, .. }
                | TranscriptItem::AssistantFooter { turn_id, .. } => turn_id == &tail_turn_id,
                _ => false,
            };
            if matches_turn {
                turn_start -= 1;
            } else {
                break;
            }
        }

        let mut work_idx: Option<usize> = None;
        let mut reasoning_indices: Vec<usize> = Vec::new();
        let mut block_indices: Vec<usize> = Vec::new();
        let mut footer_idx: Option<usize> = None;
        for (idx, item) in self.cached_items.iter().enumerate().skip(turn_start) {
            match item {
                TranscriptItem::AssistantWork { .. } => work_idx = Some(idx),
                TranscriptItem::AssistantReasoningStep { .. } => reasoning_indices.push(idx),
                TranscriptItem::AssistantBlock { .. } => block_indices.push(idx),
                TranscriptItem::AssistantFooter { .. } => footer_idx = Some(idx),
                _ => return None,
            }
        }

        let patched = self.bridge.read_with(cx, |b, _| {
            let session = b.active_session()?;
            // Bail out if turn is no longer running.
            let still_running = session.active_request_id.is_some()
                || matches!(
                    session.state.as_ref().map(|s| s.state),
                    Some(
                        skarn_protocol::AgentPhase::Thinking
                            | skarn_protocol::AgentPhase::RunningTool
                            | skarn_protocol::AgentPhase::AwaitingApproval
                    )
                );
            if !still_running {
                return None;
            }
            // Bail out to full rebuild if the active turn has tools, multiple messages, or completed.
            let mut single_msg_text: Option<&str> = None;
            let mut msg_count = 0usize;
            for entry in &session.timeline {
                match &entry.event {
                    skarn_protocol::AgentTimelineEventDto::ToolCallStarted(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ToolResult(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ChatCompleted(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ChatFailed(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::AgentTurnDone(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::Message(delta)
                        if delta.turn_id.as_str() == tail_turn_id =>
                    {
                        msg_count += 1;
                        if msg_count > 1 {
                            return None;
                        }
                        single_msg_text = Some(delta.text.as_str());
                    }
                    _ => {}
                }
            }
            let text = single_msg_text?;
            let (thought, visible) =
                crate::runtime_bridge::split_thinking_blocks_for_turn(text, true);
            let elapsed_s = b
                .active_turn_timings()
                .get(&tail_turn_id)
                .map(|t| t.elapsed_seconds(now_unix_ms()));
            Some((thought, visible.trim().to_string(), elapsed_s))
        })?;

        let (thought, visible, elapsed_s) = patched;
        let is_thinking_turn = !thought.trim().is_empty();
        let hold_narration_in_well = is_thinking_turn
            && (visible.is_empty()
                || crate::runtime_bridge::is_transient_pre_tool_narration(&visible));
        // Keep short transitional pre-tool narration inside the live work state
        // while `is_streaming` is true so it never flashes transient prose before
        // the next tool call / reasoning delta.
        // Multi-block responses (paragraphs, headings, code fences) still stream live.
        let has_visible_prose = !hold_narration_in_well && !visible.is_empty();

        // Transition from no work header to `<think>` reasoning needs a rebuild once.
        if hold_narration_in_well && work_idx.is_none() {
            return None;
        }
        // Transition out of live thinking (`Expanded` / `Collapsed`) into visible prose
        // needs a clean full rebuild once.
        if has_visible_prose && !reasoning_indices.is_empty() {
            return None;
        }
        // Placeholder `Thinking…` footer transitioning to real prose needs a rebuild once.
        if footer_idx.is_some() && has_visible_prose && block_indices.is_empty() {
            return None;
        }
        let live_mode = self
            .live_thinking_modes
            .get(&tail_turn_id)
            .copied()
            .unwrap_or_default();
        let mut any_visual_change = false;
        let mut work_secs_changed = false;

        // 1. Surgically update `AssistantWork` (including `timeline_steps` so live thinking advances!).
        if let Some(wi) = work_idx {
            let mut work_content_changed = false;
            if let Some(TranscriptItem::AssistantWork { work: w, .. }) =
                Rc::make_mut(&mut self.cached_items).get_mut(wi)
            {
                let trimmed_thought = thought.trim();
                let trimmed_narration = if hold_narration_in_well {
                    visible.trim()
                } else {
                    ""
                };
                let thought_changed = !trimmed_thought.is_empty() && w.thought != trimmed_thought;
                let next_narration = (!trimmed_narration.is_empty()).then_some(trimmed_narration);
                let narration_changed = hold_narration_in_well
                    && w.latest_interim_narration.as_deref() != next_narration;
                if thought_changed || narration_changed {
                    if !trimmed_thought.is_empty() {
                        w.thought = trimmed_thought.to_string();
                        w.steps = crate::runtime_bridge::extract_reasoning_steps(&w.thought);
                    }
                    let mut next_timeline: Vec<WorkStep> =
                        w.steps.iter().cloned().map(WorkStep::Reasoning).collect();
                    if let Some(narr) = next_narration {
                        let narr_str = narr.to_string();
                        w.interim_narrations = vec![narr_str.clone()];
                        w.latest_interim_narration = Some(narr_str.clone());
                        next_timeline.push(WorkStep::InterimNarration(narr_str));
                    } else if hold_narration_in_well {
                        w.interim_narrations.clear();
                        w.latest_interim_narration = None;
                    }
                    w.timeline_steps = next_timeline;
                    w.active_tool_label = Some("thinking".to_string());
                    work_content_changed = true;
                }
                if w.has_visible_prose != has_visible_prose {
                    w.has_visible_prose = has_visible_prose;
                    work_content_changed = true;
                }
                if let Some(secs) = elapsed_s {
                    let prev_whole = w.duration_seconds.max(0.0).floor() as u64;
                    let next_whole = secs.max(0.0).floor() as u64;
                    w.duration_seconds = secs.max(0.0);
                    if prev_whole != next_whole {
                        work_secs_changed = true;
                        self.last_timer_whole_secs = Some(next_whole);
                    }
                }
                w.is_streaming = true;
            }
            let in_collapsed_live = !has_visible_prose && live_mode == LiveThinkingMode::Collapsed;
            if work_content_changed && !in_collapsed_live {
                // Single bounded `AssistantWork` card updates in place with zero outer
                // `ListState` row-count mutation, preventing scroll teleporting.
                self.splice_preserving_scroll(wi..wi + 1, 1);
                any_visual_change = true;
            } else if work_secs_changed {
                // Whole-second label tick only — repaint without calling `splice`.
                any_visual_change = true;
            }
        }

        // 2. Surgically update/append `AssistantBlock`s (prefix blocks stay completely immutable!).
        // During an active thinking turn, short transitional text stays inside the work well.
        if hold_narration_in_well {
            return Some(any_visual_change);
        }
        let raw_blocks = if visible.is_empty() {
            Vec::new()
        } else {
            split_top_level_blocks(&visible)
        };
        let prev_block_count = block_indices.len();

        if raw_blocks.len() < prev_block_count {
            return None;
        }

        if raw_blocks.is_empty() {
            return Some(any_visual_change);
        }

        let has_work = work_idx.is_some();
        let insert_base = block_indices
            .first()
            .copied()
            .unwrap_or(self.cached_items.len());

        if raw_blocks.len() == prev_block_count {
            // Common case: tokens appended to the single active tail block.
            let tail_pos = prev_block_count - 1;
            let tail_idx = block_indices[tail_pos];
            let last_raw = raw_blocks[tail_pos];
            let last_unclosed = unclosed_code_fence_marker(last_raw).is_some();
            let mut changed = false;
            if let Some(TranscriptItem::AssistantBlock {
                raw_markdown,
                is_unclosed_fence,
                is_streaming_tail,
                ..
            }) = Rc::make_mut(&mut self.cached_items).get_mut(tail_idx)
            {
                if raw_markdown != last_raw
                    || *is_unclosed_fence != last_unclosed
                    || !*is_streaming_tail
                {
                    *raw_markdown = last_raw.to_string();
                    *is_unclosed_fence = last_unclosed;
                    *is_streaming_tail = true;
                    changed = true;
                }
            }
            if changed {
                self.splice_preserving_scroll(tail_idx..tail_idx + 1, 1);
                any_visual_change = true;
            }
        } else {
            // New top-level block(s) started: seal the previous tail block once, then append new block(s).
            if prev_block_count > 0 {
                let prev_pos = prev_block_count - 1;
                let prev_idx = block_indices[prev_pos];
                let prev_raw = raw_blocks[prev_pos];
                let mut sealed_changed = false;
                if let Some(TranscriptItem::AssistantBlock {
                    raw_markdown,
                    is_unclosed_fence,
                    is_streaming_tail,
                    ..
                }) = Rc::make_mut(&mut self.cached_items).get_mut(prev_idx)
                {
                    if raw_markdown != prev_raw || *is_unclosed_fence || *is_streaming_tail {
                        *raw_markdown = prev_raw.to_string();
                        *is_unclosed_fence = false;
                        *is_streaming_tail = false;
                        sealed_changed = true;
                    }
                }
                if sealed_changed {
                    self.splice_preserving_scroll(prev_idx..prev_idx + 1, 1);
                }
            }

            let insert_idx = insert_base + prev_block_count;
            let new_count = raw_blocks.len();
            let added = new_count - prev_block_count;
            let mut new_items = Vec::with_capacity(added);
            for (offset, raw) in raw_blocks[prev_block_count..].iter().enumerate() {
                let bi = prev_block_count + offset;
                let is_last = bi + 1 == new_count;
                let is_unclosed_fence = is_last && unclosed_code_fence_marker(raw).is_some();
                let block_id = format!("turn-{tail_turn_id}-b{bi}");
                if is_last && !self.motion_reduce && self.seen_block_ids.insert(block_id.clone()) {
                    self.block_entrance_ages.insert(block_id.clone(), 0.0);
                }
                new_items.push(TranscriptItem::AssistantBlock {
                    id: block_id,
                    turn_id: tail_turn_id.clone(),
                    block_index: bi,
                    raw_markdown: (*raw).to_string(),
                    is_unclosed_fence,
                    is_streaming_tail: is_last,
                    is_first_in_turn: bi == 0 && !has_work,
                    turn_finished: false,
                });
            }
            Rc::make_mut(&mut self.cached_items).splice(insert_idx..insert_idx, new_items);
            self.splice_preserving_scroll(insert_idx..insert_idx, added);
            self.last_item_count = self.cached_items.len();
            any_visual_change = true;
        }

        Some(any_visual_change)
    }
}
