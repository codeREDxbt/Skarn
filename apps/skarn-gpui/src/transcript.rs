//! Studio v3 Virtualized Scrollable Transcript (`gpui::list` + flush right scrollbar).
//!
//! Renders:
//! - User prompts and rich GFM Markdown assistant responses (headings, bold/italic/strike,
//!   inline `CommitMono` code pills, blockquotes, lists, task lists, GFM tables,
//!   and syntax-highlighted fenced code blocks with 1-click Copy)
//! - Message-level **Copy response** action on hover for assistant turns
//! - Collapsed `TurnWorkSummary` row respecting `Normal` / `Thinking` / `Verbose` / `Summary`
//! - Inline Approval Cards visibly outside collapsed drawers (`Approve` / `Deny`)
//! - First-run onboarding `StudioCallout` when zero providers are configured

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    actions, div, img, list, prelude::*, px, AnyElement, App, ClipboardItem, Context, Entity,
    FocusHandle, FontWeight, KeyBinding, ListAlignment, ListState, MouseButton, ObjectFit, Render,
    SharedString, Task, Window,
};
use skarn_protocol::{
    ApprovalNeededDto, DecisionDto, DecisionPromptDto, MessageImageAttachmentDto, RiskLevelDto,
    SessionId, SubagentPolicyDto, SubagentTerminalStatus,
};

use crate::image_attachments::{format_byte_size, preview_from_message_dto};
use crate::image_preview_window::{open_image_preview_window, PreviewImageData};
use crate::markdown::{
    render_cached_markdown_blocks, MarkdownBlockCache, MarkdownRenderOptions, OpenFileChipCallback,
    ResolveFileChipCallback, RunCodeCallback, ToggleWrapCallback,
};
use crate::question_card::{render_answered_receipt, QuestionCardView};
use crate::runtime_bridge::{
    build_transcript_items_with_timings, extract_structured_plan,
    extract_subagent_id_from_tool_result, leaf_filename, now_unix_ms, parse_spawn_subagent_args,
    ComposerWorkMode, FilePreviewMode, PlanCardData, RuntimeBridge, SettingsTab, SubagentCardState,
    ToolWorkItem, TranscriptItem, TranscriptViewMode, TurnWorkSummaryData, WorkStep,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, ContextMenuEntry, ContextMenuItem, StudioButton,
    StudioCallout, StudioContextMenu, StudioIcon, StudioTextInput,
};

actions!(transcript_search, [SearchPrev, SearchNext, SearchClose]);

pub fn register_transcript_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("shift-enter", SearchPrev, Some("TranscriptSearch")),
        KeyBinding::new("enter", SearchNext, Some("TranscriptSearch")),
        KeyBinding::new("escape", SearchClose, Some("TranscriptSearch")),
    ]);
}

pub type SearchDismissCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Collect ordered indices of transcript items matching `query` (case-insensitive substring).
pub fn find_transcript_matches(items: &[TranscriptItem], query: &str) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let matched = match item {
            TranscriptItem::UserMessage { text, .. } => text.to_ascii_lowercase().contains(&q),
            TranscriptItem::AssistantTurn {
                prose, work, error, ..
            } => {
                prose.to_ascii_lowercase().contains(&q)
                    || error
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(&q))
                    || work.as_deref().is_some_and(|w| {
                        w.thought.to_ascii_lowercase().contains(&q)
                            || w.tools.iter().any(|t| {
                                t.tool_name.to_ascii_lowercase().contains(&q)
                                    || t.target_hint().to_ascii_lowercase().contains(&q)
                                    || t.result_summary
                                        .as_deref()
                                        .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                            })
                    })
            }
            TranscriptItem::ApprovalCard { approval, .. } => {
                approval.tool_name.to_ascii_lowercase().contains(&q)
                    || approval.path_or_command.to_ascii_lowercase().contains(&q)
                    || approval.plan.as_ref().is_some_and(|p| {
                        p.summary
                            .as_deref()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                            || p.steps.iter().any(|s| s.to_ascii_lowercase().contains(&q))
                    })
            }
            TranscriptItem::UserQuestionCard { question, .. } => {
                question.path_or_command.to_ascii_lowercase().contains(&q)
                    || question.prompt.as_ref().is_some_and(|p| match p {
                        DecisionPromptDto::Question {
                            header,
                            question: prompt_text,
                            options,
                            ..
                        } => {
                            header
                                .as_deref()
                                .is_some_and(|h| h.to_ascii_lowercase().contains(&q))
                                || prompt_text.to_ascii_lowercase().contains(&q)
                                || options
                                    .iter()
                                    .any(|o| o.label.to_ascii_lowercase().contains(&q))
                        }
                    })
            }
        };
        if matched {
            hits.push(idx);
        }
    }
    hits
}

pub struct TranscriptView {
    bridge: Entity<RuntimeBridge>,
    in_editor: bool,
    list_state: ListState,
    last_session_id: Option<SessionId>,
    last_transcript_epoch: u64,
    last_delta_seq: u64,
    cached_items: Vec<TranscriptItem>,
    last_item_count: usize,
    last_tail_fingerprint: usize,
    live_follow: bool,
    md_cache: MarkdownBlockCache,
    wrapped_code_blocks: HashSet<String>,
    expanded_turns: HashSet<String>,
    thinking_scroll_handles: HashMap<String, gpui::ScrollHandle>,
    thinking_auto_follow: HashMap<String, bool>,
    #[cfg(test)]
    splice_count: usize,
    image_cache: HashMap<String, PreviewImageData>,
    copied_key: Option<String>,
    question_cards: HashMap<String, Entity<QuestionCardView>>,
    search_open: bool,
    search_query: String,
    search_matches: Vec<usize>,
    search_active: usize,
    search_input: Entity<StudioTextInput>,
    search_focus_handle: FocusHandle,
    on_search_dismiss: Option<SearchDismissCallback>,
    context_menu: Option<Entity<StudioContextMenu>>,
    _copy_reset_task: Task<()>,
}

impl TranscriptView {
    #[cfg(test)]
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, false, None, cx)
    }

    pub fn new_with_options(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_search_dismiss: Option<SearchDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(bridge, in_editor, on_search_dismiss, cx)
    }

    fn new_inner(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_search_dismiss: Option<SearchDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let weak_self = cx.entity().downgrade();
        let search_input = cx.new(|cx| {
            StudioTextInput::new("transcript-search-input", "Search transcript…", t, cx)
                .with_compact(true)
                .on_change({
                    let weak = weak_self.clone();
                    move |val, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.set_search_query(val.to_string(), cx);
                        });
                    }
                })
                .on_submit({
                    let weak = weak_self.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.next_search_match(cx);
                        });
                    }
                })
                .on_cancel({
                    let weak = weak_self.clone();
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.close_search(window, cx);
                        });
                    }
                })
        });

        cx.observe(&bridge, |this, b, cx| {
            let t = b.read(cx).theme();
            this.search_input.update(cx, |inp, cx| inp.set_theme(t, cx));
            this.sync_list_state(cx);
            if this.search_open {
                this.recompute_search_matches(cx);
            }
            cx.notify();
        })
        .detach();

        let mut view = Self {
            bridge,
            in_editor,
            list_state: ListState::new(0, ListAlignment::Bottom, px(400.0)),
            last_session_id: None,
            last_transcript_epoch: u64::MAX,
            last_delta_seq: u64::MAX,
            cached_items: Vec::new(),
            last_item_count: 0,
            last_tail_fingerprint: 0,
            live_follow: true,
            md_cache: MarkdownBlockCache::new(),
            wrapped_code_blocks: HashSet::new(),
            expanded_turns: HashSet::new(),
            thinking_scroll_handles: HashMap::new(),
            thinking_auto_follow: HashMap::new(),
            #[cfg(test)]
            splice_count: 0,
            image_cache: HashMap::new(),
            copied_key: None,
            question_cards: HashMap::new(),
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_active: 0,
            search_input,
            search_focus_handle: cx.focus_handle(),
            on_search_dismiss,
            context_menu: None,
            _copy_reset_task: Task::ready(()),
        };
        view.sync_list_state(cx);
        view
    }

    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    pub fn search_status(&self) -> (usize, usize) {
        if self.search_matches.is_empty() {
            (0, 0)
        } else {
            (self.search_active + 1, self.search_matches.len())
        }
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        self.recompute_search_matches(cx);
        self.search_input
            .update(cx, |inp, cx| inp.select_all_and_focus(window, cx));
        cx.notify();
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_open {
            return;
        }
        self.search_open = false;
        self.search_matches.clear();
        self.search_active = 0;
        if let Some(cb) = &self.on_search_dismiss {
            cb(window, cx);
        }
        cx.notify();
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_query = query.clone();
        self.search_active = 0;
        self.search_input.update(cx, |inp, cx| {
            if inp.value() != query {
                inp.set_value(query, cx);
            }
        });
        self.recompute_search_matches(cx);
        if let Some(&item_ix) = self.search_matches.first() {
            self.list_state.scroll_to_reveal_item(item_ix);
        }
        cx.notify();
    }

    fn recompute_search_matches(&mut self, cx: &gpui::App) {
        let (_, items) = self.rebuild_cached_items(cx);
        self.search_matches = find_transcript_matches(&items, &self.search_query);
        if self.search_active >= self.search_matches.len() {
            self.search_active = 0;
        }
    }

    pub fn next_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = (self.search_active + 1) % self.search_matches.len();
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    pub fn prev_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = if self.search_active == 0 {
            self.search_matches.len() - 1
        } else {
            self.search_active - 1
        };
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    fn on_search_prev(&mut self, _: &SearchPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.prev_search_match(cx);
    }

    fn on_search_next(&mut self, _: &SearchNext, _: &mut Window, cx: &mut Context<Self>) {
        self.next_search_match(cx);
    }

    fn on_search_close(&mut self, _: &SearchClose, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
    }

    fn theme(&self, cx: &gpui::App) -> StudioTheme {
        self.bridge.read(cx).theme()
    }

    fn show_context_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        entries: Vec<ContextMenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = self.bridge.read(cx).theme();
        let this = cx.entity().clone();
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                position,
                entries,
                None,
                move |_, cx| {
                    this.update(cx, |v, cx| {
                        v.context_menu = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        self.context_menu = Some(menu);
        cx.notify();
    }

    fn copy_with_feedback(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_key = Some(key.clone());
        cx.notify();
        self._copy_reset_task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(2)).await;
            let _ = this.update(cx, |view, cx| {
                if view.copied_key.as_deref() == Some(key.as_str()) {
                    view.copied_key = None;
                    cx.notify();
                }
            });
        });
    }

    fn current_items(
        &self,
        cx: &gpui::App,
    ) -> (Option<SessionId>, TranscriptViewMode, Vec<TranscriptItem>) {
        let mode = self.bridge.read(cx).view_mode;
        (
            self.last_session_id.clone(),
            mode,
            self.cached_items.clone(),
        )
    }

    fn rebuild_cached_items(&mut self, cx: &gpui::App) -> (Option<SessionId>, Vec<TranscriptItem>) {
        self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let timings = b.active_turn_timings();
            let now = now_unix_ms();
            let items = b
                .active_session()
                .map(|session| build_transcript_items_with_timings(session, &timings, now))
                .unwrap_or_default();
            (sid, items)
        })
    }

    /// Fast-path streaming tail updater: updates ONLY the active single-message streaming
    /// assistant turn in place; returns `false` on any structural transition so callers fall
    /// back immediately to a full rebuild + `list_state` sync.
    fn patch_streaming_tail(&mut self, cx: &gpui::App) -> bool {
        if self.list_state.item_count() != self.cached_items.len() {
            return false;
        }
        let Some(last) = self.cached_items.last_mut() else {
            return false;
        };
        let TranscriptItem::AssistantTurn {
            turn_id,
            prose,
            work,
            is_streaming,
            ..
        } = last
        else {
            return false;
        };
        if !*is_streaming {
            return false;
        }
        let target_turn_id = turn_id.clone();
        let has_work = work.is_some();
        let patched = self.bridge.read_with(cx, |b, _| {
            let session = b.active_session()?;
            // Bail out to full rebuild if the active turn has tools or multiple messages.
            let mut single_msg_text: Option<&str> = None;
            let mut msg_count = 0usize;
            for entry in &session.timeline {
                match &entry.event {
                    skarn_protocol::AgentTimelineEventDto::ToolCallStarted(ev)
                        if ev.turn_id.as_str() == target_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ToolResult(ev)
                        if ev.turn_id.as_str() == target_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::Message(delta)
                        if delta.turn_id.as_str() == target_turn_id =>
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
                .get(&target_turn_id)
                .map(|t| t.elapsed_seconds(now_unix_ms()));
            Some((thought, visible.trim().to_string(), elapsed_s))
        });
        let Some((thought, visible, elapsed_s)) = patched else {
            return false;
        };
        // Transition from no work drawer to a `<think>` reasoning drawer needs full rebuild.
        if !thought.trim().is_empty() && !has_work {
            return false;
        }
        *prose = visible.clone();
        *is_streaming = true;
        if let Some(w) = work.as_deref_mut() {
            if !thought.trim().is_empty() {
                w.thought = thought.trim().to_string();
                w.steps = crate::runtime_bridge::extract_reasoning_steps(&w.thought);
            }
            if let Some(secs) = elapsed_s {
                w.duration_seconds = secs.max(0.0);
            }
            w.has_visible_prose = !visible.trim().is_empty();
            w.is_streaming = true;
        }
        true
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.live_follow = true;
        let count = self.cached_items.len();
        if count > 0 {
            self.list_state.scroll_to_reveal_item(count - 1);
        }
        cx.notify();
    }

    fn distance_from_bottom(&self) -> f32 {
        let max_y = f32::from(self.list_state.max_offset_for_scrollbar().y).max(0.0);
        let cur_y = f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y).max(0.0);
        (max_y - cur_y).max(0.0)
    }

    fn get_or_decode_image(&mut self, dto: &MessageImageAttachmentDto) -> Option<PreviewImageData> {
        if let Some(cached) = self.image_cache.get(&dto.id) {
            return Some(cached.clone());
        }
        let decoded = preview_from_message_dto(dto).ok()?;
        // Bound cache softly if an unusually huge session loads hundreds of images.
        if self.image_cache.len() >= 128 {
            if let Some(first_key) = self.image_cache.keys().next().cloned() {
                self.image_cache.remove(&first_key);
            }
        }
        self.image_cache.insert(dto.id.clone(), decoded.clone());
        Some(decoded)
    }

    fn render_user_images(
        &mut self,
        images: &[MessageImageAttachmentDto],
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if images.is_empty() {
            return None;
        }
        let mut decoded_items = Vec::with_capacity(images.len());
        for dto in images {
            if let Some(preview) = self.get_or_decode_image(dto) {
                decoded_items.push(preview);
            }
        }
        if decoded_items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap(px(6.0))
                .children(decoded_items.into_iter().map(|preview| {
                    let id = preview.id.clone();
                    let click_data = preview.clone();
                    let popout_data = preview.clone();
                    let meta_lbl = format!(
                        "{}×{} · {}",
                        preview.width,
                        preview.height,
                        format_byte_size(preview.byte_size)
                    );
                    let group_name = SharedString::from(format!("tx-img-{id}"));

                    div()
                        .group(group_name.clone())
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(2.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("tx-thumb-{id}")))
                                .relative()
                                .w(px(88.0))
                                .h(px(66.0))
                                .rounded(px(RADIUS_SM))
                                .bg(t.well)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.border_color(t.pyrite))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let data = click_data.clone();
                                    this.bridge.update(cx, |b, cx| b.open_lightbox(data, cx));
                                }))
                                .child(
                                    img(preview.render_image.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tx-popout-{id}")))
                                        .opacity(0.0)
                                        .group_hover(group_name, |s| s.opacity(1.0))
                                        .absolute()
                                        .top(px(3.0))
                                        .right(px(3.0))
                                        .w(px(18.0))
                                        .h(px(18.0))
                                        .rounded(px(RADIUS_1))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let bridge = this.bridge.clone();
                                            let data = popout_data.clone();
                                            open_image_preview_window(data, bridge, cx);
                                        }))
                                        .child(icon(StudioIcon::PopOut, 10.0, t.ink_bright)),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(9.5))
                                .text_color(t.ink_muted)
                                .child(meta_lbl),
                        )
                }))
                .into_any_element(),
        )
    }

    /// Hash structural/content state of the tail item EXCLUDING live elapsed duration so
    /// timer-only ticks repaint the `tabular-nums` clock in place without calling `splice`.
    fn tail_fingerprint(items: &[TranscriptItem]) -> usize {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        items.len().hash(&mut hasher);
        match items.last() {
            Some(TranscriptItem::AssistantTurn {
                id,
                prose,
                work,
                is_streaming,
                error,
                ..
            }) => {
                0u8.hash(&mut hasher);
                id.hash(&mut hasher);
                prose.hash(&mut hasher);
                is_streaming.hash(&mut hasher);
                error.hash(&mut hasher);
                if let Some(w) = work.as_deref() {
                    true.hash(&mut hasher);
                    w.thought.hash(&mut hasher);
                    w.tools.len().hash(&mut hasher);
                    w.interim_narrations.len().hash(&mut hasher);
                    w.unresolved_issues.hash(&mut hasher);
                    w.recovered_issues.hash(&mut hasher);
                    w.has_visible_prose.hash(&mut hasher);
                    w.active_tool_label.hash(&mut hasher);
                } else {
                    false.hash(&mut hasher);
                }
            }
            Some(TranscriptItem::UserMessage { id, text, images }) => {
                1u8.hash(&mut hasher);
                id.hash(&mut hasher);
                text.hash(&mut hasher);
                images.len().hash(&mut hasher);
            }
            Some(TranscriptItem::ApprovalCard { approval, .. }) => {
                2u8.hash(&mut hasher);
                approval.approval_id.as_str().hash(&mut hasher);
            }
            Some(TranscriptItem::UserQuestionCard { question, .. }) => {
                3u8.hash(&mut hasher);
                question.approval_id.as_str().hash(&mut hasher);
            }
            None => {
                4u8.hash(&mut hasher);
            }
        }
        hasher.finish() as usize
    }

    fn splice_preserving_scroll(&mut self, range: std::ops::Range<usize>, count: usize) {
        #[cfg(test)]
        {
            self.splice_count += 1;
        }
        if self.live_follow {
            self.list_state.splice(range, count);
            if !self.cached_items.is_empty() {
                self.list_state
                    .scroll_to_reveal_item(self.cached_items.len() - 1);
            }
        } else {
            let prev_offset = self.list_state.logical_scroll_top();
            self.list_state.splice(range, count);
            self.list_state.scroll_to(prev_offset);
        }
    }

    fn sync_list_state(&mut self, cx: &gpui::App) {
        let (sid, epoch, delta_seq, delta_sid) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_session_id.clone(),
                b.transcript_epoch,
                b.streaming_delta_seq,
                b.last_delta_only_session_id.clone(),
            )
        });

        let session_changed = sid != self.last_session_id;
        let can_fast_patch = !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq != self.last_delta_seq
            && delta_sid == sid
            && !self.cached_items.is_empty();

        if can_fast_patch && self.patch_streaming_tail(cx) {
            self.last_delta_seq = delta_seq;
            let new_tail = Self::tail_fingerprint(&self.cached_items);
            if new_tail != self.last_tail_fingerprint {
                let last_idx = self.cached_items.len() - 1;
                self.splice_preserving_scroll(last_idx..last_idx + 1, 1);
                self.last_tail_fingerprint = new_tail;
            }
            return;
        }

        // Only rebuild the full transcript list when session/epoch changed (never on pure delta ticks).
        if !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq == self.last_delta_seq
            && self.last_transcript_epoch != u64::MAX
        {
            // Update `Working · Xs` elapsed time in place; CommitMono `tabular-nums` never changes
            // row height, so do NOT call `list_state.splice` on timer-only ticks.
            if let Some(TranscriptItem::AssistantTurn {
                turn_id,
                work: Some(w),
                is_streaming: true,
                ..
            }) = self.cached_items.last_mut()
            {
                let elapsed_opt = self.bridge.read_with(cx, |b, _| {
                    b.active_turn_timings()
                        .get(turn_id)
                        .map(|t| t.elapsed_seconds(now_unix_ms()))
                });
                if let Some(secs) = elapsed_opt {
                    w.duration_seconds = secs.max(0.0);
                }
            }
            return;
        }

        let (_, items) = self.rebuild_cached_items(cx);
        let new_count = items.len();
        let new_tail = Self::tail_fingerprint(&items);
        let prev_user_count = self
            .cached_items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();
        let next_user_count = items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();
        self.cached_items = items;
        self.last_transcript_epoch = epoch;
        self.last_delta_seq = delta_seq;

        if session_changed {
            self.list_state.reset(new_count);
            self.last_session_id = sid;
            self.last_item_count = new_count;
            self.last_tail_fingerprint = new_tail;
            self.live_follow = true;
            return;
        }

        if next_user_count > prev_user_count {
            self.live_follow = true;
        }

        if new_count != self.last_item_count {
            if new_count > self.last_item_count && self.last_item_count > 0 {
                let tail_start = self.last_item_count - 1;
                self.splice_preserving_scroll(
                    tail_start..self.last_item_count,
                    new_count - tail_start,
                );
            } else {
                self.list_state.reset(new_count);
                if self.live_follow && new_count > 0 {
                    self.list_state.scroll_to_reveal_item(new_count - 1);
                }
            }
            self.last_item_count = new_count;
            self.last_tail_fingerprint = new_tail;
        } else if new_count > 0 && new_tail != self.last_tail_fingerprint {
            let last_idx = new_count - 1;
            self.splice_preserving_scroll(last_idx..new_count, 1);
            self.last_tail_fingerprint = new_tail;
        }
    }

    fn render_tool_row(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if tool.tool_name == "spawn_subagent" {
            return self.render_subagent_chip(tool, t, cx);
        }
        let status_color = if tool.policy_blocked || tool.is_err {
            t.err
        } else if tool.finished {
            t.ok
        } else {
            t.pyrite
        };
        let status_label = if tool.policy_blocked {
            "blocked"
        } else if tool.is_err {
            "error"
        } else if tool.finished {
            "done"
        } else {
            "running"
        };

        div()
            .w_full()
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(RADIUS_SM))
            .bg(t.surface)
            .border_1()
            .border_color(if tool.is_err || tool.policy_blocked {
                t.err.alpha(0.45)
            } else {
                t.grid_minor
            })
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(tool.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .text_color(t.ink_muted)
                                    .child(tool.target_hint()),
                            ),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(status_color)
                            .child(status_label),
                    ),
            )
            .when_some(
                tool.result_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                |el, summary| {
                    let preview = if summary.chars().count() > 240 {
                        let clipped: String = summary.chars().take(240).collect();
                        format!("{clipped}…")
                    } else {
                        summary.to_string()
                    };
                    el.child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.0))
                            .text_color(if tool.is_err { t.err } else { t.ink_secondary })
                            .child(preview),
                    )
                },
            )
            .into_any_element()
    }

    fn render_subagent_chip(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (parsed_mission, parsed_policy) = parse_spawn_subagent_args(&tool.args_summary);
        let live: Option<SubagentCardState> = self
            .bridge
            .read_with(cx, |b, _| b.find_subagent_for_tool(tool).cloned());
        let extracted_id = tool
            .result_summary
            .as_deref()
            .and_then(extract_subagent_id_from_tool_result);

        let mission = live
            .as_ref()
            .map(|s| s.mission.clone())
            .unwrap_or(parsed_mission);
        let policy = live.as_ref().map(|s| s.policy).unwrap_or(parsed_policy);
        let policy_label = match policy {
            SubagentPolicyDto::ReadOnly => "Read-Only",
            SubagentPolicyDto::Full => "Write",
        };

        // Determine honest terminal/live status matching SubagentTerminalStatus.
        let status_opt: Option<SubagentTerminalStatus> = if let Some(state) = live.as_ref() {
            state.status
        } else if tool.is_err || tool.policy_blocked {
            Some(SubagentTerminalStatus::Failed)
        } else if let Some(summary) = tool.result_summary.as_deref() {
            let lower = summary.to_ascii_lowercase();
            if lower.contains("iteration cap") {
                Some(SubagentTerminalStatus::IterationCapReached)
            } else if lower.contains("ended without completing") {
                Some(SubagentTerminalStatus::Failed)
            } else if lower.contains("started in the background") {
                None
            } else if tool.finished {
                Some(SubagentTerminalStatus::Completed)
            } else {
                None
            }
        } else if tool.finished {
            Some(SubagentTerminalStatus::Completed)
        } else {
            None
        };

        let (status_icon, status_label, status_color, status_bg, border_color) = match status_opt {
            None => (
                StudioIcon::Spinner,
                "Running",
                t.pyrite,
                t.faint,
                t.grid_major,
            ),
            Some(SubagentTerminalStatus::Completed) => {
                (StudioIcon::Check, "Done", t.ok, t.ok_well, t.grid_minor)
            }
            Some(SubagentTerminalStatus::IterationCapReached) => (
                StudioIcon::Warning,
                "Cap Reached",
                t.warn,
                t.warn_well,
                t.warn.alpha(0.45),
            ),
            Some(SubagentTerminalStatus::Failed) => (
                StudioIcon::Error,
                "Failed",
                t.err,
                t.err_well,
                t.err.alpha(0.45),
            ),
            Some(SubagentTerminalStatus::Cancelled) => (
                StudioIcon::Minus,
                "Cancelled",
                t.ink_muted,
                t.faint,
                t.grid_minor,
            ),
        };

        let step_ratio = live
            .as_ref()
            .filter(|s| s.step > 0 || s.max_steps > 0)
            .map(SubagentCardState::step_ratio);
        let focus_target = live.as_ref().map(|s| s.id.clone()).or(extracted_id);

        div()
            .id(SharedString::from(format!(
                "subagent-chip-{}",
                tool.call_id
            )))
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(RADIUS_SM))
            .bg(t.surface)
            .border_1()
            .border_color(border_color)
            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = focus_target.clone();
                this.bridge.update(cx, |b, cx| {
                    if let Some(id) = target {
                        b.focus_subagent(&id, cx);
                    } else {
                        b.set_inspector_tab(crate::runtime_bridge::InspectorTab::Agents, cx);
                    }
                });
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(7.0))
                    .min_w_0()
                    .flex_1()
                    .child(icon(StudioIcon::Spark, 12.0, t.pyrite))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(mission),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.faint)
                            .border_1()
                            .border_color(t.grid_minor)
                            .flex_shrink_0()
                            .text_size(px(9.5))
                            .text_color(t.ink_secondary)
                            .child(policy_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .flex_shrink_0()
                    .when_some(step_ratio, |row, ratio| {
                        row.child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .text_color(t.ink_muted)
                                .child(ratio),
                        )
                    })
                    .child(
                        div()
                            .px(px(6.0))
                            .py(px(1.5))
                            .rounded(px(RADIUS_PILL))
                            .bg(status_bg)
                            .flex()
                            .items_center()
                            .gap(px(4.0))
                            .text_size(px(10.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color)
                            .child(icon(status_icon, 10.0, status_color))
                            .child(status_label),
                    ),
            )
            .into_any_element()
    }

    fn render_reasoning_steps(
        &mut self,
        turn_id: &str,
        batch_ix: usize,
        steps: &[String],
        is_streaming: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = format!("{turn_id}-reason-{batch_ix}");
        let scroll_handle = self
            .thinking_scroll_handles
            .entry(key.clone())
            .or_default()
            .clone();
        let auto_follow = *self.thinking_auto_follow.get(&key).unwrap_or(&true);
        if is_streaming && auto_follow {
            scroll_handle.scroll_to_bottom();
        }
        let scroll_key = key.clone();
        let scroll_handle_for_ev = scroll_handle.clone();

        div()
            .id(SharedString::from(format!("thinking-scroll-{key}")))
            .w_full()
            .max_h(px(260.0))
            .overflow_y_scroll()
            .track_scroll(&scroll_handle)
            .on_scroll(
                cx.listener(move |this, ev: &gpui::ScrollEvent, _window, _cx| {
                    let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                    if dy > 2.0 {
                        this.thinking_auto_follow.insert(scroll_key.clone(), false);
                    } else if dy < -2.0 {
                        let max_y = f32::from(scroll_handle_for_ev.max_offset().y).max(0.0);
                        let cur_y = f32::from(-scroll_handle_for_ev.offset().y).max(0.0);
                        if (max_y - cur_y) <= 24.0 {
                            this.thinking_auto_follow.insert(scroll_key.clone(), true);
                        }
                    }
                }),
            )
            .px(px(10.0))
            .py(px(8.0))
            .rounded(px(RADIUS_SM))
            .bg(t.faint)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(4.0))
            .children(steps.iter().map(|step| {
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(t.ink_secondary)
                    .child(div().text_color(t.pyrite).child("•"))
                    .child(div().flex_1().min_w_0().child(step.clone()))
            }))
            .into_any_element()
    }

    fn render_interim_narration(&self, text: &str, t: StudioTheme) -> AnyElement {
        div()
            .w_full()
            .relative()
            .overflow_hidden()
            .rounded(px(RADIUS_SM))
            .bg(t.faint)
            .border_1()
            .border_color(t.grid_minor)
            .pl(px(12.0))
            .pr(px(10.0))
            .py(px(6.0))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(t.pyrite.alpha(0.6)),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .line_height(px(17.0))
                    .text_color(t.ink_secondary)
                    .child(text.to_string()),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chronological_work_steps(
        &mut self,
        turn_id: &str,
        steps: &[WorkStep],
        include_reasoning: bool,
        include_interim: bool,
        include_tools: bool,
        is_streaming: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut reasoning_batch: Vec<String> = Vec::new();
        let mut batch_ix = 0usize;
        let flush_reasoning = |this: &mut Self,
                               batch: &mut Vec<String>,
                               b_ix: &mut usize,
                               out: &mut Vec<AnyElement>,
                               cx: &mut Context<Self>| {
            if !batch.is_empty() {
                if include_reasoning {
                    out.push(this.render_reasoning_steps(
                        turn_id,
                        *b_ix,
                        batch,
                        is_streaming,
                        t,
                        cx,
                    ));
                    *b_ix += 1;
                }
                batch.clear();
            }
        };
        for step in steps {
            match step {
                WorkStep::Reasoning(s) => {
                    reasoning_batch.push(s.clone());
                }
                WorkStep::InterimNarration(text) => {
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if include_interim {
                        out.push(self.render_interim_narration(text, t));
                    }
                }
                WorkStep::Tool(tool) => {
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if include_tools {
                        out.push(self.render_tool_row(tool, t, cx));
                    }
                }
            }
        }
        flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
        out
    }

    fn render_work_summary(
        &mut self,
        work: &TurnWorkSummaryData,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_expanded = self.expanded_turns.contains(&work.turn_id);
        let turn_id = work.turn_id.clone();

        if mode == TranscriptViewMode::Verbose {
            let children = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                true,
                true,
                true,
                work.is_streaming,
                t,
                cx,
            );
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(children)
                .into_any_element();
        }

        if mode == TranscriptViewMode::Thinking {
            let thought_and_interim = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                true,
                true,
                false,
                work.is_streaming,
                t,
                cx,
            );
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .children(thought_and_interim)
                .when(!work.tools.is_empty(), |el| {
                    let label = if work.is_streaming {
                        work.collapsed_label()
                    } else {
                        format!(
                            "Worked for {:.1}s · {} {}",
                            work.duration_seconds,
                            work.calls_count(),
                            if work.calls_count() == 1 {
                                "call"
                            } else {
                                "calls"
                            }
                        )
                    };
                    el.child(self.render_disclosure_drawer(
                        &turn_id,
                        &label,
                        work,
                        is_expanded,
                        false,
                        t,
                        cx,
                    ))
                })
                .into_any_element();
        }

        if mode == TranscriptViewMode::Summary {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!work.modified_files.is_empty(), |el| {
                    el.child(div().flex().flex_wrap().gap(px(6.0)).children(
                        work.modified_files.iter().map(|path| {
                            div()
                                .px(px(8.0))
                                .py(px(3.0))
                                .rounded(px(RADIUS_2))
                                .bg(t.elevated)
                                .border_1()
                                .border_color(t.grid_minor)
                                .font_family(FONT_MONO)
                                .text_size(px(11.0))
                                .text_color(t.ink_primary)
                                .child(path.clone())
                        }),
                    ))
                })
                .child(self.render_disclosure_drawer(
                    &turn_id,
                    &work.summary_toggle_label(),
                    work,
                    is_expanded,
                    true,
                    t,
                    cx,
                ))
                .into_any_element();
        }

        self.render_disclosure_drawer(
            &turn_id,
            &work.collapsed_label(),
            work,
            is_expanded,
            true,
            t,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_disclosure_drawer(
        &mut self,
        turn_id: &str,
        label: &str,
        work: &TurnWorkSummaryData,
        is_expanded: bool,
        include_reasoning: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_id = turn_id.to_string();

        div()
            .w_full()
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(if is_expanded {
                t.grid_major
            } else {
                t.grid_minor
            })
            .bg(t.surface)
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("turn-work-trigger-{turn_id}")))
                    .h(px(30.0))
                    .px(px(10.0))
                    .hover(|s| s.bg(t.faint))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.expanded_turns.contains(&toggle_id) {
                            this.expanded_turns.remove(&toggle_id);
                        } else {
                            this.expanded_turns.insert(toggle_id.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .min_w_0()
                            .flex_1()
                            .child(icon(
                                if is_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                12.0,
                                t.ink_muted,
                            ))
                            .when(work.is_streaming, |el| {
                                el.child(icon(StudioIcon::Spinner, 12.0, t.pyrite))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .font_features(tabular_nums())
                                    .text_size(px(12.0))
                                    .text_color(t.ink_secondary)
                                    .child(label.to_string()),
                            ),
                    )
                    .when(!work.is_streaming && work.unresolved_issues > 0, |el| {
                        el.child(
                            div()
                                .px(px(6.0))
                                .py(px(1.0))
                                .rounded(px(RADIUS_2))
                                .bg(t.err_well)
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .text_color(t.err)
                                .child(format!(
                                    "{} {}",
                                    work.unresolved_issues,
                                    if work.unresolved_issues == 1 {
                                        "issue"
                                    } else {
                                        "issues"
                                    }
                                )),
                        )
                    }),
            )
            .when(is_expanded, |el| {
                let body_items = self.render_chronological_work_steps(
                    turn_id,
                    &work.timeline_steps,
                    include_reasoning,
                    include_reasoning,
                    true,
                    work.is_streaming,
                    t,
                    cx,
                );
                el.child(
                    div()
                        .p(px(8.0))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .children(body_items),
                )
            })
            .into_any_element()
    }

    fn render_plan_card(
        &self,
        plan: &PlanCardData,
        approved: bool,
        approval_payload: Option<ApprovalNeededDto>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stripe = if approved { t.ok } else { t.pyrite };
        let plan_id = plan.id.clone();
        let steps_for_build = plan.steps.clone();
        let deny_approval = approval_payload.clone();

        div()
            .id(SharedString::from(format!("plan-card-{}", plan.id)))
            .relative()
            .w_full()
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if approved {
                t.ok.alpha(0.5)
            } else {
                t.grid_major
            })
            .overflow_hidden()
            .pl(px(14.0))
            .pr(px(12.0))
            .py(px(10.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(stripe),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(7.0))
                            .child(icon(StudioIcon::Shield, 13.0, stripe))
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(plan.title.clone()),
                            )
                            .child(
                                div()
                                    .px(px(5.0))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(if approved { t.ok_well } else { t.tint_accent })
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(9.5))
                                    .text_color(stripe)
                                    .child(if approved {
                                        "APPROVED".to_string()
                                    } else {
                                        format!("{} STEPS", plan.steps.len())
                                    }),
                            ),
                    )
                    .when(!approved, |hdr| {
                        hdr.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .when_some(deny_approval, |actions, payload| {
                                    actions.child(
                                        StudioButton::new(
                                            SharedString::from(format!("plan-revise-{}", plan.id)),
                                            "Revise",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .h(px(24.0))
                                        .px(px(8.0))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.resolve_approval(
                                                        &payload,
                                                        DecisionDto::Deny,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "plan-approve-build-{}",
                                            plan.id
                                        )),
                                        "Approve & Build",
                                        t,
                                        ButtonVariant::Accent,
                                        Some(StudioIcon::Check),
                                        false,
                                    )
                                    .h(px(24.0))
                                    .px(px(9.0))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                if let Some(payload) = &approval_payload {
                                                    b.approved_plan_ids.insert(plan_id.clone());
                                                    b.set_work_mode(ComposerWorkMode::Build, cx);
                                                    b.resolve_approval(
                                                        payload,
                                                        DecisionDto::Approve,
                                                        cx,
                                                    );
                                                } else {
                                                    b.approve_plan_and_build(
                                                        plan_id.clone(),
                                                        steps_for_build.clone(),
                                                        cx,
                                                    );
                                                }
                                            });
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .when_some(plan.summary.clone(), |el, summary| {
                el.child(
                    div()
                        .text_size(px(12.0))
                        .text_color(t.ink_secondary)
                        .child(summary),
                )
            })
            .child(div().flex().flex_col().gap(px(4.0)).children(
                plan.steps.iter().enumerate().map(|(i, step)| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(8.0))
                        .px(px(8.0))
                        .py(px(5.0))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.grid_minor)
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .text_color(if approved { t.ok } else { t.pyrite })
                                .child(format!("{:02}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(12.0))
                                .text_color(t.ink_primary)
                                .child(step.clone()),
                        )
                }),
            ))
            .into_any_element()
    }

    fn render_file_change_strip(
        &self,
        turn_id: &str,
        work: &TurnWorkSummaryData,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = work.file_changes.len();
        let total_add = work.total_additions();
        let total_del = work.total_deletions();
        let in_editor = self.in_editor;

        div()
            .id(SharedString::from(format!("turn-file-changes-{turn_id}")))
            .w_full()
            .px(px(10.0))
            .py(px(7.0))
            .rounded(px(RADIUS_SM))
            .bg(t.surface)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .pr(px(4.0))
                    .child(icon(StudioIcon::Diff, 12.0, t.ink_muted))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(11.0))
                            .text_color(t.ink_secondary)
                            .child(format!(
                                "Edited {count} {}",
                                if count == 1 { "file" } else { "files" }
                            )),
                    )
                    .when(total_add > 0 || total_del > 0, |hdr| {
                        hdr.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(4.0))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(10.5))
                                .child(div().text_color(t.ok).child(format!("+{total_add}")))
                                .child(div().text_color(t.err).child(format!("-{total_del}"))),
                        )
                    }),
            )
            .children(work.file_changes.iter().enumerate().map(|(i, fc)| {
                let target_path = fc.path.clone();
                let target_path_menu = fc.path.clone();
                let leaf = leaf_filename(&fc.path).to_string();
                let add = fc.additions;
                let del = fc.deletions;
                div()
                    .id(SharedString::from(format!("turn-file-pill-{turn_id}-{i}")))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(RADIUS_2))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(t.grid_minor)
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_size(px(10.5))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bridge.update(cx, |b, cx| {
                            b.open_turn_file_diff(&target_path, in_editor, cx);
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let p_prev = target_path_menu.clone();
                            let p_diff = target_path_menu.clone();
                            let p_chat = target_path_menu.clone();
                            let p_copy = target_path_menu.clone();
                            let bridge_prev = this.bridge.clone();
                            let bridge_diff = this.bridge.clone();
                            let bridge_chat = this.bridge.clone();
                            let entries = vec![
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "pill-open-preview",
                                        "Open in Preview",
                                        move |_, cx| {
                                            bridge_prev.update(cx, |b, cx| {
                                                b.open_file_preview(
                                                    &p_prev,
                                                    false,
                                                    FilePreviewMode::Preview,
                                                    cx,
                                                );
                                            });
                                        },
                                    )
                                    .with_icon(StudioIcon::File),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "pill-open-diff",
                                        "Open Diff",
                                        move |_, cx| {
                                            bridge_diff.update(cx, |b, cx| {
                                                if in_editor {
                                                    b.open_git_diff_tab(&p_diff, false, cx);
                                                } else {
                                                    b.open_file_preview(
                                                        &p_diff,
                                                        false,
                                                        FilePreviewMode::Diff,
                                                        cx,
                                                    );
                                                }
                                            });
                                        },
                                    )
                                    .with_icon(StudioIcon::Diff),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "pill-add-chat",
                                        "Add to Chat (@file)",
                                        move |_, cx| {
                                            bridge_chat.update(cx, |b, cx| {
                                                b.queue_composer_mention(
                                                    format!("@{p_chat}"),
                                                    "Added @file mention",
                                                    cx,
                                                );
                                            });
                                        },
                                    )
                                    .with_icon(StudioIcon::Plus),
                                ),
                                ContextMenuEntry::Separator,
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "pill-copy-path",
                                        "Copy Path",
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                p_copy.clone(),
                                            ));
                                        },
                                    )
                                    .with_icon(StudioIcon::Copy),
                                ),
                            ];
                            this.show_context_menu(ev.position, entries, window, cx);
                        }),
                    )
                    .child(div().text_color(t.ink_primary).child(leaf))
                    .when(add > 0 || del > 0, |pill| {
                        pill.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(3.0))
                                .text_size(px(10.0))
                                .child(div().text_color(t.ok).child(format!("+{add}")))
                                .child(div().text_color(t.err).child(format!("-{del}"))),
                        )
                    })
            }))
            .into_any_element()
    }

    fn render_question_card(
        &mut self,
        question_dto: &ApprovalNeededDto,
        step_index: usize,
        step_total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let qid = question_dto.approval_id.as_str().to_string();
        let card = self
            .question_cards
            .entry(qid)
            .or_insert_with(|| {
                let bridge = self.bridge.clone();
                let dto = question_dto.clone();
                cx.new(|cx| QuestionCardView::new(bridge, dto, step_index, step_total, cx))
            })
            .clone();
        card.update(cx, |view, _| view.set_step_position(step_index, step_total));
        card.into_any_element()
    }

    fn render_approval_card(
        &mut self,
        approval: &ApprovalNeededDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if approval.prompt.is_some() {
            return self.render_question_card(approval, 0, 1, cx);
        }
        if let Some(plan) = &approval.plan {
            let card = PlanCardData {
                id: format!("approval-{}", approval.approval_id.as_str()),
                title: "Proposed Plan".into(),
                summary: plan.summary.clone(),
                steps: plan.steps.clone(),
            };
            let approved = self.bridge.read(cx).approved_plan_ids.contains(&card.id);
            return self.render_plan_card(&card, approved, Some(approval.clone()), t, cx);
        }
        let is_high_risk = matches!(
            approval.risk,
            Some(RiskLevelDto::High | RiskLevelDto::Critical)
        );
        let risk_label = match approval.risk {
            Some(RiskLevelDto::Low) => "LOW RISK",
            Some(RiskLevelDto::Medium) => "MEDIUM RISK",
            Some(RiskLevelDto::High) => "HIGH RISK",
            Some(RiskLevelDto::Critical) => "CRITICAL RISK",
            None => "APPROVAL",
        };
        let approve_payload = approval.clone();
        let deny_payload = approval.clone();

        div()
            .w_full()
            .p(px(12.0))
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if is_high_risk { t.err } else { t.warn })
            .flex()
            .flex_col()
            .gap(px(8.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(icon(
                                StudioIcon::Shield,
                                14.0,
                                if is_high_risk { t.err } else { t.warn },
                            ))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(approval.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(if is_high_risk {
                                        t.err_well
                                    } else {
                                        t.warn_well
                                    })
                                    .font_family(FONT_MONO)
                                    .text_size(px(10.0))
                                    .text_color(if is_high_risk { t.err } else { t.warn })
                                    .child(risk_label),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(t.ink_muted)
                            .child("Action required"),
                    ),
            )
            .child(
                div()
                    .px(px(10.0))
                    .py(px(8.0))
                    .rounded(px(RADIUS_SM))
                    .bg(t.well)
                    .border_1()
                    .border_color(t.grid_minor)
                    .font_family(FONT_MONO)
                    .text_size(px(12.0))
                    .text_color(t.ink_primary)
                    .child(approval.path_or_command.clone()),
            )
            .when_some(approval.diff_or_input.clone(), |el, diff| {
                let preview = if diff.chars().count() > 400 {
                    let clipped: String = diff.chars().take(400).collect();
                    format!("{clipped}\n…")
                } else {
                    diff
                };
                el.child(
                    div()
                        .px(px(10.0))
                        .py(px(8.0))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.grid_minor)
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(t.ink_secondary)
                        .child(preview),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.0))
                    .child(
                        StudioButton::new(
                            SharedString::from(format!(
                                "approval-deny-{}",
                                approval.approval_id.as_str()
                            )),
                            "Deny",
                            t,
                            ButtonVariant::Danger,
                            None,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.resolve_approval(&deny_payload, DecisionDto::Deny, cx);
                            });
                        })),
                    )
                    .child(
                        StudioButton::new(
                            SharedString::from(format!(
                                "approval-approve-{}",
                                approval.approval_id.as_str()
                            )),
                            "Approve",
                            t,
                            ButtonVariant::Accent,
                            Some(StudioIcon::Check),
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.resolve_approval(&approve_payload, DecisionDto::Approve, cx);
                            });
                        })),
                    ),
            )
            .into_any_element()
    }

    fn render_item(
        &mut self,
        idx: usize,
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_search_match = self.search_open && self.search_matches.contains(&idx);
        let is_active_search_match =
            self.search_open && self.search_matches.get(self.search_active).copied() == Some(idx);
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { id, text, images } => {
                let copy_key = format!("user-{id}");
                let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
                let copy_text = text.clone();
                let menu_copy_text = text.clone();
                let menu_reuse_text = text.clone();
                let group_name = SharedString::from(format!("user-msg-{id}"));
                let rendered_images = self.render_user_images(images, t, cx);

                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .group(group_name.clone())
                            .max_w(px(640.0))
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(4.0))
                            .when_some(rendered_images, |el, strip| el.child(strip))
                            .when(!text.trim().is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(14.0))
                                        .py(px(10.0))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .text_size(px(13.5))
                                        .line_height(px(20.0))
                                        .text_color(t.ink_bright)
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(
                                                move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    let c_text = menu_copy_text.clone();
                                                    let r_text = menu_reuse_text.clone();
                                                    let bridge = this.bridge.clone();
                                                    let entries = vec![
                                                        ContextMenuEntry::Action(
                                                            ContextMenuItem::new(
                                                                "user-copy-msg",
                                                                "Copy Message",
                                                                move |_, cx| {
                                                                    cx.write_to_clipboard(
                                                                        ClipboardItem::new_string(
                                                                            c_text.clone(),
                                                                        ),
                                                                    );
                                                                },
                                                            )
                                                            .with_icon(StudioIcon::Copy),
                                                        ),
                                                        ContextMenuEntry::Action(
                                                            ContextMenuItem::new(
                                                                "user-reuse-composer",
                                                                "Reuse in Composer",
                                                                move |_, cx| {
                                                                    bridge.update(cx, |b, cx| {
                                                                        b.queue_composer_mention(
                                                                            r_text.clone(),
                                                                            "Inserted into composer",
                                                                            cx,
                                                                        );
                                                                    });
                                                                },
                                                            )
                                                            .with_icon(StudioIcon::Undo),
                                                        ),
                                                    ];
                                                    this.show_context_menu(
                                                        ev.position,
                                                        entries,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .child(text.clone()),
                                )
                            })
                            .child(
                                div()
                                    .id(SharedString::from(format!("copy-user-{id}")))
                                    .opacity(if is_copied { 1.0 } else { 0.0 })
                                    .group_hover(group_name, |s| s.opacity(1.0))
                                    .h(px(20.0))
                                    .px(px(6.0))
                                    .rounded(px(RADIUS_2))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(10.5))
                                    .text_color(if is_copied { t.ok } else { t.ink_muted })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            copy_key.clone(),
                                            copy_text.clone(),
                                            cx,
                                        );
                                    }))
                                    .child(icon(
                                        if is_copied {
                                            StudioIcon::Check
                                        } else {
                                            StudioIcon::Copy
                                        },
                                        10.5,
                                        if is_copied { t.ok } else { t.ink_muted },
                                    ))
                                    .child(if is_copied { "Copied" } else { "Copy" }),
                            ),
                    )
                    .into_any_element()
            }
            TranscriptItem::AssistantTurn {
                id,
                work,
                prose,
                is_streaming,
                error,
                ..
            } => {
                let copy_key = format!("asst-{id}");
                let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
                let full_prose = prose.clone();
                let menu_prose = prose.clone();
                let menu_md = prose.clone();
                let menu_preview = prose.clone();
                let group_name = SharedString::from(format!("asst-msg-{id}"));
                let weak_self = cx.weak_entity();
                let on_copy_code: crate::markdown::CopyCodeCallback = std::sync::Arc::new(
                    move |key: String, code: String, _win: &mut Window, app: &mut gpui::App| {
                        let _ = weak_self.update(app, |view, cx| {
                            view.copy_with_feedback(key, code, cx);
                        });
                    },
                );
                let bridge_for_run = self.bridge.clone();
                let on_run_code: RunCodeCallback = std::sync::Arc::new(
                    move |command: String, _win: &mut Window, app: &mut gpui::App| {
                        bridge_for_run.update(app, |b, cx| {
                            b.run_command_in_terminal(&command, cx);
                        });
                    },
                );
                let weak_for_wrap = cx.weak_entity();
                let on_toggle_wrap: ToggleWrapCallback = std::sync::Arc::new(
                    move |key: String, _win: &mut Window, app: &mut gpui::App| {
                        let _ = weak_for_wrap.update(app, |view, cx| {
                            if !view.wrapped_code_blocks.insert(key.clone()) {
                                view.wrapped_code_blocks.remove(&key);
                            }
                            cx.notify();
                        });
                    },
                );
                let bridge_for_resolve = self.bridge.clone();
                let ws_root_snapshot = bridge_for_resolve.read(cx).bootstrap.workspace.root.clone();
                let resolve_file_path: ResolveFileChipCallback =
                    std::sync::Arc::new(move |raw: &str| {
                        let root_str = ws_root_snapshot.as_deref()?;
                        let root = std::fs::canonicalize(root_str).ok()?;
                        let cleaned = raw
                            .trim()
                            .trim_matches(|c: char| matches!(c, '`' | '"' | '\''));
                        let cleaned = cleaned
                            .strip_prefix("./")
                            .or_else(|| cleaned.strip_prefix(".\\"))
                            .unwrap_or(cleaned);
                        let path_part = crate::runtime_bridge::strip_line_col_suffix(cleaned);
                        if path_part.is_empty()
                            || path_part.contains('\0')
                            || path_part.starts_with("http://")
                            || path_part.starts_with("https://")
                            || path_part.starts_with("mailto:")
                        {
                            return None;
                        }
                        let candidate = std::path::Path::new(path_part);
                        let joined = if candidate.is_absolute() {
                            candidate.to_path_buf()
                        } else {
                            root.join(candidate)
                        };
                        let canonical = std::fs::canonicalize(&joined).ok()?;
                        if !canonical.starts_with(&root) || !canonical.is_file() {
                            return None;
                        }
                        let rel = canonical.strip_prefix(&root).ok()?;
                        let rel_str = rel.to_string_lossy().replace('\\', "/");
                        (!rel_str.is_empty()).then_some(rel_str)
                    });
                let bridge_for_open = self.bridge.clone();
                let on_open_file: OpenFileChipCallback = std::sync::Arc::new(
                    move |rel_path: String, _win: &mut Window, app: &mut gpui::App| {
                        bridge_for_open.update(app, |b, cx| {
                            b.open_file_preview(&rel_path, false, FilePreviewMode::Preview, cx);
                        });
                    },
                );
                let weak_for_code_menu = cx.weak_entity();
                let on_code_menu: crate::markdown::CodeBlockContextMenuCallback =
                    std::sync::Arc::new(
                        move |lang: Option<String>,
                              code: String,
                              pos: gpui::Point<gpui::Pixels>,
                              win: &mut Window,
                              app: &mut gpui::App| {
                            let _ = weak_for_code_menu.update(app, |view, cx| {
                                let c_plain = code.clone();
                                let fence_lang = lang.clone().unwrap_or_default();
                                let fenced = format!("```{fence_lang}\n{code}\n```");
                                let p_code = code.clone();
                                let p_lang = lang.clone();
                                let bridge = view.bridge.clone();
                                let entries = vec![
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "code-copy",
                                            "Copy Code",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_plain.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "code-copy-fenced",
                                            "Copy Block with Fence",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    fenced.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Code),
                                    ),
                                    ContextMenuEntry::Separator,
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "code-open-preview",
                                            "Open in Preview",
                                            move |_, cx| {
                                                let title = p_lang
                                                    .as_deref()
                                                    .map(|l| format!("snippet.{l}"))
                                                    .unwrap_or_else(|| "snippet.txt".into());
                                                bridge.update(cx, |b, cx| {
                                                    b.open_inline_preview(
                                                        title,
                                                        p_code.clone(),
                                                        p_lang.clone(),
                                                        cx,
                                                    );
                                                });
                                            },
                                        )
                                        .with_icon(StudioIcon::File),
                                    ),
                                ];
                                view.show_context_menu(pos, entries, win, cx);
                            });
                        },
                    );

                let cached_blocks = if prose.is_empty() {
                    Vec::new()
                } else {
                    self.md_cache.parse_incremental(prose, t).blocks
                };
                let has_code_or_artifact = cached_blocks.iter().any(|cb| {
                    cb.blocks
                        .iter()
                        .any(|b| matches!(b, crate::markdown::MdBlock::CodeBlock { .. }))
                }) || prose.len() > 240;
                let extracted_plan = if !*is_streaming {
                    extract_structured_plan(id, prose)
                } else {
                    None
                };
                let plan_approved = extracted_plan
                    .as_ref()
                    .is_some_and(|p| self.bridge.read(cx).approved_plan_ids.contains(&p.id));
                let file_change_strip = if !*is_streaming {
                    work.as_deref()
                        .filter(|w| !w.file_changes.is_empty())
                        .map(|w| self.render_file_change_strip(id, w, t, cx))
                } else {
                    None
                };

                div()
                    .group(group_name.clone())
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when(!menu_prose.is_empty(), |el| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let c_resp = menu_prose.clone();
                                let c_md = menu_md.clone();
                                let c_prev = menu_preview.clone();
                                let bridge_prev = this.bridge.clone();
                                let mut entries = vec![
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-response",
                                            "Copy Response",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_resp.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-md",
                                            "Copy as Markdown",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_md.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Code),
                                    ),
                                ];
                                if has_code_or_artifact {
                                    entries.push(ContextMenuEntry::Separator);
                                    entries.push(ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-open-preview",
                                            "Open in Preview",
                                            move |_, cx| {
                                                bridge_prev.update(cx, |b, cx| {
                                                    b.open_inline_preview(
                                                        "response.md".into(),
                                                        c_prev.clone(),
                                                        Some("markdown".into()),
                                                        cx,
                                                    );
                                                });
                                            },
                                        )
                                        .with_icon(StudioIcon::File),
                                    ));
                                }
                                this.show_context_menu(ev.position, entries, window, cx);
                            }),
                        )
                    })
                    .when_some(work.as_deref(), |el, w| {
                        el.child(self.render_work_summary(w, mode, t, cx))
                    })
                    .when(!cached_blocks.is_empty(), |el| {
                        let opts = MarkdownRenderOptions {
                            copied_key: self.copied_key.as_deref(),
                            wrapped_keys: Some(&self.wrapped_code_blocks),
                            on_copy_code: &on_copy_code,
                            on_run_code: Some(&on_run_code),
                            on_toggle_wrap: Some(&on_toggle_wrap),
                            on_code_context_menu: Some(&on_code_menu),
                            resolve_file_path: Some(&resolve_file_path),
                            on_open_file: Some(&on_open_file),
                        };
                        el.child(render_cached_markdown_blocks(id, &cached_blocks, t, &opts))
                    })
                    .when_some(extracted_plan, |el, plan| {
                        el.child(self.render_plan_card(&plan, plan_approved, None, t, cx))
                    })
                    .when_some(file_change_strip, |el, strip| el.child(strip))
                    .when(!prose.is_empty() && !*is_streaming, |el| {
                        el.child(
                            div().flex().items_center().child(
                                div()
                                    .id(SharedString::from(format!("copy-asst-{id}")))
                                    .opacity(if is_copied { 1.0 } else { 0.0 })
                                    .group_hover(group_name, |s| s.opacity(1.0))
                                    .h(px(22.0))
                                    .px(px(7.0))
                                    .rounded(px(RADIUS_2))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .text_size(px(11.0))
                                    .text_color(if is_copied { t.ok } else { t.ink_muted })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_with_feedback(
                                            copy_key.clone(),
                                            full_prose.clone(),
                                            cx,
                                        );
                                    }))
                                    .child(icon(
                                        if is_copied {
                                            StudioIcon::Check
                                        } else {
                                            StudioIcon::Copy
                                        },
                                        11.0,
                                        if is_copied { t.ok } else { t.ink_muted },
                                    ))
                                    .child(if is_copied {
                                        "Copied response"
                                    } else {
                                        "Copy response"
                                    }),
                            ),
                        )
                    })
                    .when(*is_streaming && prose.is_empty() && work.is_none(), |el| {
                        el.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(12.5))
                                .text_color(t.ink_muted)
                                .child(icon(StudioIcon::Spinner, 12.0, t.pyrite))
                                .child("Thinking…"),
                        )
                    })
                    .when_some(error.as_ref(), |el, err| {
                        el.child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            "Turn failed",
                            Some(err.clone().into()),
                            None,
                        ))
                    })
                    .into_any_element()
            }
            TranscriptItem::ApprovalCard { approval, .. } => {
                self.render_approval_card(approval, t, cx)
            }
            TranscriptItem::UserQuestionCard { question, .. } => {
                let (step_idx, step_total) = self
                    .current_items(cx)
                    .2
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::UserQuestionCard { question: q, .. } => {
                            Some(q.approval_id.as_str().to_string())
                        }
                        _ => None,
                    })
                    .enumerate()
                    .fold((0, 0), |(found, count), (i, id)| {
                        let next_found = if id == question.approval_id.as_str() {
                            i
                        } else {
                            found
                        };
                        (next_found, count + 1)
                    });
                self.render_question_card(question, step_idx, step_total.max(1), cx)
            }
        };

        let is_last_item = idx + 1 == self.cached_items.len();
        div()
            .w_full()
            .px(px(24.0))
            .pt(px(8.0))
            .pb(px(if is_last_item { 28.0 } else { 8.0 }))
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(760.0))
                    .when(is_search_match, |el| {
                        el.rounded(px(RADIUS_MD))
                            .p(px(4.0))
                            .bg(if is_active_search_match {
                                t.tint_accent
                            } else {
                                t.surface
                            })
                            .border_1()
                            .border_color(if is_active_search_match {
                                t.pyrite
                            } else {
                                t.grid_minor
                            })
                    })
                    .child(inner),
            )
            .into_any_element()
    }

    fn render_search_bar(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let (active, total) = self.search_status();
        let counter = format!("{active} / {total}");

        div()
            .id("transcript-search-bar")
            .key_context("TranscriptSearch")
            .track_focus(&self.search_focus_handle)
            .on_action(cx.listener(Self::on_search_prev))
            .on_action(cx.listener(Self::on_search_next))
            .on_action(cx.listener(Self::on_search_close))
            .absolute()
            .top(px(10.0))
            .right(px(16.0))
            .w(px(320.0))
            .h(px(34.0))
            .px(px(8.0))
            .rounded(px(RADIUS_MD))
            .bg(t.surface_floating)
            .border_1()
            .border_color(t.grid_major)
            .flex()
            .items_center()
            .gap(px(6.0))
            .child(icon(StudioIcon::Search, 12.5, t.ink_muted))
            .child(div().flex_1().min_w_0().child(self.search_input.clone()))
            .child(
                div()
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_size(px(10.5))
                    .text_color(if total > 0 {
                        t.ink_secondary
                    } else {
                        t.ink_disabled
                    })
                    .flex_shrink_0()
                    .child(counter),
            )
            .child(
                StudioButton::icon_only(
                    "transcript-search-prev",
                    t,
                    StudioIcon::ChevronUp,
                    20.0,
                    t.ink_secondary,
                    t.surface_hover,
                )
                .on_click(cx.listener(|this, _, _, cx| this.prev_search_match(cx))),
            )
            .child(
                StudioButton::icon_only(
                    "transcript-search-next",
                    t,
                    StudioIcon::ChevronDown,
                    20.0,
                    t.ink_secondary,
                    t.surface_hover,
                )
                .on_click(cx.listener(|this, _, _, cx| this.next_search_match(cx))),
            )
            .child(
                div()
                    .id("transcript-search-close")
                    .w(px(20.0))
                    .h(px(20.0))
                    .rounded(px(RADIUS_1))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx)))
                    .child(icon(StudioIcon::Close, 11.0, t.ink_muted)),
            )
            .into_any_element()
    }
}

impl Render for TranscriptView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let (_, mode, items) = self.current_items(cx);
        let has_provider = self.bridge.read(cx).has_configured_provider();

        if items.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(t.ground)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(14.0))
                .px(px(24.0))
                .child(icon(StudioIcon::Emblem, 28.0, t.pyrite))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(16.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_bright)
                                .child("Skarn Agents"),
                        )
                        .child(
                            div().text_size(px(13.0)).text_color(t.ink_secondary).child(
                                "Ask anything or start an agent task in the composer below.",
                            ),
                        ),
                )
                .when(!has_provider, |el| {
                    el.child(
                        div().w_full().max_w(px(540.0)).child(StudioCallout::render(
                            t,
                            CalloutTone::Accent,
                            "No AI provider configured",
                            Some(
                                "Bring your own key. Keys stay in Windows Credential Manager."
                                    .into(),
                            ),
                            Some(
                                StudioButton::new(
                                    "onboarding-configure-provider",
                                    "Configure Provider",
                                    t,
                                    ButtonVariant::Accent,
                                    Some(StudioIcon::Settings),
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| {
                                        b.open_settings(SettingsTab::Providers, cx);
                                    });
                                }))
                                .into_any_element(),
                            ),
                        )),
                    )
                })
                .into_any_element();
        }

        let max_offset = self.list_state.max_offset_for_scrollbar().y;
        let current_offset = -self.list_state.scroll_px_offset_for_scrollbar().y;
        let viewport_height = self.list_state.viewport_bounds().size.height;
        let show_scrollbar = max_offset > px(1.0) && viewport_height > px(0.0);
        let dist_from_bottom = (f32::from(max_offset) - f32::from(current_offset)).max(0.0);
        if show_scrollbar && dist_from_bottom <= 24.0 && !self.live_follow {
            self.live_follow = true;
        }
        let show_jump_pill = show_scrollbar && !self.live_follow && dist_from_bottom > 24.0;
        let fraction = if max_offset > px(0.0) {
            (current_offset / max_offset).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let total_height = viewport_height + max_offset;
        let thumb_height = if total_height > px(0.0) {
            px(
                (viewport_height.as_f32() * viewport_height.as_f32() / total_height.as_f32())
                    .max(28.0),
            )
        } else {
            px(28.0)
        };
        let thumb_top = (viewport_height - thumb_height) * fraction;

        let list_entity = cx.entity().clone();
        let items_for_render = items;

        let search_open = self.search_open;
        let search_bar = search_open.then(|| self.render_search_bar(t, cx));
        let answered_receipts = self.bridge.read_with(cx, |b, _| {
            b.active_session_id
                .as_ref()
                .map(|sid| b.answered_questions_for_session(sid).to_vec())
                .unwrap_or_default()
        });

        let menu_el = self.context_menu.clone();
        div()
            .id("transcript-viewport-root")
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.ground)
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _window, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                if dy > 2.0 {
                    // User manually scrolled upward: pause live-follow immediately.
                    if this.live_follow {
                        this.live_follow = false;
                        cx.notify();
                    }
                } else if dy < -2.0 && this.distance_from_bottom() <= 24.0 && !this.live_follow {
                    this.live_follow = true;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        list(self.list_state.clone(), move |ix, _window, cx| {
                            let Some(item) = items_for_render.get(ix) else {
                                return div().into_any_element();
                            };
                            list_entity
                                .update(cx, |view, cx| view.render_item(ix, item, mode, t, cx))
                        })
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    )
                    .when(!answered_receipts.is_empty(), |col| {
                        col.child(
                            div()
                                .id("transcript-question-receipts")
                                .w_full()
                                .flex_shrink_0()
                                .max_h(px(160.0))
                                .overflow_y_scroll()
                                .px(px(24.0))
                                .py(px(6.0))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(5.0))
                                .children(answered_receipts.into_iter().map(|receipt| {
                                    div()
                                        .w_full()
                                        .max_w(px(760.0))
                                        .child(render_answered_receipt(&receipt, t))
                                })),
                        )
                    }),
            )
            .when_some(search_bar, |el, bar| el.child(bar))
            .when(show_jump_pill, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(14.0))
                        .left_0()
                        .right_0()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .id("transcript-jump-to-latest")
                                .h(px(28.0))
                                .px(px(12.0))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(5.0))
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ink_bright)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jump_to_latest(cx);
                                }))
                                .child(icon(StudioIcon::ChevronDown, 12.0, t.pyrite))
                                .child("Jump to latest"),
                        ),
                )
            })
            .when(show_scrollbar, |el| {
                el.child(
                    div()
                        .w(px(6.0))
                        .h_full()
                        .flex_shrink_0()
                        .bg(t.ground)
                        .border_l_1()
                        .border_color(t.grid_minor)
                        .relative()
                        .child(
                            div()
                                .absolute()
                                .top(thumb_top)
                                .left(px(1.0))
                                .w(px(4.0))
                                .h(thumb_height)
                                .rounded(px(RADIUS_PILL))
                                .bg(t.grid_intersect),
                        ),
                )
            })
            .when_some(menu_el, |el, menu| el.child(menu))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_bridge::TurnTiming;
    use crate::theme::ThemeVariant;
    use skarn_protocol::{
        AgentModeDto, AgentSessionLiveDto, AgentTimelineEntryDto, AgentTimelineEventDto,
        AgentTurnDoneDto, ChatDeltaDto, MessageDto, MessageId, MessageRole, RequestId,
        ToolCallStartedDto, ToolResultDto, TurnId,
    };

    #[gpui::test]
    async fn two_round_turn_renders_single_summary_across_all_modes_and_themes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_tx_u3").expect("sid");
        let req = RequestId::new("req_tx_u3").expect("req");
        let t1 = TurnId::new("t_r1").expect("t1");
        let t2 = TurnId::new("t_r2").expect("t2");
        let m_final = MessageId::new("m_final").expect("mf");
        let relaunch =
            "The first agent hit its tool-iteration cap before reporting. Relaunching...";

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Two round turn".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::AskBeforeChanges,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_user").expect("mu"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Inspect composer and fix bug".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: m_final.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Fixed cleanly after relaunch.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c1".into(),
                        tool_name: "subagent".into(),
                        args_json: "{}".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c1".into(),
                        result_summary: "cap hit".into(),
                        is_err: true,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        message_id: MessageId::new("m_int").expect("mi"),
                        sequence: 1,
                        text: relaunch.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c2".into(),
                        tool_name: "edit_file".into(),
                        args_json: r#"{"path":"composer.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c2".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        message_id: m_final,
                        sequence: 1,
                        text: "Fixed cleanly after relaunch.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 7,
                    event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        total_tokens: 500,
                        cost_usd: 0.0,
                        num_tools: 2,
                        approved: 0,
                        denied: 0,
                        completed: true,
                        end_message: "ok".into(),
                        model_id: Some("test/model".into()),
                        error: None,
                        context_usage: None,
                    }),
                },
            ],
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            let per_sess = b.turn_timings.entry(sid_for_open.clone()).or_default();
                            per_sess.insert(
                                "t_r1".into(),
                                TurnTiming {
                                    started_at_ms: 1_000,
                                    finished_at_ms: Some(9_000),
                                },
                            );
                            per_sess.insert(
                                "t_r2".into(),
                                TurnTiming {
                                    started_at_ms: 9_000,
                                    finished_at_ms: Some(19_600),
                                },
                            );
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for theme in [
            ThemeVariant::BasaltDark,
            ThemeVariant::AlabasterDaylight,
            ThemeVariant::CordieriteGalaxy,
        ] {
            for mode in TranscriptViewMode::ALL {
                vcx.update(|_, cx| {
                    bridge.update(cx, |b, cx| {
                        b.theme_variant = theme;
                        b.view_mode = mode;
                        cx.notify();
                    });
                });
                vcx.draw(
                    gpui::point(px(0.0), px(0.0)),
                    gpui::size(px(900.0), px(640.0)),
                    |_, _| gpui::div(),
                );
                let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
                assert_eq!(items.len(), 2);
                let TranscriptItem::AssistantTurn { work, prose, .. } = &items[1] else {
                    panic!("expected AssistantTurn");
                };
                let w = work.as_ref().expect("single TurnWorkSummaryData");
                assert_eq!(w.unresolved_issues, 0);
                assert_eq!(w.recovered_issues, 1);
                assert!((w.duration_seconds - 18.6).abs() < 0.01);
                assert_eq!(prose, "Fixed cleanly after relaunch.");
                assert_eq!(w.interim_narrations, vec![relaunch.to_string()]);
            }
        }
    }

    #[gpui::test]
    async fn final_summary_renders_below_work_summary_in_normal_and_summary_modes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let sid = SessionId::new("sess_hotfix1_final").expect("sid");
        let req = RequestId::new("req_hotfix1_final").expect("req");
        let t1 = TurnId::new("t_hf1").expect("t1");
        let t2 = TurnId::new("t_hf2").expect("t2");

        let mut session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Hotfix 1 Final Answer".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::AskBeforeChanges,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_hf1").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Fix the bug and summarize".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c_read".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"src/lib.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        call_id: "c_read".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                // Final round has reasoning + visible final summary, plus a non-mutating
                // todo_write tool call and NO trailing durable message.
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        message_id: MessageId::new("m_a_hf2").expect("ma"),
                        sequence: 1,
                        text: "<think>Verifying all edge cases before finishing.</think>\n\nAll three hotfix items are implemented and passing.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c_todo".into(),
                        tool_name: "todo_write".into(),
                        args_json: r#"{"todos":[]}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        call_id: "c_todo".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
            ],
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
        };
        // Attach a pending interactive question to prove it NEVER becomes a binary ApprovalCard.
        session.approvals.push(ApprovalNeededDto {
            request_id: RequestId::new("req_q_hf1").expect("req"),
            session_id: sid.clone(),
            turn_id: TurnId::new("t_hf2").expect("turn"),
            approval_id: skarn_protocol::ApprovalId::new("q_hf1").expect("qid"),
            tool_name: "ask_user_question".into(),
            path_or_command: "Which test profile should run?".into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: Some("Test Profile".into()),
                question: "Which test profile should run?".into(),
                options: vec![skarn_protocol::QuestionPromptOptionDto {
                    id: "opt_fast".into(),
                    label: "Fast unit tests".into(),
                    description: Some("Runs targeted crates".into()),
                }],
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: Some(RiskLevelDto::Low),
            action_class: None,
            question_timeout: None,
        });

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for mode in [TranscriptViewMode::Normal, TranscriptViewMode::Summary] {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    b.view_mode = mode;
                    cx.notify();
                });
            });
            vcx.draw(
                gpui::point(px(0.0), px(0.0)),
                gpui::size(px(900.0), px(640.0)),
                |_, _| gpui::div(),
            );
            let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
            assert_eq!(items.len(), 3, "user + assistant + question card");
            let TranscriptItem::AssistantTurn { work, prose, .. } = &items[1] else {
                panic!("expected AssistantTurn");
            };
            let w = work.as_ref().expect("TurnWorkSummaryData");
            assert!(
                w.thought.contains("Verifying all edge cases"),
                "reasoning should stay inside TurnWorkSummary"
            );
            assert!(
                w.interim_narrations.is_empty(),
                "final summary must NOT be trapped inside interim_narrations"
            );
            assert_eq!(
                prose, "All three hotfix items are implemented and passing.",
                "final summary must render visibly below TurnWorkSummary in {mode:?}"
            );
            assert!(
                matches!(items[2], TranscriptItem::UserQuestionCard { .. }),
                "interactive UserQuestionPrompt must NEVER be misrouted into ApprovalCard"
            );
        }
    }

    #[gpui::test]
    async fn live_streaming_deltas_render_incrementally_before_turn_done_or_stop(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentPhase, AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_live_stream").expect("sid");
        let req = RequestId::new("req_live_stream").expect("req");
        let turn = TurnId::new("t_live_stream").expect("turn");
        let msg = MessageId::new("m_live_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Live streaming test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::AskBeforeChanges,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_stream").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Explain block memoization with a Rust snippet".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // 1. First delta creates the streaming assistant row immediately (NO TurnDone/Stop).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(vec![make_delta(1, 1, "First ")], cx);
                assert!(
                    notify_now,
                    "first delta of a streaming message must flush immediately"
                );
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_1 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 2);
            assert_eq!(view.list_state.item_count(), 2);
            match &view.cached_items[1] {
                TranscriptItem::AssistantTurn {
                    prose,
                    is_streaming,
                    ..
                } => {
                    assert!(*is_streaming);
                    prose.clone()
                }
                other => panic!("expected AssistantTurn, got {other:?}"),
            }
        });
        assert!(prose_1.starts_with("First"));

        // 2. Subsequent deltas go through the real 36ms coalescing path and MUST appear after flush.
        let epoch_before = bridge.read_with(&vcx, |b, _| b.transcript_epoch);
        let delta_seq_before = bridge.read_with(&vcx, |b, _| b.streaming_delta_seq);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(
                    vec![
                        make_delta(2, 2, "chunk.\n\n```rust\n"),
                        make_delta(3, 3, "fn stream() {}"),
                    ],
                    cx,
                );
                assert!(
                    !notify_now,
                    "subsequent deltas should coalesce on the 36ms timer"
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let (epoch_after, delta_seq_after) =
            bridge.read_with(&vcx, |b, _| (b.transcript_epoch, b.streaming_delta_seq));
        assert_eq!(
            epoch_after, epoch_before,
            "pure delta flush should stay on fast path"
        );
        assert!(
            delta_seq_after > delta_seq_before,
            "36ms flush must bump streaming_delta_seq"
        );
        let prose_2 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 2);
            assert_eq!(view.list_state.item_count(), 2);
            match &view.cached_items[1] {
                TranscriptItem::AssistantTurn {
                    prose,
                    is_streaming,
                    ..
                } => {
                    assert!(*is_streaming);
                    prose.clone()
                }
                other => panic!("expected AssistantTurn, got {other:?}"),
            }
        });
        assert!(
            prose_2.len() > prose_1.len(),
            "streamed prose must grow before TurnDone"
        );
        assert!(prose_2.contains("fn stream() {}"));

        // 3. An unrelated non-delta event arriving during coalescing must NOT drop pending deltas.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now =
                    b.apply_runtime_events(vec![make_delta(4, 4, "\n```\n\nDone.")], cx);
                assert!(!notify_now);
                let urgent_notify = b.apply_runtime_events(
                    vec![RuntimeEvent::Protocol {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: None,
                            request_id: None,
                            sequence: 5,
                            payload: FrontendEvent::DiagnosticsChanged(Vec::new()),
                        },
                    }],
                    cx,
                );
                assert!(urgent_notify);
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_3 = root.read_with(&vcx, |view, _| match &view.cached_items[1] {
            TranscriptItem::AssistantTurn {
                prose,
                is_streaming,
                ..
            } => {
                assert!(
                    *is_streaming,
                    "still streaming with zero TurnDone/Stop sent"
                );
                prose.clone()
            }
            other => panic!("expected AssistantTurn, got {other:?}"),
        });
        assert!(
            prose_3.contains("Done."),
            "pending delta must survive unrelated non-delta event"
        );
    }

    #[gpui::test]
    async fn tall_streaming_preserves_scroll_offset_and_timer_ticks_skip_splice(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentPhase, AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_preserve").expect("sid");
        let req = RequestId::new("req_scroll_preserve").expect("req");
        let turn = TurnId::new("t_scroll_preserve").expect("turn");
        let msg = MessageId::new("m_scroll_preserve").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll preservation".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::AskBeforeChanges,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_scroll").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a long technical design doc".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open scroll test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Feed a tall (>1000px) streaming response with <think> + visible prose.
        let tall_body = (1..=60)
            .map(|i| {
                format!(
                    "Paragraph {i}: detailed architecture analysis line that adds vertical height.\n\n"
                )
            })
            .collect::<String>();
        let initial = format!("<think>Analyzing step 1</think>\n\n{tall_body}");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &initial)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // Scroll manually inside item 1 with live_follow paused.
        let target_offset = gpui::ListOffset {
            item_ix: 1,
            offset_in_item: px(180.0),
        };
        let splices_before = root.update(&mut vcx, |view, cx| {
            view.live_follow = false;
            view.list_state.scroll_to(target_offset);
            cx.notify();
            view.splice_count
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // 1. Timer-only tick (elapsed time advances, no content change) MUST NOT call splice.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let per = b.turn_timings.entry(sid.clone()).or_default();
                per.insert(
                    "t_scroll_preserve".into(),
                    crate::runtime_bridge::TurnTiming {
                        started_at_ms: now_unix_ms().saturating_sub(67_300),
                        finished_at_ms: None,
                    },
                );
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.splice_count, splices_before,
                "timer-only ticks must NOT call list_state.splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(off.item_ix, 1);
            assert!(
                (f32::from(off.offset_in_item) - 180.0).abs() < 1.0,
                "timer-only tick must preserve scroll offset, got {off:?}"
            );
        });

        // 2. Growing streamed chunk triggers splice, and MUST preserve item_ix + offset_in_item.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\n\nFinal streaming appendix line.\n\nMore prose.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert!(
                view.splice_count > splices_before,
                "content growth should trigger splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(
                off.item_ix, 1,
                "splice while !live_follow must preserve item_ix"
            );
            assert!(
                (f32::from(off.offset_in_item) - 180.0).abs() < 1.0,
                "splice while !live_follow must NOT snap offset_in_item back to 0, got {off:?}"
            );
        });
    }
}
