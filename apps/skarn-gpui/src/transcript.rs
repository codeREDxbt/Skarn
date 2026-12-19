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

use std::collections::HashSet;
use std::time::Duration;

use gpui::{
    div, list, prelude::*, px, AnyElement, ClipboardItem, Context, Entity, FontWeight,
    ListAlignment, ListState, Render, SharedString, Task, Window,
};
use skarn_protocol::{
    ApprovalNeededDto, DecisionDto, RiskLevelDto, SessionId, SubagentPolicyDto,
    SubagentTerminalStatus,
};

use crate::markdown::{parse_markdown, render_markdown_blocks};
use crate::runtime_bridge::{
    build_transcript_items, extract_subagent_id_from_tool_result, parse_spawn_subagent_args,
    RuntimeBridge, SettingsTab, SubagentCardState, ToolWorkItem, TranscriptItem,
    TranscriptViewMode, TurnWorkSummaryData,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::ui::{icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioIcon};

pub struct TranscriptView {
    bridge: Entity<RuntimeBridge>,
    list_state: ListState,
    last_session_id: Option<SessionId>,
    last_item_count: usize,
    last_tail_fingerprint: usize,
    expanded_turns: HashSet<String>,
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
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!work.steps.is_empty(), |el| {
                    el.child(self.render_reasoning_steps(&work.steps, t))
                })
                .children(
                    work.tools
                        .iter()
                        .map(|tool| self.render_tool_row(tool, t, cx)),
                )
                .into_any_element();
        }

        if mode == TranscriptViewMode::Thinking {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .when(!work.steps.is_empty(), |el| {
                    el.child(self.render_reasoning_steps(&work.steps, t))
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
                            body.child(self.render_reasoning_steps(&work.steps, t))
                        })
                        .children(
                            work.tools
                                .iter()
                                .map(|tool| self.render_tool_row(tool, t, cx)),
                        ),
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
        &self,
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { id, text } => {
                let copy_key = format!("user-{id}");
                let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
                let copy_text = text.clone();
                let group_name = SharedString::from(format!("user-msg-{id}"));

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
                            .child(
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
