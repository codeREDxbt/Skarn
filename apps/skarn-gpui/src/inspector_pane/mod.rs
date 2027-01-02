//! Studio v3 Unified Right Sidebar & Overview Hub (`Overview | Changes | Files | Terminal | Tasks | Decisions | Workflows | Agents`).
//!
//! Shares the exact same `render_overview_hub_body` launcher + live sections with
//! the floating `Overview` popover anchored below the titlebar, spanning all 3
//! mineral themes (`BasaltDark`, `AlabasterDaylight`, `CordieriteGalaxy`).

use gpui::{
    div, prelude::*, px, AnyElement, Context, CursorStyle, Entity, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, Render, SharedString, Window,
};
use skarn_protocol::{PlanPhaseDto, SubagentTerminalStatus, TodoStatusDto};

use crate::decisions_pane::DecisionsPaneView;
use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::explorer_pane::ExplorerPaneView;
use crate::file_preview_pane::FilePreviewPaneView;
use crate::git_pane::GitPaneView;
use crate::runtime_bridge::{
    InspectorTab, RuntimeBridge, SubagentCardState, INSPECTOR_MIN_WIDTH_PX, TRANSCRIPT_MIN_WIDTH_PX,
};
use crate::terminal_pane::TerminalPaneView;
use crate::theme::{mono_metric, StudioTheme, RADIUS_PILL, SPACE_1, SPACE_2, SPACE_4, TYPE_BADGE};
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{ButtonVariant, StudioButton, StudioEmptyState, StudioIcon};
use crate::workflows_pane::WorkflowsPaneView;

mod agents;
mod header;
mod overview;
mod tasks;

#[cfg(test)]
mod tests;

pub use overview::render_overview_hub_body;
pub(crate) use tasks::{render_todo_row, todo_row_is_animating};

/// Human-readable header label for [`PlanPhaseDto`] (zero raw `Debug` output).
pub(crate) const fn plan_phase_label(phase: PlanPhaseDto) -> &'static str {
    match phase {
        PlanPhaseDto::Planning => "PLAN · PLANNING",
        PlanPhaseDto::Executing => "PLAN · EXECUTING",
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
                        header::HeaderCounts {
                            running_subagents,
                            changed_count,
                            todos_open_count,
                            running_terminals,
                            pending_decisions,
                            running_workflows,
                        },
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
