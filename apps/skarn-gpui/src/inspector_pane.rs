//! Studio v3 Unified Right Sidebar & Overview Hub (`Overview | Changes | Files | Terminal | Tasks | Decisions | Workflows | Agents`).
//!
//! Shares the exact same `render_overview_hub_body` launcher + live sections with
//! the floating `Overview` popover anchored below the titlebar, spanning all 3
//! mineral themes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`).

use std::time::Duration;

use gpui::{
    div, ease_in_out, prelude::*, px, Animation, AnimationExt, AnyElement, Context, CursorStyle,
    Entity, FontWeight, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Render,
    SharedString, Window,
};
use skarn_protocol::{PlanPhaseDto, SubagentTerminalStatus, TodoDto, TodoStatusDto};

use crate::decisions_pane::DecisionsPaneView;
use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::explorer_pane::ExplorerPaneView;
use crate::file_preview_pane::FilePreviewPaneView;
use crate::git_pane::GitPaneView;
use crate::runtime_bridge::{
    leaf_filename, FilePreviewMode, InspectorTab, RuntimeBridge, SubagentCardState,
    SubagentLogKind, INSPECTOR_MIN_WIDTH_PX, TRANSCRIPT_MIN_WIDTH_PX,
};
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{
    concentric_radius, lh_ui, mono_metric, tabular_nums, StudioTheme, CONTROL_H_MD, CONTROL_H_SM,
    CONTROL_H_XS, FONT_MONO, PANE_HEADER_H, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SPACE_1,
    SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{
    icon, spinner_icon, studio_tooltip, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon,
    ICON_LG, ICON_MD, ICON_SM, ICON_XS,
};
use crate::workflows_pane::WorkflowsPaneView;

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

/// Concise read-only subagent / ACP swarm worker row for Overview surfaces.
#[derive(Clone, Debug)]
pub struct OverviewSubagentRow {
    pub id: String,
    pub title: String,
    pub running: bool,
    pub awaiting_approval: bool,
    pub status: Option<SubagentTerminalStatus>,
    pub ratio: String,
    pub activity: String,
    pub task_preview: Option<String>,
    pub task_count: usize,
}

/// Live snapshot of Workspace Hub launcher counts and contextual preview rows
/// shared identically between the floating `Overview` panel and the docked
/// `Overview Hub` sidebar.
#[derive(Clone, Debug)]
pub struct OverviewSnapshot {
    pub changed_count: usize,
    pub running_terminals: usize,
    pub pending_decisions: usize,
    pub running_workflows: usize,
    pub is_streaming: bool,
    pub swarm_goal: Option<String>,
    pub modified_files: Vec<(String, char, bool)>,
    pub subagents: Vec<OverviewSubagentRow>,
    pub open_todos: Vec<(String, TodoStatusDto)>,
    pub terminal_rows: Vec<(String, String, Option<i32>)>,
}

impl OverviewSnapshot {
    pub fn capture(b: &RuntimeBridge) -> Self {
        let changed_count = b.git_entries.len();
        let running_terminals = b.running_terminals_count();
        let pending_decisions = b.pending_decisions_count();
        let running_workflows = b.running_workflows_count();
        let is_streaming = b.is_active_turn_running();
        let swarm_goal = b.active_swarm_goal().map(str::to_owned);
        let modified_files = b
            .git_entries
            .iter()
            .map(|e| {
                let rel = e.path.to_string_lossy().replace('\\', "/");
                let (letter, staged) = if e.is_staged() {
                    (e.staged.letter(), true)
                } else if e.is_untracked() {
                    ('U', false)
                } else {
                    (e.worktree.letter(), false)
                };
                (rel, letter, staged)
            })
            .collect();
        let subagents = b
            .session_subagents()
            .into_iter()
            .map(|sa| {
                let activity = sa
                    .summary_line
                    .clone()
                    .or_else(|| sa.active_tool.clone())
                    .unwrap_or_else(|| {
                        if sa.awaiting_approval {
                            "Waiting approval".to_string()
                        } else if sa.is_running() {
                            "Working…".to_string()
                        } else {
                            sa.status_label().to_string()
                        }
                    });
                OverviewSubagentRow {
                    id: sa.id.clone(),
                    title: sa.mission.clone(),
                    running: sa.is_running(),
                    awaiting_approval: sa.awaiting_approval,
                    status: sa.status,
                    ratio: sa.step_ratio(),
                    activity,
                    task_preview: sa.task_preview.clone(),
                    task_count: sa.task_count,
                }
            })
            .collect();
        let open_todos = b
            .active_session()
            .map(|s| {
                s.todos
                    .iter()
                    .filter(|td| td.status != TodoStatusDto::Completed)
                    .map(|td| (td.title.clone(), td.status))
                    .collect()
            })
            .unwrap_or_default();
        let terminal_rows = b
            .terminals
            .iter()
            .filter(|tm| tm.exit_code.is_none())
            .map(|tm| (tm.terminal_id.clone(), tm.title.clone(), tm.exit_code))
            .collect();
        Self {
            changed_count,
            running_terminals,
            pending_decisions,
            running_workflows,
            is_streaming,
            swarm_goal,
            modified_files,
            subagents,
            open_todos,
            terminal_rows,
        }
    }

    pub fn background_tasks_total(&self) -> usize {
        self.subagents.len() + self.open_todos.len() + self.terminal_rows.len()
    }
}

fn overview_count_pill(t: StudioTheme, count: usize, accent: bool, err: bool) -> AnyElement {
    let (bg, fg) = if err {
        (t.err_well, t.err)
    } else if accent {
        (t.tint_accent, t.pyrite)
    } else {
        (t.elevated, t.ink_secondary)
    };
    div()
        .flex_shrink_0()
        .px(px(SPACE_1))
        .py(px(1.0))
        .rounded(px(RADIUS_PILL))
        .bg(bg)
        .child(mono_metric(TYPE_BADGE, fg).child(count.to_string()))
        .into_any_element()
}

pub type OverviewNavCallback = std::rc::Rc<dyn Fn(&mut Window, &mut gpui::App)>;

/// Shared matte `Overview` launcher + contextual Modified Files + Background Tasks body.
/// Reused by both the floating `Overview` popover (titlebar) and docked `Overview Hub`.
pub fn render_overview_hub_body(
    id_prefix: &'static str,
    snap: &OverviewSnapshot,
    max_modified_rows: usize,
    t: StudioTheme,
    reduce_motion: bool,
    bridge: Entity<RuntimeBridge>,
    on_before_navigate: Option<OverviewNavCallback>,
) -> AnyElement {
    let row_radius = concentric_radius(RADIUS_MD, SPACE_1);
    let make_launcher = |key: &'static str,
                         label: &'static str,
                         ic: StudioIcon,
                         tab: InspectorTab,
                         count: usize,
                         accent_count: bool,
                         err_count: bool| {
        let br = bridge.clone();
        let after_nav = on_before_navigate.clone();
        let el_id = format!("{id_prefix}-launch-{key}");
        let dbg_id = el_id.clone();
        div()
            .id(SharedString::from(el_id))
            .debug_selector(move || dbg_id.clone())
            .w_full()
            .min_w_0()
            .h(px(CONTROL_H_MD))
            .px(px(SPACE_2))
            .rounded(px(row_radius))
            .hover(|s| s.bg(t.surface_hover))
            .active(|s| s.bg(t.surface_active))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(move |_, window, cx| {
                br.update(cx, |b, cx| b.open_inspector_tool(tab, cx));
                if let Some(cb) = &after_nav {
                    cb(window, cx);
                }
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .w(px(ICON_LG))
                            .h(px(ICON_LG))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(icon(ic, ICON_SM, t.ink_secondary)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_primary)
                            .child(label),
                    ),
            )
            .when(count > 0, |row| {
                row.child(overview_count_pill(t, count, accent_count, err_count))
            })
    };

    let launchers = div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(SPACE_HALF))
        .child(make_launcher(
            "changes",
            "Changes",
            StudioIcon::Diff,
            InspectorTab::Changes,
            snap.changed_count,
            snap.changed_count > 0,
            false,
        ))
        .child(make_launcher(
            "files",
            "Files",
            StudioIcon::Files,
            InspectorTab::Files,
            0,
            false,
            false,
        ))
        .child(make_launcher(
            "terminal",
            "Terminal",
            StudioIcon::Terminal,
            InspectorTab::Terminal,
            snap.running_terminals,
            snap.running_terminals > 0,
            false,
        ))
        .child(make_launcher(
            "decisions",
            "Decisions",
            StudioIcon::Shield,
            InspectorTab::Decisions,
            snap.pending_decisions,
            false,
            snap.pending_decisions > 0,
        ))
        .child(make_launcher(
            "workflows",
            "Workflows",
            StudioIcon::Workflow,
            InspectorTab::Workflows,
            snap.running_workflows,
            snap.running_workflows > 0,
            false,
        ));

    let modified_section = (!snap.modified_files.is_empty()).then(|| {
        let shown = snap.modified_files.len().min(max_modified_rows);
        let overflow = snap.modified_files.len().saturating_sub(shown);
        let br_all = bridge.clone();
        let after_all = on_before_navigate.clone();
        div()
            .w_full()
            .min_w_0()
            .pt(px(SPACE_2))
            .mt(px(SPACE_1))
            .border_t_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .child(
                div()
                    .px(px(SPACE_2))
                    .pb(px(SPACE_HALF))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("MODIFIED FILES"),
                    )
                    .child(overview_count_pill(
                        t,
                        snap.modified_files.len(),
                        false,
                        false,
                    )),
            )
            .children(snap.modified_files.iter().take(shown).enumerate().map(
                |(i, (path, letter, staged))| {
                    let p_click = path.clone();
                    let st = *staged;
                    let br = bridge.clone();
                    let after = on_before_navigate.clone();
                    let badge_color = match letter {
                        'A' | '?' => t.ok,
                        'D' => t.err,
                        _ => t.pyrite,
                    };
                    let leaf = leaf_filename(path).to_string();
                    div()
                        .id(SharedString::from(format!("{id_prefix}-mod-{i}")))
                        .w_full()
                        .min_w_0()
                        .h(px(CONTROL_H_SM))
                        .px(px(SPACE_2))
                        .rounded(px(row_radius))
                        .hover(|s| s.bg(t.surface_hover))
                        .active(|s| s.bg(t.surface_active))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .tooltip(studio_tooltip(t, path.clone()))
                        .on_click(move |_, window, cx| {
                            br.update(cx, |b, cx| {
                                b.open_file_preview(&p_click, st, FilePreviewMode::Diff, cx);
                            });
                            if let Some(cb) = &after {
                                cb(window, cx);
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .w(px(ICON_LG))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            mono_metric(TYPE_BADGE, badge_color)
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(letter.to_string()),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_primary)
                                        .child(leaf),
                                ),
                        )
                        .when(st, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ok)
                                    .child("staged"),
                            )
                        })
                },
            ))
            .when(overflow > 0, |col| {
                col.child(
                    div()
                        .id(SharedString::from(format!("{id_prefix}-mod-more")))
                        .w_full()
                        .min_w_0()
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .rounded(px(row_radius))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.ink_muted)
                        .on_click(move |_, window, cx| {
                            br_all.update(cx, |b, cx| {
                                b.open_inspector_tool(InspectorTab::Changes, cx);
                            });
                            if let Some(cb) = &after_all {
                                cb(window, cx);
                            }
                        })
                        .child(format!("+{overflow} more in Changes")),
                )
            })
    });

    let tasks_total = snap.background_tasks_total();
    let swarm_section = (!snap.subagents.is_empty() || snap.swarm_goal.is_some()).then(|| {
        let running_count = snap.subagents.iter().filter(|sa| sa.running).count();
        div()
            .id(SharedString::from(format!("{id_prefix}-swarm-section")))
            .debug_selector(move || format!("{id_prefix}-swarm-section"))
            .w_full()
            .min_w_0()
            .pt(px(SPACE_2))
            .mt(px(SPACE_1))
            .border_t_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .child(
                div()
                    .px(px(SPACE_2))
                    .pb(px(SPACE_HALF))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("SWARM"),
                    )
                    .when(!snap.subagents.is_empty(), |row| {
                        row.child(overview_count_pill(
                            t,
                            snap.subagents.len(),
                            running_count > 0,
                            false,
                        ))
                    }),
            )
            .when_some(snap.swarm_goal.clone(), |col, goal| {
                col.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .pb(px(SPACE_HALF))
                        .overflow_hidden()
                        .truncate()
                        .text_size(px(TYPE_META))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.ink_secondary)
                        .child(goal),
                )
            })
            .children(snap.subagents.iter().take(6).enumerate().map(|(i, sa)| {
                let target_id = sa.id.clone();
                let br = bridge.clone();
                let after = on_before_navigate.clone();
                let (pill_label, pill_fg, pill_bg, ic, ic_color) = match sa.status {
                    None if sa.awaiting_approval => {
                        ("Approval", t.warn, t.warn_well, StudioIcon::Shield, t.warn)
                    }
                    None => (
                        "Running",
                        t.pyrite,
                        t.tint_accent,
                        StudioIcon::Spinner,
                        t.pyrite,
                    ),
                    Some(SubagentTerminalStatus::Completed) => {
                        ("Done", t.ok, t.ok_well, StudioIcon::Check, t.ok)
                    }
                    Some(SubagentTerminalStatus::IterationCapReached) => {
                        ("Cap", t.warn, t.warn_well, StudioIcon::Warning, t.warn)
                    }
                    Some(SubagentTerminalStatus::Failed) => {
                        ("Failed", t.err, t.err_well, StudioIcon::Error, t.err)
                    }
                    Some(SubagentTerminalStatus::Cancelled) => (
                        "Stopped",
                        t.ink_muted,
                        t.elevated,
                        StudioIcon::Minus,
                        t.ink_muted,
                    ),
                };
                let meta_detail = match (sa.task_count, sa.task_preview.as_deref()) {
                    (n, Some(preview)) if n > 0 => format!("{n} tasks · {preview}"),
                    (n, None) if n > 0 => format!("{n} task{}", if n == 1 { "" } else { "s" }),
                    (_, Some(preview)) => preview.to_string(),
                    _ => sa.activity.clone(),
                };
                let spin_active = sa.running && !sa.awaiting_approval;
                div()
                    .id(SharedString::from(format!("{id_prefix}-sa-{i}")))
                    .debug_selector(move || format!("{id_prefix}-sa-{i}"))
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(row_radius))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .gap(px(1.0))
                    .on_click(move |_, window, cx| {
                        br.update(cx, |b, cx| b.focus_subagent(&target_id, cx));
                        if let Some(cb) = &after {
                            cb(window, cx);
                        }
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .w(px(ICON_MD))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if spin_active {
                                                spinner_icon(
                                                    SharedString::from(format!(
                                                        "{id_prefix}-sa-spin-{i}"
                                                    )),
                                                    ICON_XS,
                                                    ic_color,
                                                    true,
                                                    reduce_motion,
                                                )
                                            } else {
                                                icon(ic, ICON_XS, ic_color).into_any_element()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .truncate()
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(t.ink_primary)
                                            .child(sa.title.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .px(px(SPACE_1))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_PILL))
                                    .bg(pill_bg)
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pill_fg)
                                    .child(pill_label),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pl(px(ICON_MD + SPACE_1))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(meta_detail),
                            )
                            .child(div().flex_shrink_0().whitespace_nowrap().child(
                                mono_metric(TYPE_BADGE, t.ink_muted).child(sa.ratio.clone()),
                            )),
                    )
            }))
    });

    let non_swarm_tasks_total = snap.open_todos.len() + snap.terminal_rows.len();
    let bg_section = div()
        .w_full()
        .min_w_0()
        .pt(px(SPACE_2))
        .mt(px(SPACE_1))
        .border_t_1()
        .border_color(t.grid_minor)
        .flex()
        .flex_col()
        .gap(px(SPACE_HALF))
        .child(
            div()
                .px(px(SPACE_2))
                .pb(px(SPACE_HALF))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TYPE_BADGE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_muted)
                        .child("BACKGROUND TASKS"),
                )
                .child(overview_count_pill(
                    t,
                    tasks_total,
                    snap.subagents.iter().any(|sa| sa.running) || snap.running_terminals > 0,
                    false,
                )),
        )
        .when(
            non_swarm_tasks_total == 0 && snap.subagents.is_empty(),
            |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_muted)
                        .child("No active background tasks"),
                )
            },
        )
        .when(
            non_swarm_tasks_total == 0 && !snap.subagents.is_empty(),
            |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_muted)
                        .child("No other background tasks"),
                )
            },
        )
        .children(
            snap.open_todos
                .iter()
                .take(4)
                .enumerate()
                .map(|(i, (title, status))| {
                    let br = bridge.clone();
                    let after = on_before_navigate.clone();
                    let active_now = *status == TodoStatusDto::InProgress && snap.is_streaming;
                    let (ic, ic_color) = match status {
                        TodoStatusDto::InProgress if snap.is_streaming => {
                            (StudioIcon::Spinner, t.pyrite)
                        }
                        TodoStatusDto::InProgress => (StudioIcon::Minus, t.warn),
                        TodoStatusDto::Blocked => (StudioIcon::Warning, t.warn),
                        TodoStatusDto::Pending => (StudioIcon::Minus, t.ink_muted),
                        TodoStatusDto::Completed => (StudioIcon::Check, t.ok),
                    };
                    div()
                        .id(SharedString::from(format!("{id_prefix}-todo-{i}")))
                        .w_full()
                        .min_w_0()
                        .h(px(CONTROL_H_SM))
                        .px(px(SPACE_2))
                        .rounded(px(row_radius))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .on_click(move |_, window, cx| {
                            br.update(cx, |b, cx| b.open_inspector_tool(InspectorTab::Tasks, cx));
                            if let Some(cb) = &after {
                                cb(window, cx);
                            }
                        })
                        .child(
                            div()
                                .w(px(ICON_LG))
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(if active_now {
                                    spinner_icon(
                                        SharedString::from(format!("{id_prefix}-todo-spin-{i}")),
                                        ICON_SM,
                                        ic_color,
                                        true,
                                        reduce_motion,
                                    )
                                } else {
                                    icon(ic, ICON_SM, ic_color).into_any_element()
                                }),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_primary)
                                .child(title.clone()),
                        )
                }),
        )
        .children(
            snap.terminal_rows
                .iter()
                .take(3)
                .enumerate()
                .map(|(i, (tid, title, _))| {
                    let target_tid = tid.clone();
                    let br = bridge.clone();
                    let after = on_before_navigate.clone();
                    div()
                        .id(SharedString::from(format!("{id_prefix}-term-{i}")))
                        .w_full()
                        .min_w_0()
                        .h(px(CONTROL_H_SM))
                        .px(px(SPACE_2))
                        .rounded(px(row_radius))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .on_click(move |_, window, cx| {
                            br.update(cx, |b, cx| {
                                b.active_terminal_id = Some(target_tid.clone());
                                b.open_inspector_terminal(cx);
                            });
                            if let Some(cb) = &after {
                                cb(window, cx);
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .w(px(ICON_LG))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(StudioIcon::Terminal, ICON_SM, t.pyrite)),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_primary)
                                        .child(title.clone()),
                                ),
                        )
                        .child(mono_metric(TYPE_BADGE, t.pyrite).child("live"))
                }),
        );

    div()
        .w_full()
        .min_w_0()
        .flex()
        .flex_col()
        .child(launchers)
        .when_some(modified_section, |col, sec| col.child(sec))
        .when_some(swarm_section, |col, sec| col.child(sec))
        .child(bg_section)
        .into_any_element()
}

pub struct InspectorPaneView {
    bridge: Entity<RuntimeBridge>,
    git_pane: Entity<GitPaneView>,
    explorer_pane: Entity<ExplorerPaneView>,
    file_preview_pane: Entity<FilePreviewPaneView>,
    terminal_pane: Entity<TerminalPaneView>,
    decisions_pane: Entity<DecisionsPaneView>,
    workflows_pane: Entity<WorkflowsPaneView>,
    last_observer_key: u64,
    width_spring: SpringValue,
    width_spring_initialized: bool,
    /// Optional `(outer_clip_w, pinned_inner_w)` supplied by `AgentsWindow` so the
    /// Right Sidebar shares the exact zero-reflow clip-container architecture as
    /// `SidebarView` without double-springing.
    animated_clip_px: Option<(f32, f32)>,
    motion_clock: FrameTickClock,
}

impl InspectorPaneView {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        git_pane: Entity<GitPaneView>,
        terminal_pane: Entity<TerminalPaneView>,
        decisions_pane: Entity<DecisionsPaneView>,
        workflows_pane: Entity<WorkflowsPaneView>,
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
            decisions_pane,
            workflows_pane,
            last_observer_key: initial_observer_key,
            width_spring: SpringValue::new(initial_width, SpringConfig::PANEL),
            width_spring_initialized: false,
            animated_clip_px: None,
            motion_clock: FrameTickClock::new(),
        }
    }

    /// Override outer clip width and pinned inner content width during `AgentsWindow`'s
    /// `PANEL` spring open/close transition (zero reflow on diffs, previews, or terminal).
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
    }

    #[cfg(test)]
    pub(crate) fn width_spring_snapshot(&self) -> (f32, f32) {
        (self.width_spring.value, self.width_spring.target)
    }

    #[allow(clippy::too_many_arguments)]
    fn render_header(
        &self,
        overview_mode: bool,
        active_tab: InspectorTab,
        is_expanded: bool,
        running_subagents: usize,
        changed_count: usize,
        todos_open_count: usize,
        running_terminals: usize,
        pending_decisions: usize,
        running_workflows: usize,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let right_controls = div()
            .flex()
            .items_center()
            .gap(px(SPACE_HALF))
            .flex_shrink_0()
            .when(
                !overview_mode && active_tab == InspectorTab::Terminal,
                |acts| {
                    acts.child(
                        StudioButton::new(
                            "inspector-terminal-new-btn",
                            "New",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Plus),
                            false,
                        )
                        .debug_selector(|| "inspector-terminal-new-btn".to_string())
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_2))
                        .text_size(px(TYPE_META))
                        .tooltip(studio_tooltip(t, "New terminal"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let (cols, rows) = this
                                .bridge
                                .read_with(cx, |b, _| (b.last_terminal_cols, b.last_terminal_rows));
                            this.bridge
                                .update(cx, |b, cx| b.create_terminal(cols, rows, cx));
                            this.terminal_pane.update(cx, |term, cx| {
                                term.focus(window, cx);
                            });
                        })),
                    )
                },
            )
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
                    CONTROL_H_XS,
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
                    CONTROL_H_XS,
                    t.ink_muted,
                    t.surface_hover,
                )
                .tooltip(studio_tooltip(t, "Close sidebar (Ctrl+Shift+I)"))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| b.close_inspector(cx));
                })),
            );

        let left_controls = if overview_mode {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(SPACE_2))
                .child(icon(StudioIcon::PanelRight, ICON_SM, t.ink_secondary))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child("Overview"),
                )
                .into_any_element()
        } else {
            let (badge_count, accent_badge, err_badge) = match active_tab {
                InspectorTab::Agents => (running_subagents, running_subagents > 0, false),
                InspectorTab::Tasks => (todos_open_count, false, false),
                InspectorTab::Changes => (changed_count, changed_count > 0, false),
                InspectorTab::Files => (0, false, false),
                InspectorTab::Terminal => (running_terminals, running_terminals > 0, false),
                InspectorTab::Decisions => (pending_decisions, false, pending_decisions > 0),
                InspectorTab::Workflows => (running_workflows, running_workflows > 0, false),
            };
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(SPACE_1))
                .child(
                    div()
                        .id("inspector-back-overview-btn")
                        .debug_selector(|| "inspector-back-overview-btn".to_string())
                        .h(px(CONTROL_H_XS))
                        .px(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .active(|s| s.bg(t.surface_active))
                        .cursor_pointer()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_secondary)
                        .tooltip(studio_tooltip(t, "Back to Overview"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.open_inspector_overview_mode(cx));
                        }))
                        .child(icon(StudioIcon::ArrowLeft, ICON_SM, t.ink_muted))
                        .child("Overview"),
                )
                .child(
                    div()
                        .w(px(1.0))
                        .h(px(14.0))
                        .flex_shrink_0()
                        .bg(t.grid_minor),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .pl(px(SPACE_1))
                        .text_size(px(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child(active_tab.label()),
                )
                .when(badge_count > 0, |row| {
                    row.child(overview_count_pill(t, badge_count, accent_badge, err_badge))
                })
                .into_any_element()
        };

        div()
            .id("inspector-tab-bar")
            .h(px(PANE_HEADER_H))
            .w_full()
            .min_w_0()
            .px(px(SPACE_2))
            .flex_shrink_0()
            .border_b_1()
            .border_color(t.grid_minor)
            .bg(t.surface)
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .child(left_controls)
            .child(right_controls)
            .into_any_element()
    }

    fn render_overview_hub(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let snap = self
            .bridge
            .read_with(cx, |b, _| OverviewSnapshot::capture(b));
        let body = render_overview_hub_body(
            "inspector-overview",
            &snap,
            12,
            t,
            cx.reduce_motion(),
            self.bridge.clone(),
            None,
        );
        div()
            .id("inspector-overview-scroll")
            .debug_selector(|| "inspector-overview-scroll".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .overflow_y_scroll()
            .p(px(SPACE_2))
            .child(body)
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
    fn render_decisions_tab(&self) -> AnyElement {
        div()
            .id("inspector-decisions-pane-host")
            .debug_selector(|| "inspector-decisions-pane-host".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(self.decisions_pane.clone())
            .into_any_element()
    }

    fn render_workflows_tab(&self) -> AnyElement {
        div()
            .id("inspector-workflows-pane-host")
            .debug_selector(|| "inspector-workflows-pane-host".to_string())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(self.workflows_pane.clone())
            .into_any_element()
    }
}

impl Render for InspectorPaneView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::InspectorPane);
        let viewport_w = f32::from(window.viewport_size().width);
        let (
            t,
            overview_mode,
            active_tab,
            target_width_px,
            is_expanded,
            resizing,
            running_subagents,
            changed_count,
            todos_open_count,
            running_terminals,
            pending_decisions,
            running_workflows,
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
                b.inspector_overview_mode,
                b.inspector_tab,
                b.effective_inspector_width(viewport_w),
                b.inspector_expanded,
                b.inspector_resizing,
                running,
                b.git_entries.len(),
                todos_open,
                b.running_terminals_count(),
                b.pending_decisions_count(),
                b.running_workflows_count(),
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
        let effective_tab =
            if !overview_mode && active_tab == InspectorTab::Agents && !has_subagents {
                if todos_open_count > 0 {
                    InspectorTab::Tasks
                } else {
                    InspectorTab::Changes
                }
            } else {
                active_tab
            };

        let width_active = if externally_driven {
            false
        } else if dt_secs > 0.0 {
            self.width_spring.step_dt(dt_secs)
        } else {
            !self.width_spring.is_settled()
        };
        let active_todo_pulses =
            if !overview_mode && effective_tab == InspectorTab::Tasks && !reduce_motion {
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
        let active_anim_count = usize::from(width_active);
        telemetry.set_inspector_active(active_anim_count);
        if active_anim_count > 0 || active_todo_pulses > 0 {
            window.request_animation_frame();
        }
        if active_anim_count == 0 {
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

        let body = if overview_mode {
            self.render_overview_hub(t, cx)
        } else {
            match effective_tab {
                InspectorTab::Agents => self.render_agents_tab(subagents, focused_id, t, cx),
                InspectorTab::Tasks => self.render_tasks_tab(t, cx),
                InspectorTab::Changes => self.render_changes_tab(t, cx),
                InspectorTab::Files => self.render_files_tab(t, cx),
                InspectorTab::Terminal => self.render_terminal_tab(),
                InspectorTab::Decisions => self.render_decisions_tab(),
                InspectorTab::Workflows => self.render_workflows_tab(),
            }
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
            // Sidebar content column
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(self.render_header(
                        overview_mode,
                        effective_tab,
                        is_expanded,
                        running_subagents,
                        changed_count,
                        todos_open_count,
                        running_terminals,
                        pending_decisions,
                        running_workflows,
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
            mode: AgentModeDto::Review,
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
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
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
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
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
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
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
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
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

        // Click `← Overview` to reach Overview Hub, then launch `Terminal` from quick launcher.
        let back_btn = vcx
            .debug_bounds("inspector-back-overview-btn")
            .expect("← Overview button must render in focused tool header");
        vcx.simulate_click(back_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.inspector_overview_mode),
            "← Overview must switch right sidebar into Overview Hub mode"
        );
        let term_launch = vcx
            .debug_bounds("inspector-overview-launch-terminal")
            .expect("Terminal launcher row must render in Overview Hub");
        vcx.simulate_click(term_launch.center(), gpui::Modifiers::none());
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
            !bridge.read_with(&vcx, |b, _| b.inspector_overview_mode),
            "clicking tool row must exit Overview Hub into focused tool view"
        );
        assert!(
            vcx.debug_bounds("inspector-terminal-pane-host").is_some(),
            "Terminal pane host must mount inside Right Inspector"
        );
        assert!(
            vcx.debug_bounds("inspector-terminal-new-btn").is_some(),
            "+ New button must appear in focused Terminal header"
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
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector transition window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("inspector root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());

        // Initial render settles cleanly with 0 idle animations.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Switch Overview Hub -> Focused Tool (Files) -> Decisions -> Workflows with zero idle animations.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_inspector_overview_mode(cx));
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-overview-scroll").is_some());
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_inspector_tool(InspectorTab::Decisions, cx)
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-decisions-pane-host").is_some());
        assert!(vcx.debug_bounds("inspector-back-overview-btn").is_some());

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_inspector_tool(InspectorTab::Workflows, cx)
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-workflows-pane-host").is_some());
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

    #[test]
    fn should_show_floating_overview_truth_table() {
        use crate::runtime_bridge::{should_show_floating_overview, OVERVIEW_MIN_AGENT_PANE_PX};
        // Closed sidebar, wide enough -> visible when user opened Overview.
        assert!(should_show_floating_overview(
            true,
            false,
            false,
            OVERVIEW_MIN_AGENT_PANE_PX
        ));
        assert!(should_show_floating_overview(true, false, false, 1000.0));
        // Right sidebar open on a non-Overview tool -> stays visible while wide enough, auto-hides when narrow.
        assert!(should_show_floating_overview(true, true, false, 700.0));
        assert!(!should_show_floating_overview(
            true,
            true,
            false,
            OVERVIEW_MIN_AGENT_PANE_PX - 1.0
        ));
        // Docked Overview mode -> floating card hidden regardless of width.
        assert!(!should_show_floating_overview(true, true, true, 1200.0));
        // User closed Overview -> always hidden.
        assert!(!should_show_floating_overview(false, false, false, 1200.0));
        assert!(!should_show_floating_overview(false, true, false, 1200.0));
    }

    #[gpui::test]
    async fn overview_swarm_section_projects_acp_workers_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{SessionId, SubagentPolicyDto};
        use skarn_runtime::events::{RuntimeEvent, SwarmWorkerMeta};

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(gpui::px(0.0), gpui::px(0.0)),
            size: gpui::size(gpui::px(1280.0), gpui::px(760.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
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
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let parent_sid = SessionId::new("sess-swarm-ui-1").expect("session id");
        let worker_id = "22222222-3333-4444-5555-666666666666".to_string();

        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(parent_sid.clone());
                b.dock_inspector_overview(cx);
                b.ingest_runtime_events_for_test(
                    vec![
                        RuntimeEvent::SubagentStarted {
                            id: worker_id.clone(),
                            parent_session_id: parent_sid.clone(),
                            mission: "A very long worker title that must truncate cleanly inside the Overview card without pushing the status pill off-screen".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            max_steps: 0,
                            started_at_ms: 1000,
                        },
                        RuntimeEvent::SwarmPlanUpdated {
                            parent_session_id: parent_sid.clone(),
                            goal_title: Some("Parallel ACP swarm audit".to_string()),
                            goal_line: Some("Inspect runtime & UI".to_string()),
                            workers: vec![SwarmWorkerMeta {
                                id: worker_id.clone(),
                                title: "A very long worker title that must truncate cleanly inside the Overview card without pushing the status pill off-screen".to_string(),
                                task_preview: Some("Verify single-line flex truncation across narrow panes".to_string()),
                                task_count: 3,
                            }],
                        },
                        RuntimeEvent::SubagentProgress {
                            id: worker_id.clone(),
                            parent_session_id: parent_sid.clone(),
                            step: 2,
                            max_steps: 0,
                            active_tool: Some("read_file".to_string()),
                            summary_line: Some("Reading inspector_pane.rs".to_string()),
                            elapsed_ms: 1500,
                        },
                    ],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("inspector-overview-swarm-section")
            .is_some());
        let row_bounds = vcx
            .debug_bounds("inspector-overview-sa-0")
            .expect("swarm worker row bounds");
        let panel_bounds = vcx
            .debug_bounds("inspector-overview-scroll")
            .expect("overview scroll bounds");
        assert!(
            f32::from(row_bounds.right()) <= f32::from(panel_bounds.right()) + 1.0,
            "swarm worker row must stay within Overview panel width"
        );
        let snap_running = bridge.read_with(&vcx, |b, _| OverviewSnapshot::capture(b));
        assert_eq!(
            snap_running.swarm_goal.as_deref(),
            Some("Parallel ACP swarm audit")
        );
        assert_eq!(snap_running.subagents.len(), 1);
        assert!(snap_running.subagents[0].running);
        assert_eq!(snap_running.subagents[0].task_count, 3);

        // Settle turn -> worker becomes terminal Completed and active_animations == 0.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentFinished {
                        id: worker_id.clone(),
                        parent_session_id: parent_sid.clone(),
                        status: SubagentTerminalStatus::Completed,
                        steps_used: 2,
                        max_steps: 0,
                        elapsed_ms: 2100,
                        summary: "Completed with turn".to_string(),
                    }],
                    cx,
                );
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let snap_done = bridge.read_with(&vcx, |b, _| OverviewSnapshot::capture(b));
        assert!(!snap_done.subagents[0].running);
        assert_eq!(
            snap_done.subagents[0].status,
            Some(SubagentTerminalStatus::Completed)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }
}
