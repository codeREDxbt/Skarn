use std::time::Duration;

use gpui::{
    div, ease_in_out, prelude::*, px, Animation, AnimationExt, AnyElement, Context, FontWeight,
    SharedString,
};
use skarn_protocol::{PlanPhaseDto, TodoDto, TodoStatusDto};

use crate::theme::{
    lh_ui, tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM, SPACE_1,
    SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META,
};
use crate::ui::{icon, StudioEmptyState, StudioIcon, ICON_SM};

use super::{plan_phase_label, InspectorPaneView};

/// Returns `true` strictly when an active todo row should pulse opacity.
#[inline]
pub(crate) const fn todo_row_is_animating(
    status: TodoStatusDto,
    is_streaming: bool,
    reduce_motion: bool,
) -> bool {
    matches!(status, TodoStatusDto::InProgress) && is_streaming && !reduce_motion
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

impl InspectorPaneView {
    pub(super) fn render_tasks_tab(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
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
}
