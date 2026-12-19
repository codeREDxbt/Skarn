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
use std::time::Duration;

use gpui::{
    div, img, list, prelude::*, px, AnyElement, ClipboardItem, Context, Entity, FontWeight,
    ListAlignment, ListState, ObjectFit, Render, SharedString, Task, Window,
};
use skarn_protocol::{
    ApprovalNeededDto, DecisionDto, MessageImageAttachmentDto, RiskLevelDto, SessionId,
    SubagentPolicyDto, SubagentTerminalStatus,
};

use crate::image_attachments::{format_byte_size, preview_from_message_dto};
use crate::image_preview_window::{open_image_preview_window, PreviewImageData};
use crate::markdown::{parse_markdown, render_markdown_blocks};
use crate::runtime_bridge::{
    build_transcript_items_with_timings, extract_subagent_id_from_tool_result, now_unix_ms,
    parse_spawn_subagent_args, RuntimeBridge, SettingsTab, SubagentCardState, ToolWorkItem,
    TranscriptItem, TranscriptViewMode, TurnWorkSummaryData, WorkStep,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::ui::{icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon};

pub struct TranscriptView {
    bridge: Entity<RuntimeBridge>,
    list_state: ListState,
    last_session_id: Option<SessionId>,
    last_item_count: usize,
    last_tail_fingerprint: usize,
    expanded_turns: HashSet<String>,
    image_cache: HashMap<String, PreviewImageData>,
    copied_key: Option<String>,
    _copy_reset_task: Task<()>,
}

impl TranscriptView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        cx.observe(&bridge, |this, _, cx| {
            this.sync_list_state(cx);
            cx.notify();
        })
        .detach();

        let mut view = Self {
            bridge,
            list_state: ListState::new(0, ListAlignment::Bottom, px(400.0)),
            last_session_id: None,
            last_item_count: 0,
            last_tail_fingerprint: 0,
            expanded_turns: HashSet::new(),
            image_cache: HashMap::new(),
            copied_key: None,
            _copy_reset_task: Task::ready(()),
        };
        view.sync_list_state(cx);
        view
    }

    fn theme(&self, cx: &gpui::App) -> StudioTheme {
        self.bridge.read(cx).theme()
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
        self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let mode = b.view_mode;
            let timings = b.active_turn_timings();
            let now = now_unix_ms();
            let items = b
                .active_session()
                .map(|session| build_transcript_items_with_timings(session, &timings, now))
                .unwrap_or_default();
            (sid, mode, items)
        })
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

    fn tail_fingerprint(items: &[TranscriptItem]) -> usize {
        match items.last() {
            Some(TranscriptItem::AssistantTurn {
                prose,
                work,
                is_streaming,
                error,
                ..
            }) => {
                prose.len()
                    + work.as_ref().map_or(0, |w| {
                        w.thought.len()
                            + w.tools.len() * 31
                            + w.interim_narrations.len() * 17
                            + w.unresolved_issues * 7
                            + w.recovered_issues * 11
                            + ((w.duration_seconds * 10.0) as usize) * 3
                    })
                    + usize::from(*is_streaming) * 13
                    + error.as_ref().map_or(0, String::len)
            }
            Some(TranscriptItem::UserMessage { text, images, .. }) => {
                text.len() + images.len() * 17
            }
            Some(TranscriptItem::ApprovalCard { approval, .. }) => {
                approval.approval_id.as_str().len()
            }
            None => 0,
        }
    }

    fn sync_list_state(&mut self, cx: &gpui::App) {
        let (sid, _, items) = self.current_items(cx);
        let new_count = items.len();
        let new_tail = Self::tail_fingerprint(&items);

        if sid != self.last_session_id {
            self.list_state.reset(new_count);
            self.last_session_id = sid;
            self.last_item_count = new_count;
            self.last_tail_fingerprint = new_tail;
            return;
        }

        if new_count != self.last_item_count {
            if new_count > self.last_item_count && self.last_item_count > 0 {
                let tail_start = self.last_item_count - 1;
                self.list_state
                    .splice(tail_start..self.last_item_count, new_count - tail_start);
            } else {
                self.list_state.reset(new_count);
            }
            self.last_item_count = new_count;
            self.last_tail_fingerprint = new_tail;
        } else if new_count > 0 && new_tail != self.last_tail_fingerprint {
            let last_idx = new_count - 1;
            self.list_state.splice(last_idx..new_count, 1);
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

    fn render_reasoning_steps(&self, steps: &[String], t: StudioTheme) -> AnyElement {
        div()
            .w_full()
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

    fn render_chronological_work_steps(
        &self,
        steps: &[WorkStep],
        include_reasoning: bool,
        include_interim: bool,
        include_tools: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut reasoning_batch: Vec<String> = Vec::new();
        let flush_reasoning = |batch: &mut Vec<String>, out: &mut Vec<AnyElement>| {
            if !batch.is_empty() {
                if include_reasoning {
                    out.push(self.render_reasoning_steps(batch, t));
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
                    flush_reasoning(&mut reasoning_batch, &mut out);
                    if include_interim {
                        out.push(self.render_interim_narration(text, t));
                    }
                }
                WorkStep::Tool(tool) => {
                    flush_reasoning(&mut reasoning_batch, &mut out);
                    if include_tools {
                        out.push(self.render_tool_row(tool, t, cx));
                    }
                }
            }
        }
        flush_reasoning(&mut reasoning_batch, &mut out);
        out
    }

    fn render_work_summary(
        &self,
        work: &TurnWorkSummaryData,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_expanded = self.expanded_turns.contains(&work.turn_id);
        let turn_id = work.turn_id.clone();

        if mode == TranscriptViewMode::Verbose {
            let children =
                self.render_chronological_work_steps(&work.timeline_steps, true, true, true, t, cx);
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
                &work.timeline_steps,
                true,
                true,
                false,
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
        &self,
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
                    &work.timeline_steps,
                    include_reasoning,
                    include_reasoning,
                    true,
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

    fn render_approval_card(
        &self,
        approval: &ApprovalNeededDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { id, text, images } => {
                let copy_key = format!("user-{id}");
                let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
                let copy_text = text.clone();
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
                let group_name = SharedString::from(format!("asst-msg-{id}"));
                let weak_self = cx.weak_entity();
                let on_copy_code: crate::markdown::CopyCodeCallback = std::sync::Arc::new(
                    move |key: String, code: String, _win: &mut Window, app: &mut gpui::App| {
                        let _ = weak_self.update(app, |view, cx| {
                            view.copy_with_feedback(key, code, cx);
                        });
                    },
                );

                let blocks = if prose.is_empty() {
                    Vec::new()
                } else {
                    parse_markdown(prose)
                };

                div()
                    .group(group_name.clone())
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .when_some(work.as_deref(), |el, w| {
                        el.child(self.render_work_summary(w, mode, t, cx))
                    })
                    .when(!blocks.is_empty(), |el| {
                        el.child(render_markdown_blocks(
                            id,
                            &blocks,
                            t,
                            self.copied_key.as_deref(),
                            &on_copy_code,
                        ))
                    })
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
        };

        div()
            .w_full()
            .px(px(24.0))
            .py(px(8.0))
            .flex()
            .justify_center()
            .child(div().w_full().max_w(px(820.0)).child(inner))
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

        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.ground)
            .flex()
            .flex_row()
            .overflow_hidden()
            .child(
                list(self.list_state.clone(), move |ix, _window, cx| {
                    let Some(item) = items_for_render.get(ix) else {
                        return div().into_any_element();
                    };
                    list_entity.update(cx, |view, cx| view.render_item(item, mode, t, cx))
                })
                .flex_1()
                .h_full(),
            )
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
}
