//! Studio v3 Virtualized Scrollable Transcript (`gpui::list` + flush right scrollbar).
//!
//! Renders:
//! - User prompts and streaming assistant responses
//! - Claude Code-style collapsed `TurnWorkSummary` row (`Worked for X.Xs · N steps · M calls`)
//!   respecting `Normal` / `Thinking` / `Verbose` / `Summary` view modes
//! - Inline Approval Cards visibly outside collapsed drawers (`Approve` / `Deny`)

use std::collections::HashSet;

use gpui::{
    div, list, prelude::*, px, AnyElement, Context, Entity, FontWeight, ListAlignment, ListState,
    Render, SharedString, Window,
};
use skarn_protocol::{ApprovalNeededDto, DecisionDto, RiskLevelDto, SessionId};

use crate::runtime_bridge::{
    build_transcript_items, RuntimeBridge, ToolWorkItem, TranscriptItem, TranscriptViewMode,
    TurnWorkSummaryData,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};

pub struct TranscriptView {
    bridge: Entity<RuntimeBridge>,
    theme: StudioTheme,
    list_state: ListState,
    last_session_id: Option<SessionId>,
    last_item_count: usize,
    last_tail_fingerprint: usize,
    expanded_turns: HashSet<String>,
}

impl TranscriptView {
    pub fn new(bridge: Entity<RuntimeBridge>, theme: StudioTheme, cx: &mut Context<Self>) -> Self {
        cx.observe(&bridge, |this, _, cx| {
            this.sync_list_state(cx);
            cx.notify();
        })
        .detach();

        let mut view = Self {
            bridge,
            theme,
            list_state: ListState::new(0, ListAlignment::Bottom, px(400.0)),
            last_session_id: None,
            last_item_count: 0,
            last_tail_fingerprint: 0,
            expanded_turns: HashSet::new(),
        };
        view.sync_list_state(cx);
        view
    }

    fn current_items(
        &self,
        cx: &gpui::App,
    ) -> (Option<SessionId>, TranscriptViewMode, Vec<TranscriptItem>) {
        self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let mode = b.view_mode;
            let items = b
                .active_session()
                .map(build_transcript_items)
                .unwrap_or_default();
            (sid, mode, items)
        })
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
                        w.thought.len() + w.tools.len() * 31 + w.issue_count * 7
                    })
                    + usize::from(*is_streaming) * 13
                    + error.as_ref().map_or(0, String::len)
            }
            Some(TranscriptItem::UserMessage { text, .. }) => text.len(),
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

    fn render_tool_row(&self, tool: &ToolWorkItem) -> AnyElement {
        let t = self.theme;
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

    fn render_reasoning_steps(&self, steps: &[String]) -> AnyElement {
        let t = self.theme;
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

    fn render_work_summary(
        &self,
        work: &TurnWorkSummaryData,
        mode: TranscriptViewMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let is_expanded = self.expanded_turns.contains(&work.turn_id);
        let turn_id = work.turn_id.clone();

        if mode == TranscriptViewMode::Verbose {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!work.steps.is_empty(), |el| {
                    el.child(self.render_reasoning_steps(&work.steps))
                })
                .children(work.tools.iter().map(|tool| self.render_tool_row(tool)))
                .into_any_element();
        }

        if mode == TranscriptViewMode::Thinking {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!work.steps.is_empty(), |el| {
                    el.child(self.render_reasoning_steps(&work.steps))
                })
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
                    cx,
                ))
                .into_any_element();
        }

        // Normal mode (default): ONE unified collapsed disclosure row above assistant prose.
        self.render_disclosure_drawer(
            &turn_id,
            &work.collapsed_label(),
            work,
            is_expanded,
            true,
            cx,
        )
    }

    fn render_disclosure_drawer(
        &self,
        turn_id: &str,
        label: &str,
        work: &TurnWorkSummaryData,
        is_expanded: bool,
        include_reasoning: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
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
                            .gap(px(8.0))
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(t.ink_muted)
                                    .child(if is_expanded { "▾" } else { "▸" }),
                            )
                            .when(work.is_streaming, |el| {
                                el.child(
                                    div()
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.pyrite),
                                )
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
                    .when(!work.is_streaming && work.issue_count > 0, |el| {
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
                                    work.issue_count,
                                    if work.issue_count == 1 {
                                        "issue"
                                    } else {
                                        "issues"
                                    }
                                )),
                        )
                    }),
            )
            .when(is_expanded, |el| {
                el.child(
                    div()
                        .p(px(8.0))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .when(include_reasoning && !work.steps.is_empty(), |body| {
                            body.child(self.render_reasoning_steps(&work.steps))
                        })
                        .children(work.tools.iter().map(|tool| self.render_tool_row(tool))),
                )
            })
            .into_any_element()
    }

    fn render_approval_card(
        &self,
        approval: &ApprovalNeededDto,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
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
                        div()
                            .id(SharedString::from(format!(
                                "approval-deny-{}",
                                approval.approval_id.as_str()
                            )))
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(RADIUS_SM))
                            .bg(t.surface_3)
                            .border_1()
                            .border_color(t.grid_major)
                            .hover(|s| s.bg(t.err_well).border_color(t.err))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.err)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.resolve_approval(&deny_payload, DecisionDto::Deny, cx);
                                });
                            }))
                            .child("Deny"),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "approval-approve-{}",
                                approval.approval_id.as_str()
                            )))
                            .h(px(28.0))
                            .px(px(12.0))
                            .rounded(px(RADIUS_SM))
                            .bg(t.pyrite)
                            .hover(|s| s.opacity(0.92))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.pyrite_ink)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.resolve_approval(&approve_payload, DecisionDto::Approve, cx);
                                });
                            }))
                            .child("Approve"),
                    ),
            )
            .into_any_element()
    }

    fn render_item(
        &self,
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = self.theme;
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { text, .. } => div()
                .w_full()
                .flex()
                .justify_end()
                .child(
                    div()
                        .max_w(px(640.0))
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
                .into_any_element(),
            TranscriptItem::AssistantTurn {
                work,
                prose,
                is_streaming,
                error,
                ..
            } => div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .when_some(work.as_deref(), |el, w| {
                    el.child(self.render_work_summary(w, mode, cx))
                })
                .when(!prose.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .text_size(px(13.5))
                            .line_height(px(21.0))
                            .text_color(t.ink_primary)
                            .child(prose.clone()),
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
                            .child(
                                div()
                                    .w(px(6.0))
                                    .h(px(6.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(t.pyrite),
                            )
                            .child("Thinking…"),
                    )
                })
                .when_some(error.as_ref(), |el, err| {
                    el.child(
                        div()
                            .px(px(12.0))
                            .py(px(8.0))
                            .rounded(px(RADIUS_SM))
                            .bg(t.err_well)
                            .border_1()
                            .border_color(t.err)
                            .text_size(px(12.5))
                            .text_color(t.err)
                            .child(err.clone()),
                    )
                })
                .into_any_element(),
            TranscriptItem::ApprovalCard { approval, .. } => {
                self.render_approval_card(approval, cx)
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
        let t = self.theme;
        let (_, mode, items) = self.current_items(cx);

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
                .gap(px(8.0))
                .px(px(24.0))
                .child(
                    div()
                        .text_size(px(16.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child("Skarn Agents"),
                )
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(t.ink_secondary)
                        .child("Ask anything or start an agent task in the composer below."),
                )
                .into_any_element();
        }

        // Flush right-border scrollbar metrics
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
                    list_entity.update(cx, |view, cx| view.render_item(item, mode, cx))
                })
                .flex_1()
                .h_full(),
            )
            // Flush right-border scrollbar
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
