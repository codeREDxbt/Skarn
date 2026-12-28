//! Studio v3 Dockable Right Multi-Tab Inspector (`Agents | Tasks | Changes | Files | Terminal`).
//!
//! Replaces the single-purpose right-side `Changes` drawer inside `AgentsWindow`
//! with a calm, matte, hairline-divided inspector panel spanning all 3 mineral
//! themes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    canvas, div, ease_in_out, prelude::*, px, Animation, AnimationExt, AnyElement, Context,
    CursorStyle, Entity, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    Render, SharedString, Window,
};
use skarn_protocol::{PlanPhaseDto, SubagentTerminalStatus, TodoDto, TodoStatusDto};

use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::explorer_pane::ExplorerPaneView;
use crate::file_preview_pane::FilePreviewPaneView;
use crate::git_pane::GitPaneView;
use crate::runtime_bridge::{
    InspectorTab, RuntimeBridge, SubagentCardState, SubagentLogKind, INSPECTOR_MIN_WIDTH_PX,
    TRANSCRIPT_MIN_WIDTH_PX,
};
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{
    lh_ui, tabular_nums, StudioTheme, FONT_MONO, PANE_HEADER_H, RADIUS_2, RADIUS_PILL, RADIUS_SM,
    SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{
    icon, spinner_icon, studio_tooltip, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon,
    ICON_SM, ICON_XS,
};

/// Returns `true` strictly when an active todo row should pulse opacity.
#[inline]
pub(crate) const fn todo_row_is_animating(
    status: TodoStatusDto,
    is_streaming: bool,
    reduce_motion: bool,
) -> bool {
    matches!(status, TodoStatusDto::InProgress) && is_streaming && !reduce_motion
}

/// Human-readable header label for [`PlanPhaseDto`] (zero raw `Debug` output).
pub(crate) const fn plan_phase_label(phase: PlanPhaseDto) -> &'static str {
    match phase {
        PlanPhaseDto::Planning => "PLAN · PLANNING",
        PlanPhaseDto::Executing => "PLAN · EXECUTING",
    }
}

/// Shared Studio v3 todo checklist row used by both the Right Inspector `Tasks`
/// tab and the Composer's Active Task Mini-Popover.
pub(crate) fn render_todo_row(
    id_prefix: &str,
    idx: usize,
    todo: &TodoDto,
    is_streaming: bool,
    reduce_motion: bool,
    t: StudioTheme,
) -> AnyElement {
    let todo_id = todo.id.clone();
    let is_active_running = todo.status == TodoStatusDto::InProgress && is_streaming;
    let is_interrupted = todo.status == TodoStatusDto::InProgress && !is_streaming;

    if is_active_running {
        let animate = todo_row_is_animating(todo.status, is_streaming, reduce_motion);
        let rail_id = SharedString::from(format!("{id_prefix}-active-rail-{idx}-{todo_id}"));
        let dot_id = SharedString::from(format!("{id_prefix}-active-dot-{idx}-{todo_id}"));
        let pulse_anim = || {
            Animation::new(Duration::from_millis(1200))
                .repeat_synced()
                .with_easing(ease_in_out)
        };
        let rail = div()
            .id(rail_id.clone())
            .absolute()
            .left_0()
            .top_0()
            .bottom_0()
            .w(px(2.0))
            .bg(t.pyrite);
        let rail = if animate {
            rail.with_animation(rail_id, pulse_anim(), |el, delta| {
                let wave = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
                el.opacity(0.45 + 0.55 * wave)
            })
            .into_any_element()
        } else {
            rail.into_any_element()
        };
        let dot = div()
            .id(dot_id.clone())
            .w(px(6.0))
            .h(px(6.0))
            .rounded(px(RADIUS_PILL))
            .bg(t.pyrite);
        let dot = if animate {
            // Opacity-only pulse: zero layout geometry (`w`/`h`) churn during streaming.
            dot.with_animation(dot_id, pulse_anim(), |el, delta| {
                let wave = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
                el.opacity(0.4 + 0.6 * wave)
            })
            .into_any_element()
        } else {
            dot.into_any_element()
        };
        return div()
            .id(SharedString::from(format!(
                "{id_prefix}-row-{idx}-{todo_id}"
            )))
            .debug_selector(move || format!("{id_prefix}-row-active-{todo_id}"))
            .relative()
            .flex_shrink_0()
            .overflow_hidden()
            .pl(px(SPACE_3))
            .pr(px(SPACE_2))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_2))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_major)
            .flex()
            .items_start()
            .gap(px(SPACE_2))
            .child(rail)
            .child(
                div()
                    .w(px(12.0))
                    .h(px(16.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(dot),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(TYPE_META))
                    .line_height(lh_ui(TYPE_META))
                    .text_color(t.ink_bright)
                    .child(todo.title.clone()),
            )
            .into_any_element();
    }

    if is_interrupted {
        return div()
            .id(SharedString::from(format!(
                "{id_prefix}-row-{idx}-{todo_id}"
            )))
            .debug_selector(move || format!("{id_prefix}-row-interrupted-{todo_id}"))
            .relative()
            .flex_shrink_0()
            .overflow_hidden()
            .pl(px(SPACE_3))
            .pr(px(SPACE_2))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_2))
            .bg(t.faint)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .items_start()
            .gap(px(SPACE_2))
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
                    .gap(px(SPACE_HALF))
                    .child(
                        div()
                            .w(px(1.5))
                            .h(px(7.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.warn.alpha(0.85)),
                    )
                    .child(
                        div()
                            .w(px(1.5))
                            .h(px(7.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.warn.alpha(0.85)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(px(TYPE_META))
                    .line_height(lh_ui(TYPE_META))
                    .text_color(t.ink_secondary)
                    .child(todo.title.clone()),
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
        .id(SharedString::from(format!(
            "{id_prefix}-row-{idx}-{todo_id}"
        )))
        .flex_shrink_0()
        .pl(px(SPACE_3))
        .pr(px(SPACE_2))
        .py(px(SPACE_2))
        .rounded(px(RADIUS_2))
        .bg(t.faint)
        .border_1()
        .border_color(t.grid_minor)
        .flex()
        .items_start()
        .gap(px(SPACE_2))
        .child(
            div()
                .w(px(12.0))
                .h(px(16.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(icon(ic, ICON_SM, col_color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(TYPE_META))
                .line_height(lh_ui(TYPE_META))
                .text_color(if todo.status == TodoStatusDto::Completed {
                    t.ink_muted
                } else {
                    t.ink_primary
                })
                .child(todo.title.clone()),
        )
        .into_any_element()
}

struct PaneTooltip {
    text: &'static str,
    t: StudioTheme,
}

impl Render for PaneTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_2))
            .bg(self.t.elevated)
            .border_1()
            .border_color(self.t.grid_major)
            .text_size(px(TYPE_BADGE))
            .text_color(self.t.ink_primary)
            .child(self.text)
    }
}

pub struct InspectorPaneView {
    bridge: Entity<RuntimeBridge>,
    git_pane: Entity<GitPaneView>,
    explorer_pane: Entity<ExplorerPaneView>,
    file_preview_pane: Entity<FilePreviewPaneView>,
    terminal_pane: Entity<TerminalPaneView>,
    last_observer_key: u64,
    width_spring: SpringValue,
    width_spring_initialized: bool,
    /// Optional `(outer_clip_w, pinned_inner_w)` supplied by `AgentsWindow` so the
    /// Right Inspector shares the exact zero-reflow clip-container architecture as
    /// `SidebarView` without double-springing.
    animated_clip_px: Option<(f32, f32)>,
    tab_indicator_x: SpringValue,
    tab_indicator_w: SpringValue,
    tab_indicator_initialized: bool,
    last_effective_tab: Option<InspectorTab>,
    tab_strip_left: Rc<Cell<f32>>,
    tab_bounds: Rc<RefCell<HashMap<InspectorTab, (f32, f32)>>>,
    motion_clock: FrameTickClock,
}

impl InspectorPaneView {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        git_pane: Entity<GitPaneView>,
        terminal_pane: Entity<TerminalPaneView>,
        cx: &mut Context<Self>,
    ) -> Self {
        let explorer_pane = cx.new(|cx| ExplorerPaneView::new_inline_preview(bridge.clone(), cx));
        let file_preview_pane = cx.new(|cx| FilePreviewPaneView::new(bridge.clone(), cx));
        let initial_observer_key = bridge.read(cx).inspector_observer_key();
        let initial_width = bridge.read(cx).inspector_width_px;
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
            terminal_pane,
            last_observer_key: initial_observer_key,
            width_spring: SpringValue::new(initial_width, SpringConfig::PANEL),
            width_spring_initialized: false,
            animated_clip_px: None,
            tab_indicator_x: SpringValue::new(0.0, SpringConfig::SNAPPY.with_eps(0.25, 10.0)),
            tab_indicator_w: SpringValue::new(0.0, SpringConfig::SNAPPY.with_eps(0.25, 10.0)),
            tab_indicator_initialized: false,
            last_effective_tab: None,
            tab_strip_left: Rc::new(Cell::new(0.0)),
            tab_bounds: Rc::new(RefCell::new(HashMap::new())),
            motion_clock: FrameTickClock::new(),
        }
    }

    /// Override outer clip width and pinned inner content width during `AgentsWindow`'s
    /// `PANEL` spring open/close transition (zero reflow on tabs, diffs, previews, or terminal).
    pub fn set_animated_clip(&mut self, clip: Option<(f32, f32)>) {
        self.animated_clip_px =
            clip.map(|(outer_w, inner_w)| (outer_w.max(0.0), inner_w.max(INSPECTOR_MIN_WIDTH_PX)));
    }

    #[cfg(test)]
    pub(crate) fn animated_clip_snapshot(&self) -> Option<(f32, f32)> {
        self.animated_clip_px
    }

    #[cfg(test)]
    pub(crate) fn active_animation_count(&self) -> usize {
        usize::from(!self.width_spring.is_settled())
            + usize::from(!self.tab_indicator_x.is_settled() || !self.tab_indicator_w.is_settled())
    }

    #[cfg(test)]
    pub(crate) fn tab_indicator_snapshot(&self) -> (f32, f32, f32, f32) {
        (
            self.tab_indicator_x.value,
            self.tab_indicator_x.target,
            self.tab_indicator_w.value,
            self.tab_indicator_w.target,
        )
    }

    #[cfg(test)]
    pub(crate) fn width_spring_snapshot(&self) -> (f32, f32) {
        (self.width_spring.value, self.width_spring.target)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tab_bar(
        &self,
        active_tab: InspectorTab,
        is_expanded: bool,
        has_subagents: bool,
        running_subagents: usize,
        changed_count: usize,
        todos_open_count: usize,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let make_tab =
            |tab: InspectorTab, label: String, badge_active: bool, cx: &mut Context<Self>| {
                let active = active_tab == tab;
                let sel_name = format!("inspector-tab-{}", tab.label().to_ascii_lowercase());
                let strip_left = self.tab_strip_left.clone();
                let tab_bounds_map = self.tab_bounds.clone();
                div()
                    .id(SharedString::from(sel_name.clone()))
                    .debug_selector(move || sel_name.clone())
                    .relative()
                    .h(px(26.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface_hover))
                    .active(|s| s.bg(t.surface_active))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .flex_shrink_0()
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_META))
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
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.bridge.update(cx, |b, cx| b.set_inspector_tab(tab, cx));
                        if tab == InspectorTab::Terminal {
                            this.terminal_pane.update(cx, |term, cx| {
                                term.ensure_initial_terminal(cx);
                                term.focus(window, cx);
                            });
                        }
                    }))
                    .when(badge_active && tab == InspectorTab::Agents, |el| {
                        el.child(spinner_icon(
                            "inspector-agents-tab-spinner",
                            ICON_XS,
                            t.pyrite,
                            true,
                            cx.reduce_motion(),
                        ))
                    })
                    .child(label)
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                let rel_x =
                                    (f32::from(bounds.origin.x) - strip_left.get()).max(0.0);
                                let w = f32::from(bounds.size.width).max(0.0);
                                tab_bounds_map.borrow_mut().insert(tab, (rel_x, w));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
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
        let terminal_btn = make_tab(InspectorTab::Terminal, "Terminal".to_string(), false, cx);

        let strip_left_probe = self.tab_strip_left.clone();
        let show_indicator = self.tab_indicator_w.value > 1.0;
        let ind_x = self.tab_indicator_x.value;
        let ind_w = self.tab_indicator_w.value;

        div()
            .id("inspector-tab-bar")
            .h(px(PANE_HEADER_H))
            .px(px(SPACE_2))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.grid_minor)
            .bg(t.surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_1))
            .child(
                div()
                    .id("inspector-tab-strip-scroll")
                    .relative()
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_HALF))
                    .min_w_0()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .child(
                        canvas(
                            move |bounds, _, _| {
                                strip_left_probe.set(f32::from(bounds.origin.x));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .when(has_subagents, |el| el.child(agents_btn))
                    .child(tasks_btn)
                    .child(changes_btn)
                    .child(files_btn)
                    .child(terminal_btn)
                    .when(show_indicator, |el| {
                        el.child(
                            div()
                                .id("inspector-tab-indicator")
                                .debug_selector(|| "inspector-tab-indicator".to_string())
                                .absolute()
                                .bottom_0()
                                .left(px(ind_x))
                                .w(px(ind_w))
                                .h(px(1.5))
                                .bg(t.pyrite),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_HALF))
                    .flex_shrink_0()
                    .child({
                        let expand_tooltip = if is_expanded {
                            "Restore pane"
                        } else {
                            "Expand pane"
                        };
                        let expand_icon = if is_expanded {
                            StudioIcon::Minimize2
                        } else {
                            StudioIcon::Maximize2
                        };
                        StudioButton::icon_only(
                            "inspector-expand-btn",
                            t,
                            expand_icon,
                            22.0,
                            if is_expanded {
                                t.ink_bright
                            } else {
                                t.ink_muted
                            },
                            t.surface_hover,
                        )
                        .debug_selector(|| "inspector-expand-btn".to_string())
                        .when(is_expanded, |b| b.bg(t.surface_hover))
                        .tooltip(move |_, cx| {
                            cx.new(|_| PaneTooltip {
                                text: expand_tooltip,
                                t,
                            })
                            .into()
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            let vp_w = f32::from(window.viewport_size().width);
                            this.bridge.update(cx, |b, cx| {
                                b.toggle_inspector_expanded_for_viewport(vp_w, cx);
                            });
                        }))
                    })
                    .child(
                        StudioButton::icon_only(
                            "inspector-close-btn",
                            t,
                            StudioIcon::Close,
                            22.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Close inspector (Ctrl+Shift+I)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.close_inspector(cx));
                        })),
                    ),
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
                .p(px(SPACE_4))
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::Spark,
                    "No active agents",
                    "Spawned agents appear here with live progress and logs.",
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
            .p(px(SPACE_2))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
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
                    .p(px(SPACE_3))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.surface_hover))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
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
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .min_w_0()
                                    .flex_1()
                                    .child(icon(
                                        if expanded {
                                            StudioIcon::ChevronDown
                                        } else {
                                            StudioIcon::ChevronRight
                                        },
                                        ICON_SM,
                                        t.ink_muted,
                                    ))
                                    .child(
                                        div()
                                            .min_w_0()
                                            .flex_1()
                                            .truncate()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child(card.mission.clone()),
                                    ),
                            )
                            .when(running, |row| {
                                let stopping = card.stop_requested;
                                row.child(
                                    StudioButton::new(
                                        SharedString::from(format!("agent-card-stop-{}", card.id)),
                                        if stopping { "Stopping…" } else { "Stop" },
                                        t,
                                        ButtonVariant::Danger,
                                        Some(StudioIcon::Stop),
                                        stopping,
                                    )
                                    .h(px(20.0))
                                    .px(px(SPACE_2))
                                    .text_size(px(TYPE_BADGE))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            if stopping {
                                                return;
                                            }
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
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(t.surface)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_secondary)
                                    .child(card.policy_label()),
                            )
                            .child(
                                div()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(status_bg)
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(status_color)
                                    .child(if running {
                                        spinner_icon(
                                            SharedString::from(format!(
                                                "agent-card-spinner-{}",
                                                card.id
                                            )),
                                            10.0,
                                            status_color,
                                            true,
                                            cx.reduce_motion(),
                                        )
                                    } else {
                                        icon(status_icon, ICON_XS, status_color).into_any_element()
                                    })
                                    .child(card.status_label()),
                            )
                            .child(
                                div()
                                    .ml_auto()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(telemetry),
                            ),
                    )
                    // Row 3: Live activity ticker
                    .child(
                        div()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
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
                        .p(px(SPACE_2))
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .when_some(
                            card.summary.as_deref().filter(|s| !s.trim().is_empty()),
                            |body, summary| {
                                body.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .p(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.faint)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_primary)
                                        .child(summary.to_string()),
                                )
                            },
                        )
                        .when(card.logs.is_empty(), |body| {
                            body.child(
                                div()
                                    .text_size(px(TYPE_META))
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
                                .gap(px(SPACE_HALF))
                                .child(
                                    div()
                                        .flex()
                                        .items_start()
                                        .gap(px(SPACE_1))
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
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
                                            .w_full()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .pl(px(SPACE_3))
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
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
                .p(px(SPACE_4))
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
            .p(px(SPACE_3))
            .flex()
            .flex_col()
            .gap(px(SPACE_3))
            .when(has_plan, |col| {
                col.child(
                    div()
                        .p(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(t.faint)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.pyrite)
                                .child(plan_phase_label(plan_phase)),
                        )
                        .when_some(plan_title, |box_el, summary| {
                            box_el.child(
                                div()
                                    .text_size(px(TYPE_META))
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
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    div()
                                        .text_size(px(TYPE_BADGE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_muted)
                                        .child("CHECKLIST"),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(format!("{done_count}/{}", todos.len())),
                                ),
                        )
                        .children(todos.into_iter().enumerate().map(|(idx, todo)| {
                            render_todo_row("task", idx, &todo, is_streaming, cx.reduce_motion(), t)
                        })),
                )
            })
            .when(!terminals.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .text_size(px(TYPE_BADGE))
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
                                    .p(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.faint)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let tid = tid.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            b.active_terminal_id = Some(tid);
                                            b.open_inspector_terminal(cx);
                                        });
                                        this.terminal_pane.update(cx, |term, cx| {
                                            term.focus(window, cx);
                                        });
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .min_w_0()
                                            .flex_1()
                                            .child(icon(
                                                StudioIcon::Terminal,
                                                ICON_SM,
                                                t.ink_secondary,
                                            ))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_primary)
                                                    .child(title),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_BADGE))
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
        let has_diff_preview = self.bridge.read_with(cx, |b, _| {
            b.file_preview
                .as_ref()
                .is_some_and(|p| p.mode == crate::runtime_bridge::FilePreviewMode::Diff || p.staged)
        });
        if has_diff_preview {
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
            .px(px(SPACE_2))
            .on_click(cx.listener(|this, _, _, cx| {
                this.bridge.update(cx, |b, cx| b.clear_agents_diff(cx));
            }))
            .into_any_element();
            return render_diff_panel("agents-inline-diff", &path, staged, rows, t, Some(back_btn));
        }

        self.git_pane.clone().into_any_element()
    }

    fn render_files_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let has_preview = self.bridge.read_with(cx, |b, _| b.file_preview.is_some());
        if has_preview {
            return self.file_preview_pane.clone().into_any_element();
        }
        let has_project = self.bridge.read_with(cx, |b, _| b.file_tree.root.is_some());
        if !has_project {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .items_center()
                .justify_center()
                .p(px(SPACE_4))
                .child(StudioEmptyState::render(
                    t,
                    StudioIcon::Folder,
                    "Scratch workspace",
                    "No project folder is open. Open a folder to browse files here.",
                    None,
                ))
                .into_any_element();
        }
        self.explorer_pane.clone().into_any_element()
    }

    fn render_terminal_tab(&self) -> AnyElement {
        div()
            .id("inspector-terminal-pane-host")
            .debug_selector(|| "inspector-terminal-pane-host".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(self.terminal_pane.clone())
            .into_any_element()
    }
}

impl Render for InspectorPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport_w = f32::from(window.viewport_size().width);
        let (
            t,
            active_tab,
            target_width_px,
            is_expanded,
            resizing,
            running_subagents,
            changed_count,
            todos_open_count,
            subagents,
            focused_id,
            live_sidebar_w,
            telemetry,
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
                b.effective_inspector_width(viewport_w),
                b.inspector_expanded,
                b.inspector_resizing,
                running,
                b.git_entries.len(),
                todos_open,
                list,
                b.focused_subagent_id.clone(),
                b.live_sidebar_width_px(),
                b.frame_telemetry.clone(),
            )
        });

        let reduce_motion = cx.reduce_motion();
        let dt_secs = self.motion_clock.tick(cx.background_executor());

        let externally_driven = self.animated_clip_px.is_some();
        if externally_driven {
            let pinned_inner = self.animated_clip_px.unwrap().1;
            self.width_spring.snap_to(pinned_inner);
            self.width_spring_initialized = true;
        } else if !self.width_spring_initialized || resizing || reduce_motion {
            self.width_spring.snap_to(target_width_px);
            self.width_spring_initialized = true;
        } else {
            self.width_spring.set_target(target_width_px, false);
        }

        let has_subagents = !subagents.is_empty();
        let effective_tab = if active_tab == InspectorTab::Agents && !has_subagents {
            if todos_open_count > 0 {
                InspectorTab::Tasks
            } else {
                InspectorTab::Changes
            }
        } else {
            active_tab
        };

        let tab_changed = self.last_effective_tab != Some(effective_tab);
        self.last_effective_tab = Some(effective_tab);
        if let Some(&(tx, tw)) = self.tab_bounds.borrow().get(&effective_tab) {
            if !self.tab_indicator_initialized || reduce_motion {
                self.tab_indicator_x.snap_to(tx);
                self.tab_indicator_w.snap_to(tw);
                self.tab_indicator_initialized = true;
            } else if tab_changed
                || (self.tab_indicator_x.target - tx).abs() > 0.25
                || (self.tab_indicator_w.target - tw).abs() > 0.25
            {
                self.tab_indicator_x.set_target(tx, false);
                self.tab_indicator_w.set_target(tw, false);
            }
        }

        let width_active = if externally_driven {
            false
        } else if dt_secs > 0.0 {
            self.width_spring.step_dt(dt_secs)
        } else {
            !self.width_spring.is_settled()
        };
        let ind_x_active = if dt_secs > 0.0 {
            self.tab_indicator_x.step_dt(dt_secs)
        } else {
            !self.tab_indicator_x.is_settled()
        };
        let ind_w_active = if dt_secs > 0.0 {
            self.tab_indicator_w.step_dt(dt_secs)
        } else {
            !self.tab_indicator_w.is_settled()
        };
        // If we haven't measured the initial active tab yet, schedule one frame to snap indicator.
        let needs_initial_tab_measure =
            !self.tab_indicator_initialized && self.tab_bounds.borrow().is_empty();
        let active_todo_pulses = if effective_tab == InspectorTab::Tasks && !reduce_motion {
            self.bridge.read_with(cx, |b, _| {
                if !b.is_active_turn_running() {
                    return 0;
                }
                b.active_session()
                    .map(|s| {
                        s.todos
                            .iter()
                            .filter(|td| todo_row_is_animating(td.status, true, reduce_motion))
                            .count()
                    })
                    .unwrap_or(0)
            })
        } else {
            0
        };
        telemetry.set_todo_pulse_active(active_todo_pulses);
        let active_anim_count =
            usize::from(width_active) + usize::from(ind_x_active || ind_w_active);
        telemetry.set_inspector_active(active_anim_count);
        if active_anim_count > 0 || needs_initial_tab_measure {
            window.request_animation_frame();
        } else {
            self.motion_clock.reset();
        }

        // Guarantee the 480px center transcript readability floor even mid-transition
        // while the sidebar is auto-collapsing.
        let (outer_width_px, inner_width_px) =
            if let Some((outer_w, inner_w)) = self.animated_clip_px {
                (outer_w, inner_w)
            } else {
                let w = if resizing || reduce_motion {
                    target_width_px
                } else if is_expanded && viewport_w > 0.0 {
                    let live_max = (viewport_w - live_sidebar_w - TRANSCRIPT_MIN_WIDTH_PX)
                        .max(INSPECTOR_MIN_WIDTH_PX);
                    self.width_spring.value.min(live_max)
                } else {
                    self.width_spring.value
                };
                (w, w)
            };
        let drag_width_px = inner_width_px;

        let body = match effective_tab {
            InspectorTab::Agents => self.render_agents_tab(subagents, focused_id, t, cx),
            InspectorTab::Tasks => self.render_tasks_tab(t, cx),
            InspectorTab::Changes => self.render_changes_tab(t, cx),
            InspectorTab::Files => self.render_files_tab(t, cx),
            InspectorTab::Terminal => self.render_terminal_tab(),
        };

        let resize_group = SharedString::from("inspector-resize-rail-group");
        let rail_color = if resizing { t.pyrite } else { t.grid_major };
        let rail_hover_color = t.pyrite;

        let inner = div()
            .id("agents-right-inspector-inner")
            .debug_selector(|| "agents-right-inspector-inner".to_string())
            .w(px(inner_width_px))
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_row()
            .overflow_hidden()
            // Interactive 6px left resize rail with 1px matte hairline lighting up to pyrite
            .child(
                div()
                    .id("inspector-resize-handle")
                    .debug_selector(|| "inspector-resize-handle".to_string())
                    .group(resize_group.clone())
                    .w(px(6.0))
                    .h_full()
                    .flex_shrink_0()
                    .cursor(CursorStyle::ResizeLeftRight)
                    .flex()
                    .items_stretch()
                    .justify_start()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                this.bridge.update(cx, |b, cx| b.reset_inspector_width(cx));
                            } else {
                                let start_x = f32::from(ev.position.x);
                                this.bridge.update(cx, |b, cx| {
                                    b.begin_inspector_resize(start_x, drag_width_px, cx)
                                });
                            }
                        }),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h_full()
                            .bg(rail_color)
                            .group_hover(resize_group, move |s| s.bg(rail_hover_color)),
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
                        effective_tab,
                        is_expanded,
                        has_subagents,
                        running_subagents,
                        changed_count,
                        todos_open_count,
                        t,
                        cx,
                    ))
                    .child(body),
            );

        div()
            .id("agents-right-inspector")
            .debug_selector(|| "agents-right-inspector".to_string())
            .w(px(outer_width_px))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                if ev.pressed_button == Some(MouseButton::Left) {
                    let vp_w = f32::from(window.viewport_size().width);
                    let cur_x = f32::from(ev.position.x);
                    this.bridge
                        .update(cx, |b, cx| b.update_inspector_resize(cur_x, vp_w, cx));
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, cx| {
                    this.bridge.update(cx, |b, cx| b.end_inspector_resize(cx));
                }),
            )
            .child(inner)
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
    use std::sync::Arc;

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
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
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
                        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, terminal_pane, cx))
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

    #[gpui::test]
    async fn inspector_changes_commit_bar_and_open_in_editor_wiring(cx: &mut gpui::TestAppContext) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(ws.path(), &init_opts).expect("git init");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("name");
        cfg.set_str("user.email", "test@example.com")
            .expect("email");
        std::fs::write(ws.path().join("README.md"), "initial\n").expect("write");
        let repo = skarn_git::GitRepo::open(ws.path()).expect("open");
        repo.stage(&ws.path().join("README.md")).expect("stage");
        repo.commit("init").expect("commit");

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let ws_str = ws.path().to_string_lossy().to_string();
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(380.0), px(640.0)),
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Changes;
                            b.reload_git_repo_entries();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, terminal_pane, cx))
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Clean repository -> commit bar must stay hidden.
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_none(),
            "commit bar must be hidden when working tree is clean"
        );

        // Dirty repository -> commit bar and per-file Open in Editor button appear.
        std::fs::write(ws.path().join("README.md"), "updated content\n").expect("modify");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.refresh_git(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_some(),
            "commit bar must appear when changes exist"
        );

        // Clicking [Commit] with an empty message must NOT commit.
        let commit_btn = vcx
            .debug_bounds("inspector-changes-commit-btn")
            .expect("commit btn bounds");
        vcx.simulate_click(commit_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(repo.log(10, None).expect("log").len(), 1);

        // Per-file Open in Editor button routes cleanly to Editor window handoff.
        let open_btn = vcx
            .debug_bounds("inspector-change-open-editor-README.md")
            .expect("open in editor btn bounds");
        vcx.simulate_click(open_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        let (handoff_path, active_tab) = bridge.read_with(&vcx, |b, _| {
            (b.last_editor_handoff_path.clone(), b.active_tab.clone())
        });
        assert_eq!(handoff_path.as_deref(), Some("README.md"));
        assert!(matches!(
            active_tab,
            Some(crate::runtime_bridge::EditorTabKind::File(_))
        ));

        // Trust workspace, enter commit message, and commit via inspector footer strip.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.trust_active_workspace(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let input_bounds = vcx
            .debug_bounds("inspector-changes-commit-input")
            .expect("commit input bounds");
        vcx.simulate_click(input_bounds.center(), gpui::Modifiers::none());
        vcx.simulate_keystrokes("update space readme");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let commit_btn_ready = vcx
            .debug_bounds("inspector-changes-commit-btn")
            .expect("commit btn ready");
        vcx.simulate_click(commit_btn_ready.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let commits = repo.log(10, None).expect("log after commit");
        assert_eq!(commits.len(), 2, "expected commit to be created");
        assert_eq!(commits[0].summary, "update readme");
        assert!(bridge.read_with(&vcx, |b, _| b.git_entries.is_empty()));
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_none(),
            "commit bar must hide again once repo is clean"
        );
        let feedback = bridge.read_with(&vcx, |b, _| b.git_feedback.clone());
        assert_eq!(
            feedback,
            Some(Ok(format!("Committed {}", commits[0].short_id)))
        );
    }

    #[gpui::test]
    async fn agents_file_click_and_chip_open_inline_preview_without_launching_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("README.md"), "# Inline Preview\n").expect("write md");
        std::fs::write(
            ws.join("src/lib.rs"),
            "pub fn inline_ok() -> bool { true }\n",
        )
        .expect("write rs");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let ws_str = ws.to_string_lossy().into_owned();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(420.0), px(640.0)),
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
                            b.open_folder_at(ws_str.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Files;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, terminal_pane, cx))
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Clicking a file in Inspector -> Files opens inline preview (NOT Editor handoff).
        let inspector = window.root(&mut vcx).expect("inspector root");
        inspector.read_with(&vcx, |view, cx| {
            let ex = view.explorer_pane.read(cx);
            assert!(
                ex.is_inline_preview_mode(),
                "Inspector Files explorer must use inline preview mode"
            );
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_file_preview(
                    "README.md",
                    false,
                    crate::runtime_bridge::FilePreviewMode::Preview,
                    cx,
                );
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            None,
            "inline file preview must not launch Editor"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .file_preview
                .as_ref()
                .map(|fp| fp.rel_path.clone())),
            Some("README.md".to_string())
        );

        // Transcript file chip route (`open_turn_file_diff` with in_editor = false) also previews inline.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_turn_file_diff("src/lib.rs", false, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            None,
            "transcript file chip must open inline preview without launching Editor"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .file_preview
                .as_ref()
                .map(|fp| fp.rel_path.clone())),
            Some("src/lib.rs".to_string())
        );

        // Clicking explicit `Open in Editor` button in the preview header triggers `record_editor_handoff`.
        let open_btn = vcx
            .debug_bounds("file-preview-open-editor")
            .expect("Open in Editor button must render in preview header");
        vcx.simulate_click(open_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            Some("src/lib.rs".to_string()),
            "preview header Open in Editor button must record editor handoff"
        );
    }

    #[gpui::test]
    async fn inspector_terminal_tab_mounts_and_handles_input_roundtrip(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(&ws).expect("mkdir repo");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let ws_str = ws.to_string_lossy().into_owned();
        let ws_open = ws_str.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(420.0), px(640.0)),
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
                            b.open_folder_at(ws_open.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Changes;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, terminal_pane, cx))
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

        // Pre-seed a deterministic session before clicking `Terminal` so GPUI's single-thread
        // `TestScheduler` never spawns an OS ConPTY reader thread (live ConPTY spawn/echo is
        // exercised in `skarn_runtime::terminal::tests`).
        let term_id = "test-term-1".to_string();
        let tid_out = term_id.clone();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::Protocol {
                        envelope: skarn_protocol::EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            sequence: 1,
                            session_id: None,
                            request_id: None,
                            payload: skarn_protocol::FrontendEvent::TerminalCreated(
                                skarn_protocol::TerminalCreatedDto {
                                    terminal_id: term_id.clone(),
                                    shell: "pwsh".into(),
                                    cwd: ws_str.clone(),
                                },
                            ),
                        },
                    }],
                    cx,
                );
            });
        });

        // Terminal tab button renders in Right Inspector tab bar (`inspector-tab-terminal`).
        let term_tab = vcx
            .debug_bounds("inspector-tab-terminal")
            .expect("Terminal tab must render in Right Inspector");
        vcx.simulate_click(term_tab.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            InspectorTab::Terminal
        );
        assert!(
            vcx.debug_bounds("inspector-terminal-pane-host").is_some(),
            "Terminal pane host must mount inside Right Inspector"
        );

        // Toggle via `toggle_inspector_terminal` (backing `Ctrl+` shortcut).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector_terminal(cx));
        });
        assert!(!bridge.read_with(&vcx, |b, _| b.inspector_open));
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector_terminal(cx));
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.inspector_open && b.inspector_tab == InspectorTab::Terminal
        }));

        // Verify simulated Terminal output + DSR query auto-reply roundtrip through RuntimeBridge.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::Protocol {
                        envelope: skarn_protocol::EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            sequence: 2,
                            session_id: None,
                            request_id: None,
                            payload: skarn_protocol::FrontendEvent::TerminalOutput(
                                skarn_protocol::TerminalOutputDto {
                                    terminal_id: tid_out,
                                    data: "skarn-ok\x1b[6n".into(),
                                },
                            ),
                        },
                    }],
                    cx,
                );
            });
        });
        let contents = bridge.read_with(&vcx, |b, _| {
            b.terminals
                .iter()
                .find(|t| t.terminal_id == term_id)
                .map(|t| t.parser.screen().contents())
                .unwrap_or_default()
        });
        assert!(
            contents.contains("skarn-ok"),
            "terminal screen must render streamed output, got {contents:?}"
        );
    }

    #[gpui::test]
    async fn animated_panel_and_tab_transitions_preserve_readability_floor(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(760.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.sidebar_open = true;
                            b.set_live_sidebar_width_px(crate::theme::SIDEBAR_WIDTH_PX);
                            b.inspector_open = true;
                            b.inspector_width_px = 380.0;
                            b.inspector_tab = InspectorTab::Tasks;
                        });
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| TerminalPaneView::new(bridge.clone(), cx));
                        cx.new(|cx| InspectorPaneView::new(bridge, git_pane, terminal_pane, cx))
                    },
                )
            })
            .await
            .expect("open inspector transition window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("inspector root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());

        // Initial frame measures tabs and snaps indicator without animating from x=0.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (ind_x0, _, ind_w0, _) = root.read_with(&vcx, |v, _| v.tab_indicator_snapshot());
        assert!(
            ind_w0 > 10.0,
            "expected measured Tasks tab width, got {ind_w0}"
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Switch tab Tasks -> Files -> slides indicator smoothly to target.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.set_inspector_tab(InspectorTab::Files, cx));
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (ind_x_mid, ind_x_target, _, _) =
            root.read_with(&vcx, |v, _| v.tab_indicator_snapshot());
        assert!(
            ind_x_target > ind_x0 + 10.0,
            "expected Files tab target {ind_x_target} > Tasks {ind_x0}"
        );
        assert!(
            ind_x_mid < ind_x_target,
            "expected indicator to animate mid-flight"
        );

        // Advance past SNAPPY settle (~180ms) -> settles cleanly to exact target & 0 idle animations.
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        let (ind_x_end, ind_x_tgt2, _, _) = root.read_with(&vcx, |v, _| v.tab_indicator_snapshot());
        assert!((ind_x_end - ind_x_tgt2).abs() < 0.25);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Expand inspector at 1280px while sidebar auto-collapses -> 480px transcript floor holds every frame.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        for step in 0..30 {
            let live_sb = (crate::theme::SIDEBAR_WIDTH_PX * (1.0 - (step as f32 / 29.0))).max(0.0);
            vcx.update(|_, cx| {
                bridge.read(cx).set_live_sidebar_width_px(live_sb);
            });
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            let rendered_w = f32::from(
                vcx.debug_bounds("agents-right-inspector")
                    .expect("inspector bounds")
                    .size
                    .width,
            );
            assert!(
                1280.0 - live_sb - rendered_w >= TRANSCRIPT_MIN_WIDTH_PX - 0.5,
                "step {step}: readability floor violated (sidebar={live_sb}, inspector={rendered_w})"
            );
        }
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Under reduce_motion, width & tab switch snap instantaneously with 0 animations.
        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(InspectorTab::Terminal, cx);
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (ws_val, ws_tgt) = root.read_with(&vcx, |v, _| v.width_spring_snapshot());
        assert_eq!(ws_val, ws_tgt);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn right_inspector_open_and_close_animate_smoothly_without_reflow_and_unmount_at_rest(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(760.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.sidebar_open = true;
                            b.inspector_open = false;
                            b.inspector_width_px = 380.0;
                            b.inspector_tab = InspectorTab::Changes;
                        });
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        let inspector = root.read_with(&vcx, |w, _| w.inspector_entity());
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Closed at rest -> unmounted cleanly with 0 idle animations.
        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        // 2. Open -> intermediate clip width slides smoothly while inner stays pinned at 380px.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector(cx));
        });
        draw(&mut vcx);
        for _ in 0..3 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let outer_mid = f32::from(
            vcx.debug_bounds("agents-right-inspector")
                .expect("inspector mounted while opening")
                .size
                .width,
        );
        let inner_mid = f32::from(
            vcx.debug_bounds("agents-right-inspector-inner")
                .expect("inspector inner mounted")
                .size
                .width,
        );
        let (_, tgt_open, vel_open, settled_open) =
            root.read_with(&vcx, |w, _| w.inspector_spring_snapshot());
        assert_eq!(tgt_open, 380.0);
        assert!(!settled_open);
        assert!(
            outer_mid > 10.0 && outer_mid < 370.0,
            "expected intermediate animated width, got {outer_mid}"
        );
        assert!(
            (inner_mid - 380.0).abs() < 0.5,
            "inner content must stay pinned at 380px (zero reflow), got {inner_mid}"
        );
        assert!(
            vel_open > 50.0,
            "expected positive opening velocity, got {vel_open}"
        );

        // 3. Rapid mid-flight close reverses smoothly while preserving velocity (no snap).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_inspector(cx));
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (val_rev, tgt_rev, vel_rev, settled_rev) =
            root.read_with(&vcx, |w, _| w.inspector_spring_snapshot());
        assert_eq!(tgt_rev, 0.0);
        assert!(!settled_rev);
        assert!(
            (val_rev - outer_mid).abs() < 15.0,
            "mid-flight reverse must not snap from {outer_mid} to {val_rev}"
        );
        assert!(
            vel_rev > 0.0,
            "mid-flight reverse must preserve existing velocity, got {vel_rev}"
        );
        let inner_rev = f32::from(
            vcx.debug_bounds("agents-right-inspector-inner")
                .expect("inner stays mounted during close")
                .size
                .width,
        );
        assert!(
            (inner_rev - 380.0).abs() < 0.5,
            "inner content must stay pinned at 380px while closing, got {inner_rev}"
        );

        // 4. Advance until settled -> unmounts cleanly at 0.0 with 0 idle animations.
        for _ in 0..40 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
        assert_eq!(
            inspector.read_with(&vcx, |v, _| v.animated_clip_snapshot()),
            None
        );

        // 5. Under reduce_motion, open and close snap instantaneously with 0 animations.
        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| b.toggle_inspector(cx));
        });
        draw(&mut vcx);
        let open_rm = f32::from(
            vcx.debug_bounds("agents-right-inspector")
                .expect("inspector mounted immediately under reduce_motion")
                .size
                .width,
        );
        assert!((open_rm - 380.0).abs() < 0.5);
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_inspector(cx));
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
    }
}
