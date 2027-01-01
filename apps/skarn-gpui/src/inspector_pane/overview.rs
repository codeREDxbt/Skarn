use gpui::{div, prelude::*, px, AnyElement, Entity, FontWeight, SharedString};
use skarn_protocol::{SubagentTerminalStatus, TodoStatusDto};

use crate::runtime_bridge::{leaf_filename, FilePreviewMode, InspectorTab, RuntimeBridge};
use crate::theme::{
    concentric_radius, mono_metric, StudioTheme, CONTROL_H_MD, CONTROL_H_SM, CONTROL_H_XS,
    FONT_MONO, RADIUS_MD, RADIUS_PILL, SPACE_1, SPACE_2, SPACE_HALF, TYPE_BADGE, TYPE_META,
    TYPE_UI,
};
use crate::ui::{
    icon, spinner_icon, studio_tooltip, StudioIcon, ICON_LG, ICON_MD, ICON_SM, ICON_XS,
};

use super::{overview_count_pill, OverviewNavCallback, OverviewSnapshot};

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
