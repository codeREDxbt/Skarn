//! Studio v3 Dockable Right Multi-Tab Inspector (`Agents | Tasks | Changes | Files`).
//!
//! Replaces the single-purpose right-side `Changes` drawer inside `AgentsWindow`
//! with a calm, matte, hairline-divided inspector panel spanning all 3 mineral
//! themes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`).

use std::time::Duration;

use gpui::{
    div, ease_in_out, prelude::*, px, Animation, AnimationExt, AnyElement, Context, CursorStyle,
    Entity, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render,
    SharedString, Window,
};
use skarn_protocol::{PlanPhaseDto, SubagentTerminalStatus, TodoStatusDto};

use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::explorer_pane::ExplorerPaneView;
use crate::file_preview_pane::FilePreviewPaneView;
use crate::git_pane::GitPaneView;
use crate::runtime_bridge::{
    BottomDockTab, InspectorTab, RuntimeBridge, SubagentCardState, SubagentLogKind,
};
use crate::theme::{tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM};
use crate::ui::{icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon};

pub struct InspectorPaneView {
    bridge: Entity<RuntimeBridge>,
    git_pane: Entity<GitPaneView>,
    explorer_pane: Entity<ExplorerPaneView>,
    file_preview_pane: Entity<FilePreviewPaneView>,
    resizing: bool,
    drag_start_x: f32,
    drag_start_width: f32,
    last_observer_key: u64,
}

impl InspectorPaneView {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        git_pane: Entity<GitPaneView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let explorer_pane = cx.new(|cx| ExplorerPaneView::new(bridge.clone(), cx));
        let file_preview_pane = cx.new(|cx| FilePreviewPaneView::new(bridge.clone(), cx));
        let initial_observer_key = bridge.read(cx).inspector_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let key = b.read(cx).inspector_observer_key();
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            git_pane,
            explorer_pane,
            file_preview_pane,
            resizing: false,
            drag_start_x: 0.0,
            drag_start_width: 380.0,
            last_observer_key: initial_observer_key,
        }
    }

    fn render_tab_bar(
        &self,
        active_tab: InspectorTab,
        running_subagents: usize,
        changed_count: usize,
        todos_open_count: usize,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let make_tab =
            |tab: InspectorTab, label: String, badge_active: bool, cx: &mut Context<Self>| {
                let active = active_tab == tab;
                div()
                    .id(SharedString::from(format!(
                        "inspector-tab-{}",
                        tab.label().to_ascii_lowercase()
                    )))
                    .h(px(24.0))
                    .px(px(7.0))
                    .rounded(px(RADIUS_SM))
                    .bg(if active { t.elevated } else { t.surface })
                    .border_1()
                    .border_color(if active { t.grid_major } else { t.surface })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .flex_shrink_0()
                    .font_features(tabular_nums())
                    .text_size(px(11.0))
                    .font_weight(if active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        t.ink_bright
                    } else if badge_active {
                        t.ink_primary
                    } else {
                        t.ink_muted
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bridge.update(cx, |b, cx| b.set_inspector_tab(tab, cx));
                    }))
                    .when(badge_active && tab == InspectorTab::Agents, |el| {
                        el.child(icon(StudioIcon::Spinner, 10.5, t.pyrite))
                    })
                    .child(label)
            };

        let agents_label = if running_subagents > 0 {
            format!("Agents ({running_subagents})")
        } else {
            "Agents".to_string()
        };
        let tasks_label = if todos_open_count > 0 {
            format!("Tasks ({todos_open_count})")
        } else {
            "Tasks".to_string()
        };
        let changes_label = if changed_count > 0 {
            format!("Changes ({changed_count})")
        } else {
            "Changes".to_string()
        };

        let agents_btn = make_tab(
            InspectorTab::Agents,
            agents_label,
            running_subagents > 0,
            cx,
        );
        let tasks_btn = make_tab(InspectorTab::Tasks, tasks_label, false, cx);
        let changes_btn = make_tab(InspectorTab::Changes, changes_label, false, cx);
        let files_btn = make_tab(InspectorTab::Files, "Files".to_string(), false, cx);

        div()
            .id("inspector-tab-bar")
            .h(px(34.0))
            .px(px(6.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.grid_minor)
            .bg(t.surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(2.0))
                    .min_w_0()
                    .overflow_hidden()
                    .child(agents_btn)
                    .child(tasks_btn)
                    .child(changes_btn)
                    .child(files_btn),
            )
            .child(
                StudioButton::icon_only(
                    "inspector-close-btn",
                    t,
                    StudioIcon::Close,
                    22.0,
                    t.ink_muted,
                    t.surface_hover,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| b.close_inspector(cx));
                })),
            )
            .into_any_element()
    }

    fn render_agents_tab(
        &self,
        subagents: Vec<SubagentCardState>,
        focused_id: Option<String>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if subagents.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::Spark,
                    "No subagents yet",
                    "Spawned child agents appear here with live step progress, policy pills, and isolated mini-logs.",
                    None,
                ))
                .into_any_element();
        }

        div()
            .id("inspector-agents-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p(px(8.0))
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(subagents.into_iter().map(|card| {
                let expanded = focused_id.as_deref() == Some(card.id.as_str());
                self.render_agent_card(&card, expanded, t, cx)
            }))
            .into_any_element()
    }

    fn render_agent_card(
        &self,
        card: &SubagentCardState,
        expanded: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let running = card.is_running();
        let (status_icon, status_color, status_bg, border_color) = match card.status {
            None => (
                StudioIcon::Spinner,
                t.pyrite,
                t.faint,
                if expanded {
                    t.pyrite.alpha(0.55)
                } else {
                    t.grid_major
                },
            ),
            Some(SubagentTerminalStatus::Completed) => (
                StudioIcon::Check,
                t.ok,
                t.ok_well,
                if expanded { t.grid_major } else { t.grid_minor },
            ),
            Some(SubagentTerminalStatus::IterationCapReached) => {
                (StudioIcon::Warning, t.warn, t.warn_well, t.warn.alpha(0.45))
            }
            Some(SubagentTerminalStatus::Failed) => {
                (StudioIcon::Error, t.err, t.err_well, t.err.alpha(0.45))
            }
            Some(SubagentTerminalStatus::Cancelled) => {
                (StudioIcon::Minus, t.ink_muted, t.faint, t.grid_minor)
            }
        };

        let card_id_toggle = card.id.clone();
        let card_id_stop = card.id.clone();
        let ticker = card
            .summary_line
            .clone()
            .or_else(|| card.active_tool.clone())
            .unwrap_or_else(|| {
                if running {
                    "Thinking…".to_string()
                } else {
                    card.status_label().to_string()
                }
            });
        let telemetry = card.telemetry_label();

        div()
            .id(SharedString::from(format!("agent-card-{}", card.id)))
            .w_full()
            .rounded(px(RADIUS_SM))
            .bg(if expanded { t.elevated } else { t.faint })
            .border_1()
            .border_color(border_color)
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(
                div()
                    .id(SharedString::from(format!("agent-card-header-{}", card.id)))
                    .p(px(10.0))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.surface_hover))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.bridge
                            .update(cx, |b, cx| b.toggle_focused_subagent(&card_id_toggle, cx));
                    }))
                    // Row 1: Mission headline + Stop button (if running)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon(
                                        if expanded {
                                            StudioIcon::ChevronDown
                                        } else {
                                            StudioIcon::ChevronRight
                                        },
                                        11.0,
                                        t.ink_muted,
                                    ))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(12.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child(card.mission.clone()),
                                    ),
                            )
                            .when(running && !card.stop_requested, |row| {
                                row.child(
                                    StudioButton::new(
                                        SharedString::from(format!("agent-card-stop-{}", card.id)),
                                        "Stop",
                                        t,
                                        ButtonVariant::Danger,
                                        Some(StudioIcon::Stop),
                                        false,
                                    )
                                    .h(px(20.0))
                                    .px(px(6.0))
                                    .text_size(px(10.5))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.bridge.update(cx, |b, cx| {
                                                let _ = b.cancel_subagent(&card_id_stop, cx);
                                            });
                                        },
                                    )),
                                )
                            }),
                    )
                    // Row 2: Policy pill + Status pill + CommitMono tnum telemetry
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(5.0))
                            .child(
                                div()
                                    .px(px(6.0))
                                    .py(px(1.5))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(t.surface)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_secondary)
                                    .child(card.policy_label()),
                            )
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
                                    .child(card.status_label()),
                            )
                            .child(
                                div()
                                    .ml_auto()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(10.5))
                                    .text_color(t.ink_muted)
                                    .child(telemetry),
                            ),
                    )
                    // Row 3: Live activity ticker
                    .child(
                        div()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(if running {
                                t.ink_secondary
                            } else if matches!(card.status, Some(SubagentTerminalStatus::Failed)) {
                                t.err
                            } else {
                                t.ink_muted
                            })
                            .child(ticker),
                    ),
            )
            // Isolated mini-transcript drill-down
            .when(expanded, |el| {
                el.child(
                    div()
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .bg(t.surface)
                        .p(px(8.0))
                        .flex()
                        .flex_col()
                        .gap(px(5.0))
                        .when_some(
                            card.summary.as_deref().filter(|s| !s.trim().is_empty()),
                            |body, summary| {
                                body.child(
                                    div()
                                        .p(px(7.0))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.faint)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .text_size(px(11.0))
                                        .text_color(t.ink_primary)
                                        .child(summary.to_string()),
                                )
                            },
                        )
                        .when(card.logs.is_empty(), |body| {
                            body.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(t.ink_muted)
                                    .child("No tool calls recorded yet."),
                            )
                        })
                        .children(card.logs.iter().map(|entry| {
                            let (label_color, prefix) = match entry.kind {
                                SubagentLogKind::Status => (t.ink_muted, "·"),
                                SubagentLogKind::ToolCall => (t.pyrite, "›"),
                                SubagentLogKind::ToolResult => {
                                    if entry.is_err {
                                        (t.err, "!")
                                    } else {
                                        (t.ok, "✓")
                                    }
                                }
                                SubagentLogKind::Summary => {
                                    (if entry.is_err { t.err } else { t.ink_bright }, "■")
                                }
                            };
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(px(5.0))
                                        .font_family(FONT_MONO)
                                        .text_size(px(10.5))
                                        .child(div().text_color(label_color).child(prefix))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(if entry.is_err {
                                                    t.err
                                                } else {
                                                    t.ink_secondary
                                                })
                                                .child(entry.label.clone()),
                                        ),
                                )
                                .when_some(entry.detail.as_ref(), |col, detail| {
                                    col.child(
                                        div()
                                            .pl(px(12.0))
                                            .font_family(FONT_MONO)
                                            .text_size(px(10.0))
                                            .text_color(if entry.is_err {
                                                t.err
                                            } else {
                                                t.ink_muted
                                            })
                                            .child(detail.clone()),
                                    )
                                })
                        })),
                )
            })
            .into_any_element()
    }

    fn render_tasks_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let (todos, plan_phase, plan_title, is_streaming, terminals) =
            self.bridge.read_with(cx, |b, _| {
                let (todos, plan_phase, plan_title) = match b.active_session() {
                    Some(s) => (
                        s.todos.clone(),
                        s.plan_phase,
                        s.plan.as_ref().and_then(|p| p.summary.clone()),
                    ),
                    None => (Vec::new(), PlanPhaseDto::default(), None),
                };
                let terminals: Vec<(String, String, Option<i32>)> = b
                    .terminals
                    .iter()
                    .map(|term| (term.terminal_id.clone(), term.title.clone(), term.exit_code))
                    .collect();
                (
                    todos,
                    plan_phase,
                    plan_title,
                    b.is_active_turn_running(),
                    terminals,
                )
            });

        let has_plan = matches!(plan_phase, PlanPhaseDto::Planning) || plan_title.is_some();
        if todos.is_empty() && !has_plan && terminals.is_empty() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::Check,
                    "No active tasks",
                    "Session todos, active plans, and background terminal runs appear here.",
                    None,
                ))
                .into_any_element();
        }

        let done_count = todos
            .iter()
            .filter(|td| td.status == TodoStatusDto::Completed)
            .count();

        div()
            .id("inspector-tasks-scroll")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .p(px(10.0))
            .flex()
            .flex_col()
            .gap(px(12.0))
            .when(has_plan, |col| {
                col.child(
                    div()
                        .p(px(8.0))
                        .rounded(px(RADIUS_SM))
                        .bg(t.faint)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(4.0))
                        .child(
                            div()
                                .text_size(px(10.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.pyrite)
                                .child(format!("PLAN · {:?}", plan_phase).to_ascii_uppercase()),
                        )
                        .when_some(plan_title, |box_el, summary| {
                            box_el.child(
                                div()
                                    .text_size(px(11.5))
                                    .text_color(t.ink_primary)
                                    .child(summary),
                            )
                        }),
                )
            })
            .when(!todos.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(10.5))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_muted)
                                        .child("CHECKLIST"),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(10.5))
                                        .text_color(t.ink_muted)
                                        .child(format!("{done_count}/{}", todos.len())),
                                ),
                        )
                        .children(todos.into_iter().enumerate().map(|(idx, todo)| {
                            let todo_id = todo.id.clone();
                            let is_active_running =
                                todo.status == TodoStatusDto::InProgress && is_streaming;
                            let is_interrupted =
                                todo.status == TodoStatusDto::InProgress && !is_streaming;

                            if is_active_running {
                                let rail_id =
                                    SharedString::from(format!("task-active-rail-{idx}-{todo_id}"));
                                let dot_id =
                                    SharedString::from(format!("task-active-dot-{idx}-{todo_id}"));
                                let pulse_anim = || {
                                    Animation::new(Duration::from_millis(1200))
                                        .repeat_synced()
                                        .with_easing(ease_in_out)
                                };
                                return div()
                                    .id(SharedString::from(format!("task-row-{idx}-{todo_id}")))
                                    .debug_selector(move || format!("task-row-active-{todo_id}"))
                                    .relative()
                                    .overflow_hidden()
                                    .pl(px(10.0))
                                    .pr(px(8.0))
                                    .py(px(7.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_major)
                                    .flex()
                                    .items_start()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .id(rail_id.clone())
                                            .absolute()
                                            .left_0()
                                            .top_0()
                                            .bottom_0()
                                            .w(px(2.0))
                                            .bg(t.pyrite)
                                            .with_animation(rail_id, pulse_anim(), |el, delta| {
                                                let wave = 0.5
                                                    - 0.5 * (delta * std::f32::consts::TAU).cos();
                                                el.opacity(0.45 + 0.55 * wave)
                                            }),
                                    )
                                    .child(
                                        div()
                                            .w(px(12.0))
                                            .h(px(16.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                div()
                                                    .id(dot_id.clone())
                                                    .w(px(6.0))
                                                    .h(px(6.0))
                                                    .rounded_full()
                                                    .bg(t.pyrite)
                                                    .with_animation(
                                                        dot_id,
                                                        pulse_anim(),
                                                        |el, delta| {
                                                            let wave = 0.5
                                                                - 0.5
                                                                    * (delta
                                                                        * std::f32::consts::TAU)
                                                                        .cos();
                                                            let sz = 5.0 + 1.8 * wave;
                                                            el.w(px(sz))
                                                                .h(px(sz))
                                                                .opacity(0.4 + 0.6 * wave)
                                                        },
                                                    ),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(11.5))
                                            .line_height(px(16.0))
                                            .text_color(t.ink_bright)
                                            .child(todo.title),
                                    )
                                    .into_any_element();
                            }

                            if is_interrupted {
                                return div()
                                    .id(SharedString::from(format!("task-row-{idx}-{todo_id}")))
                                    .debug_selector(move || {
                                        format!("task-row-interrupted-{todo_id}")
                                    })
                                    .relative()
                                    .overflow_hidden()
                                    .pl(px(10.0))
                                    .pr(px(8.0))
                                    .py(px(7.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.faint)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .flex()
                                    .items_start()
                                    .gap(px(7.0))
                                    .child(
                                        div()
                                            .absolute()
                                            .left_0()
                                            .top_0()
                                            .bottom_0()
                                            .w(px(2.0))
                                            .bg(t.warn.alpha(0.55)),
                                    )
                                    .child(
                                        // Calm static pause bars — never appears still executing.
                                        div()
                                            .w(px(12.0))
                                            .h(px(16.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .gap(px(2.0))
                                            .child(
                                                div()
                                                    .w(px(1.5))
                                                    .h(px(7.0))
                                                    .rounded_full()
                                                    .bg(t.warn.alpha(0.85)),
                                            )
                                            .child(
                                                div()
                                                    .w(px(1.5))
                                                    .h(px(7.0))
                                                    .rounded_full()
                                                    .bg(t.warn.alpha(0.85)),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(px(11.5))
                                            .line_height(px(16.0))
                                            .text_color(t.ink_secondary)
                                            .child(todo.title),
                                    )
                                    .into_any_element();
                            }

                            let (ic, col_color) = match todo.status {
                                TodoStatusDto::Completed => (StudioIcon::Check, t.ok),
                                TodoStatusDto::Pending => (StudioIcon::Minus, t.ink_muted),
                                TodoStatusDto::Blocked => (StudioIcon::Warning, t.warn),
                                TodoStatusDto::InProgress => unreachable!(),
                            };
                            div()
                                .id(SharedString::from(format!("task-row-{idx}-{todo_id}")))
                                .pl(px(10.0))
                                .pr(px(8.0))
                                .py(px(7.0))
                                .rounded(px(RADIUS_2))
                                .bg(t.faint)
                                .border_1()
                                .border_color(t.grid_minor)
                                .flex()
                                .items_start()
                                .gap(px(7.0))
                                .child(
                                    div()
                                        .w(px(12.0))
                                        .h(px(16.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(ic, 11.5, col_color)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .text_size(px(11.5))
                                        .line_height(px(16.0))
                                        .text_color(if todo.status == TodoStatusDto::Completed {
                                            t.ink_muted
                                        } else {
                                            t.ink_primary
                                        })
                                        .child(todo.title),
                                )
                                .into_any_element()
                        })),
                )
            })
            .when(!terminals.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child("COMMANDS"),
                        )
                        .children(terminals.into_iter().enumerate().map(
                            |(i, (tid, title, exit_code))| {
                                let status_text = match exit_code {
                                    None => "running".to_string(),
                                    Some(0) => "exit 0".to_string(),
                                    Some(code) => format!("exit {code}"),
                                };
                                let status_color = match exit_code {
                                    None => t.pyrite,
                                    Some(0) => t.ok,
                                    Some(_) => t.err,
                                };
                                div()
                                    .id(("inspector-term-row", i))
                                    .p(px(7.0))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.faint)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let tid = tid.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            b.active_terminal_id = Some(tid);
                                            b.bottom_dock_tab = BottomDockTab::Terminal;
                                            b.agents_bottom_drawer_open = true;
                                            cx.notify();
                                        });
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.0))
                                            .min_w_0()
                                            .flex_1()
                                            .child(icon(
                                                StudioIcon::Terminal,
                                                11.5,
                                                t.ink_secondary,
                                            ))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(11.0))
                                                    .text_color(t.ink_primary)
                                                    .child(title),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(10.0))
                                            .text_color(status_color)
                                            .child(status_text),
                                    )
                            },
                        )),
                )
            })
            .into_any_element()
    }

    fn render_changes_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let has_preview = self.bridge.read_with(cx, |b, _| b.file_preview.is_some());
        if has_preview {
            return self.file_preview_pane.clone().into_any_element();
        }
        let selected_diff = self.bridge.read_with(cx, |b, _| {
            b.agents_selected_diff.as_ref().map(|(path, staged)| {
                let rows = b
                    .diff_for(path, *staged)
                    .map(|d| {
                        if !d.file_diff.is_empty() || d.file_diff.truncated {
                            flatten_file_diff(&d.file_diff)
                        } else {
                            parse_unified_diff(&d.fallback_unified)
                        }
                    })
                    .unwrap_or_default();
                (path.clone(), *staged, rows)
            })
        });

        if let Some((path, staged, rows)) = selected_diff {
            let back_btn = StudioButton::new(
                "agents-diff-back-btn",
                "Back",
                t,
                ButtonVariant::Ghost,
                Some(StudioIcon::Close),
                false,
            )
            .h(px(22.0))
            .px(px(6.0))
            .on_click(cx.listener(|this, _, _, cx| {
                this.bridge.update(cx, |b, cx| b.clear_agents_diff(cx));
            }))
            .into_any_element();
            return render_diff_panel("agents-inline-diff", &path, staged, rows, t, Some(back_btn));
        }

        self.git_pane.clone().into_any_element()
    }

    fn render_files_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let has_project = self.bridge.read_with(cx, |b, _| b.file_tree.root.is_some());
        if !has_project {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(16.0))
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::Folder,
                    "Scratch workspace",
                    "No project folder is open. Open a folder from the Editor window to browse files here.",
                    None,
                ))
                .into_any_element();
        }
        self.explorer_pane.clone().into_any_element()
    }
}

impl Render for InspectorPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (
            t,
            active_tab,
            width_px,
            running_subagents,
            changed_count,
            todos_open_count,
            subagents,
            focused_id,
        ) = self.bridge.read_with(cx, |b, _| {
            let list: Vec<SubagentCardState> = b.session_subagents().into_iter().cloned().collect();
            let running = list.iter().filter(|s| s.is_running()).count();
            let todos_open = b
                .active_session()
                .map(|s| {
                    s.todos
                        .iter()
                        .filter(|td| td.status != TodoStatusDto::Completed)
                        .count()
                })
                .unwrap_or(0);
            (
                b.theme(),
                b.inspector_tab,
                b.inspector_width_px,
                running,
                b.git_entries.len(),
                todos_open,
                list,
                b.focused_subagent_id.clone(),
            )
        });

        let body = match active_tab {
            InspectorTab::Agents => self.render_agents_tab(subagents, focused_id, t, cx),
            InspectorTab::Tasks => self.render_tasks_tab(t, cx),
            InspectorTab::Changes => self.render_changes_tab(t, cx),
            InspectorTab::Files => self.render_files_tab(t, cx),
        };

        div()
            .id("agents-right-inspector")
            .w(px(width_px))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_l_1()
            .border_color(t.grid_major)
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                if this.resizing && ev.pressed_button == Some(MouseButton::Left) {
                    let dx = f32::from(ev.position.x) - this.drag_start_x;
                    let next_w = this.drag_start_width - dx;
                    this.bridge
                        .update(cx, |b, cx| b.set_inspector_width(next_w, cx));
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    if this.resizing {
                        this.resizing = false;
                        cx.notify();
                    }
                }),
            )
            // Left resize handle
            .child(
                div()
                    .id("inspector-resize-handle")
                    .w(px(4.0))
                    .h_full()
                    .flex_shrink_0()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .hover(|s| s.bg(t.pyrite.alpha(0.35)))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.resizing = true;
                            this.drag_start_x = f32::from(ev.position.x);
                            this.drag_start_width = width_px;
                            cx.notify();
                        }),
                    ),
            )
            // Inspector content column
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_tab_bar(
                        active_tab,
                        running_subagents,
                        changed_count,
                        todos_open_count,
                        t,
                        cx,
                    ))
                    .child(body),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, size, Bounds, WindowBounds, WindowOptions};
    use skarn_protocol::{
        AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentStateDto, RequestId, SessionId,
        TodoDto, TurnId,
    };

    fn make_session(
        sid: &SessionId,
        turn: &str,
        running: bool,
        todos: Vec<TodoDto>,
    ) -> AgentSessionLiveDto {
        let req = RequestId::new(format!("req_{turn}")).expect("req");
        let turn_id = TurnId::new(turn).expect("turn");
        AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Task test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::AskBeforeChanges,
            durable: true,
            active_request_id: running.then_some(req.clone()),
            active_turn_id: Some(turn_id.clone()),
            state: running.then(|| AgentStateDto {
                request_id: req,
                session_id: sid.clone(),
                turn_id,
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: PlanPhaseDto::default(),
            plan: None,
            todos,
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
        }
    }

    fn make_todo(id: &str, title: &str, status: TodoStatusDto) -> TodoDto {
        TodoDto {
            id: id.into(),
            title: title.into(),
            status,
            active_form: None,
            updated_at: 1,
        }
    }

    #[gpui::test]
    async fn auto_open_tasks_once_per_turn_and_respects_manual_dismiss(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_auto_tasks").expect("sid");

        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
        bridge.update(cx, |b, _| {
            b.snapshot.sessions = vec![make_session(&sid, "t1", true, Vec::new())];
            b.active_session_id = Some(sid.clone());
            b.inspector_open = false;
            b.inspector_tab = InspectorTab::Agents;
            b.auto_open_task_list = true;
            b.seed_task_auto_open_state();
        });

        // 1. 0 -> 3 tasks during an active turn auto-opens Right Inspector to Tasks.
        bridge.update(cx, |b, _| {
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::InProgress),
                    make_todo("2", "Update inspector", TodoStatusDto::Pending),
                    make_todo("3", "Verify gates", TodoStatusDto::Pending),
                ],
            )];
            assert!(b.sync_auto_open_task_list());
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Tasks);
        });

        // 2. Manual close during same turn is NOT overridden on status ticks.
        bridge.update(cx, |b, cx| {
            b.close_inspector(cx);
            assert!(!b.inspector_open);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::Completed),
                    make_todo("2", "Update inspector", TodoStatusDto::InProgress),
                    make_todo("3", "Verify gates", TodoStatusDto::Pending),
                ],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert!(!b.inspector_open);
        });

        // 3. Switching to Changes during same turn is NOT stolen back to Tasks.
        bridge.update(cx, |b, cx| {
            b.set_inspector_tab(InspectorTab::Changes, cx);
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Changes);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::Completed),
                    make_todo("2", "Update inspector", TodoStatusDto::Completed),
                    make_todo("3", "Verify gates", TodoStatusDto::InProgress),
                ],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert_eq!(b.inspector_tab, InspectorTab::Changes);
        });

        // 4. Fresh checklist in a new turn opens Tasks again (unless toggle is disabled).
        bridge.update(cx, |b, cx| {
            b.close_inspector(cx);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t2",
                true,
                vec![make_todo("4", "Follow-up audit", TodoStatusDto::InProgress)],
            )];
            assert!(b.sync_auto_open_task_list());
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Tasks);

            // Opting out prevents auto-opening on subsequent new turns.
            b.set_auto_open_task_list(false, cx);
            b.close_inspector(cx);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t3",
                true,
                vec![make_todo(
                    "5",
                    "Skipped auto-open",
                    TodoStatusDto::InProgress,
                )],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert!(!b.inspector_open);
        });
    }

    #[gpui::test]
    async fn active_task_row_animates_only_while_turn_is_running(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_task_anim").expect("sid");
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(420.0), px(640.0)),
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![make_session(
                                &sid_for_open,
                                "t_anim",
                                true,
                                vec![
                                    make_todo("1", "Completed step", TodoStatusDto::Completed),
                                    make_todo("2", "Running step", TodoStatusDto::InProgress),
                                    make_todo("3", "Queued step", TodoStatusDto::Pending),
                                ],
                            )];
                            b.active_session_id = Some(sid_for_open.clone());
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Tasks;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, cx))
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("task-row-active-2").is_some(),
            "in_progress task must render animated active card while streaming"
        );
        assert!(vcx.debug_bounds("task-row-interrupted-2").is_none());

        // Turn stops / fails while task 2 is still `in_progress` -> calm interrupted state.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.snapshot.sessions = vec![make_session(
                    &sid,
                    "t_anim",
                    false,
                    vec![
                        make_todo("1", "Completed step", TodoStatusDto::Completed),
                        make_todo("2", "Running step", TodoStatusDto::InProgress),
                        make_todo("3", "Queued step", TodoStatusDto::Pending),
                    ],
                )];
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("task-row-active-2").is_none(),
            "aborted in_progress task must stop animating immediately"
        );
        assert!(
            vcx.debug_bounds("task-row-interrupted-2").is_some(),
            "aborted in_progress task must render muted interrupted state"
        );
    }
}
