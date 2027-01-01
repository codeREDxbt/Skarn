use super::*;

impl TranscriptView {
    pub(super) fn current_items(
        &self,
        cx: &gpui::App,
    ) -> (
        Option<SessionId>,
        TranscriptViewMode,
        Rc<Vec<TranscriptItem>>,
    ) {
        let mode = self.bridge.read(cx).view_mode;
        (
            self.last_session_id.clone(),
            mode,
            Rc::clone(&self.cached_items),
        )
    }

    fn flatten_turn_items(
        &self,
        raw_items: Vec<TranscriptItem>,
        mode: TranscriptViewMode,
    ) -> Vec<TranscriptItem> {
        let mut flat = Vec::with_capacity(raw_items.len() * 2);
        for item in raw_items {
            match item {
                TranscriptItem::AssistantTurn {
                    id,
                    turn_id,
                    work,
                    prose,
                    is_streaming,
                    error,
                } => {
                    let has_work = work.is_some();
                    let is_expanded = self.expanded_turns.contains(&turn_id);
                    let show_flat_reasoning = match work.as_deref() {
                        Some(w) if !w.steps.is_empty() => {
                            let is_live_thinking = w.is_streaming
                                && !w.has_visible_prose
                                && !w.thought.trim().is_empty();
                            if is_live_thinking {
                                // Live thinking stays inside a single bounded card in `AssistantWork`
                                // (never exploded into hundreds of outer `ListState` rows).
                                false
                            } else {
                                is_expanded
                                    || matches!(
                                        mode,
                                        TranscriptViewMode::Thinking | TranscriptViewMode::Verbose
                                    )
                            }
                        }
                        _ => false,
                    };

                    if let Some(w) = &work {
                        flat.push(TranscriptItem::AssistantWork {
                            id: format!("{id}-work"),
                            turn_id: turn_id.clone(),
                            work: w.clone(),
                        });
                        if show_flat_reasoning {
                            for (si, step) in w.steps.iter().enumerate() {
                                flat.push(TranscriptItem::AssistantReasoningStep {
                                    id: format!("{id}-reason-{si}"),
                                    turn_id: turn_id.clone(),
                                    step_index: si,
                                    text: step.clone(),
                                });
                            }
                        }
                    }

                    let trimmed_prose = prose.trim();
                    let raw_blocks = if trimmed_prose.is_empty() {
                        Vec::new()
                    } else {
                        split_top_level_blocks(trimmed_prose)
                    };
                    let block_count = raw_blocks.len();
                    for (bi, raw) in raw_blocks.into_iter().enumerate() {
                        let is_last = bi + 1 == block_count;
                        let is_unclosed_fence =
                            is_last && unclosed_code_fence_marker(raw).is_some();
                        flat.push(TranscriptItem::AssistantBlock {
                            id: format!("{id}-b{bi}"),
                            turn_id: turn_id.clone(),
                            block_index: bi,
                            raw_markdown: raw.to_string(),
                            is_unclosed_fence,
                            is_streaming_tail: is_streaming && is_last,
                            is_first_in_turn: bi == 0 && !has_work,
                            turn_finished: !is_streaming,
                        });
                    }

                    let has_file_changes =
                        work.as_deref().is_some_and(|w| !w.file_changes.is_empty());
                    let has_plan = !is_streaming
                        && !trimmed_prose.is_empty()
                        && extract_structured_plan(&id, trimmed_prose).is_some();
                    let needs_footer = if is_streaming {
                        error.is_some() || (block_count == 0 && !has_work)
                    } else {
                        !trimmed_prose.is_empty() || has_file_changes || has_plan || error.is_some()
                    };
                    if needs_footer {
                        flat.push(TranscriptItem::AssistantFooter {
                            id: format!("{id}-footer"),
                            turn_id,
                            full_prose: Arc::from(trimmed_prose),
                            work: has_file_changes.then_some(work).flatten(),
                            is_streaming,
                            error,
                            has_work,
                        });
                    }
                }
                other => flat.push(other),
            }
        }
        flat
    }

    pub(super) fn rebuild_cached_items(
        &mut self,
        cx: &gpui::App,
    ) -> (Option<SessionId>, Vec<TranscriptItem>) {
        let (sid, mode, raw) = self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let mode = b.view_mode;
            let timings = b.active_turn_timings();
            let now = now_unix_ms();
            let items = b
                .active_session()
                .map(|session| build_transcript_items_with_timings(session, &timings, now))
                .unwrap_or_default();
            (sid, mode, items)
        });
        (sid, self.flatten_turn_items(raw, mode))
    }

    /// Returns `true` when `TranscriptView` should schedule a repaint (`cx.notify()`).
    pub(super) fn sync_list_state(&mut self, force_rebuild: bool, cx: &gpui::App) -> bool {
        let (sid, epoch, delta_seq, delta_sid) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_session_id.clone(),
                b.transcript_epoch,
                b.streaming_delta_seq,
                b.last_delta_only_session_id.clone(),
            )
        });

        let session_changed = sid != self.last_session_id;
        let can_fast_patch = !force_rebuild
            && !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq != self.last_delta_seq
            && delta_sid == sid
            && !self.cached_items.is_empty();

        if can_fast_patch {
            if let Some(changed) = self.patch_streaming_tail(cx) {
                self.last_delta_seq = delta_seq;
                return changed;
            }
        }

        // Only rebuild the full transcript list when session/epoch/mode changed (never on pure timer ticks).
        if !force_rebuild
            && !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq == self.last_delta_seq
            && self.last_transcript_epoch != u64::MAX
        {
            // Update `Working · Xs` elapsed time in place on whole-second changes only;
            // CommitMono `tabular-nums` never changes row height, so do NOT call `list_state.splice`.
            let mut timer_changed = false;
            let streaming_work_pos = self.cached_items.iter().rposition(|it| {
                matches!(
                    it,
                    TranscriptItem::AssistantWork { work, .. } if work.is_streaming
                )
            });
            if let Some(wi) = streaming_work_pos {
                let (turn_id, prev_whole) = match &self.cached_items[wi] {
                    TranscriptItem::AssistantWork { turn_id, work, .. } => (
                        turn_id.clone(),
                        work.duration_seconds.max(0.0).floor() as u64,
                    ),
                    _ => unreachable!(),
                };
                let elapsed_opt = self.bridge.read_with(cx, |b, _| {
                    b.active_turn_timings()
                        .get(&turn_id)
                        .map(|t| t.elapsed_seconds(now_unix_ms()))
                });
                if let Some(secs) = elapsed_opt {
                    let next_whole = secs.max(0.0).floor() as u64;
                    if prev_whole != next_whole {
                        if let Some(TranscriptItem::AssistantWork { work: w, .. }) =
                            Rc::make_mut(&mut self.cached_items).get_mut(wi)
                        {
                            w.duration_seconds = secs.max(0.0);
                        }
                        self.last_timer_whole_secs = Some(next_whole);
                        timer_changed = true;
                    }
                }
            }
            return timer_changed;
        }

        let (_, items) = self.rebuild_cached_items(cx);
        let new_count = items.len();
        let prev_user_count = self
            .cached_items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();
        let next_user_count = items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();

        // Find the first index that changed so prefix items remain untouched when possible.
        let common_prefix = self
            .cached_items
            .iter()
            .zip(items.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let old_len = self.cached_items.len();

        self.cached_items = Rc::new(items);
        self.last_transcript_epoch = epoch;
        self.last_delta_seq = delta_seq;

        if session_changed {
            self.last_scrollbar_state.set((0.0, 0.0));
            self.selection = None;
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            self.active_tail_block_id = None;
            self.tail_pacer.flush(0);
            self.active_thinking_turn_id = None;
            self.thinking_pacer.flush(0);
            self.block_entrance_ages.clear();
            self.seen_block_ids.clear();
            // Seed historic/settled block ids so switching sessions never animates prior blocks.
            for it in self.cached_items.iter() {
                if let TranscriptItem::AssistantBlock { id, .. } = it {
                    self.seen_block_ids.insert(id.clone());
                }
            }
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            self.wheel_pending_tail_reengage = false;
            self.tool_group_springs.clear();
            self.expanded_user_prompts.clear();
            self.copied_key = None;
            self._copy_reset_task = Task::ready(());
            self.status_sweep_phase = 0.0;
            self.status_sweep_active = false;
            self.launch_phase_secs = 0.0;
            self.launch_anim_active = false;
            self.list_state.reset(new_count);
            self.list_state.set_follow_mode(FollowMode::Tail);
            self.last_session_id = sid;
            self.last_item_count = new_count;
            self.last_timer_whole_secs = None;
            self.live_follow = true;
            return true;
        }

        if next_user_count > prev_user_count {
            self.live_follow = true;
            self.list_state.set_follow_mode(FollowMode::Tail);
        }

        if force_rebuild {
            self.selection = None;
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            let prev_offset = self.list_state.logical_scroll_top();
            self.list_state.reset(new_count);
            if self.live_follow {
                self.list_state.set_follow_mode(FollowMode::Tail);
            } else {
                self.list_state.scroll_to(prev_offset);
            }
            self.last_item_count = new_count;
            return true;
        }

        if common_prefix == old_len && old_len == new_count {
            return false;
        }

        if old_len == 0 || new_count == 0 {
            self.list_state.reset(new_count);
            if self.live_follow && new_count > 0 {
                self.list_state.set_follow_mode(FollowMode::Tail);
            }
        } else {
            self.splice_preserving_scroll(common_prefix..old_len, new_count - common_prefix);
        }
        self.last_item_count = new_count;
        true
    }
}
