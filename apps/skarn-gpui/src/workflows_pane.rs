//! Studio v3 Workflows / Automations Panel (`workflows_pane.rs`).
//!
//! Shared cleanly between `AgentsWindow`'s left rail (`Automations` tab)
//! and the Process bottom dock (`Workflows` tab).
//! Wired directly to `RuntimeBridge` (`workflow_runs`, `workflow_approvals`,
//! `run_workflow_spec`, `stop_workflow`, `answer_workflow_approval`).

use std::path::Path;

use gpui::{div, prelude::*, px, Context, Entity, FontWeight, Render, SharedString, Window};
use skarn_protocol::{
    DecisionDto, WorkflowApprovalNeededDto, WorkflowRunDto, WorkflowSpecDto, WorkflowStatus,
};

use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3,
    SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioIcon,
    ICON_MD, ICON_SM,
};

/// Discover workflow JS scripts inside `.skarn/workflows/` or `*.workflow.js` at workspace root.
fn discover_workspace_workflows(root: &str) -> Vec<WorkflowSpecDto> {
    if root.trim().is_empty() {
        return Vec::new();
    }
    let root_path = Path::new(root);
    let mut specs = Vec::new();
    let candidates = [
        root_path.join(".skarn/workflows"),
        root_path.join("workflows"),
    ];
    for dir in candidates {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            if !matches!(ext, "js" | "mjs") || !path.is_file() {
                continue;
            }
            let Ok(script) = std::fs::read_to_string(&path) else {
                continue;
            };
            let name = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("workflow")
                .to_string();
            let commands = extract_workflow_commands(&script);
            specs.push(WorkflowSpecDto {
                name,
                script,
                commands,
                max_cost_usd: 5.0,
            });
        }
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    specs
}

/// Extract declared `world.run(...)` command strings for transparent pre-run inspection.
fn extract_workflow_commands(script: &str) -> Vec<String> {
    let mut cmds = Vec::new();
    for line in script.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("// command:") {
            let c = rest.trim();
            if !c.is_empty() && !cmds.contains(&c.to_string()) {
                cmds.push(c.to_string());
            }
        }
    }
    cmds
}

pub fn workflow_status_label(status: WorkflowStatus) -> &'static str {
    match status {
        WorkflowStatus::Pending => "Pending",
        WorkflowStatus::Running => "Running",
        WorkflowStatus::AwaitingApproval => "Needs Approval",
        WorkflowStatus::Completed => "Completed",
        WorkflowStatus::Failed => "Failed",
        WorkflowStatus::Stopped => "Stopped",
    }
}

fn workflow_status_color(status: WorkflowStatus, t: StudioTheme) -> gpui::Rgba {
    match status {
        WorkflowStatus::Completed => t.ok,
        WorkflowStatus::Running => t.pyrite,
        WorkflowStatus::AwaitingApproval => t.warn,
        WorkflowStatus::Failed => t.err,
        WorkflowStatus::Pending | WorkflowStatus::Stopped => t.ink_muted,
    }
}

fn workflow_status_well(status: WorkflowStatus, t: StudioTheme) -> gpui::Rgba {
    match status {
        WorkflowStatus::Completed => t.ok_well,
        WorkflowStatus::Running => t.tint_accent,
        WorkflowStatus::AwaitingApproval => t.warn_well,
        WorkflowStatus::Failed => t.err_well,
        WorkflowStatus::Pending | WorkflowStatus::Stopped => t.elevated,
    }
}

pub struct WorkflowsPaneView {
    bridge: Entity<RuntimeBridge>,
    compact: bool,
    embedded: bool,
    selected_spec_name: Option<String>,
    cached_ws_root: Option<String>,
    cached_tree_rev: u64,
    discovery: gpui::Task<()>,
    cached_specs: Vec<WorkflowSpecDto>,
    last_observer_key: u64,
}

impl WorkflowsPaneView {
    pub fn new(bridge: Entity<RuntimeBridge>, compact: bool, cx: &mut Context<Self>) -> Self {
        let (ws_root, tree_rev, initial_key) = bridge.read_with(cx, |b, _| {
            (
                b.bootstrap.workspace.root.clone(),
                b.file_tree_revision,
                b.workflows_observer_key(),
            )
        });
        cx.observe(&bridge, |this, b, cx| {
            let (key, ws_root, tree_rev) = b.read_with(cx, |br, _| {
                (
                    br.workflows_observer_key(),
                    br.bootstrap.workspace.root.clone(),
                    br.file_tree_revision,
                )
            });
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if ws_root != this.cached_ws_root || tree_rev != this.cached_tree_rev {
                this.refresh_specs(ws_root, tree_rev, cx);
            }
            cx.notify();
        })
        .detach();
        let mut view = Self {
            bridge,
            compact,
            embedded: compact,
            selected_spec_name: None,
            cached_ws_root: None,
            cached_tree_rev: tree_rev,
            cached_specs: Vec::new(),
            discovery: gpui::Task::ready(()),
            last_observer_key: initial_key,
        };
        view.refresh_specs(ws_root, tree_rev, cx);
        view
    }

    fn refresh_specs(&mut self, root: Option<String>, rev: u64, cx: &mut Context<Self>) {
        self.cached_specs.clear();
        self.cached_tree_rev = rev;
        self.cached_ws_root = root.clone();
        // Replacing the task cancels delivery from a previous workspace or revision.
        self.discovery = match root {
            None => gpui::Task::ready(()),
            Some(root) => {
                let scan = cx
                    .background_executor()
                    .spawn(async move { discover_workspace_workflows(&root) });
                cx.spawn(async move |this, cx| {
                    let specs = scan.await;
                    let _ = this.update(cx, |view, cx| {
                        view.cached_specs = specs;
                        cx.notify();
                    });
                })
            }
        };
    }

    pub fn with_embedded(mut self, embedded: bool) -> Self {
        self.embedded = embedded;
        self
    }

    fn render_approval_card(
        &self,
        approval: &WorkflowApprovalNeededDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let req_approve = approval.request_id.clone();
        let aid_approve = approval.approval_id.clone();
        let req_deny = approval.request_id.clone();
        let aid_deny = approval.approval_id.clone();
        let actions = div()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(
                StudioButton::new(
                    SharedString::from(format!("wf-deny-{}", approval.approval_id.as_str())),
                    "Deny",
                    t,
                    ButtonVariant::Danger,
                    None,
                    false,
                )
                .h(px(24.0))
                .px(px(SPACE_2))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| {
                        b.answer_workflow_approval(
                            req_deny.clone(),
                            aid_deny.clone(),
                            DecisionDto::Deny,
                            cx,
                        );
                    });
                })),
            )
            .child(
                StudioButton::new(
                    SharedString::from(format!("wf-approve-{}", approval.approval_id.as_str())),
                    "Approve",
                    t,
                    ButtonVariant::Accent,
                    Some(StudioIcon::Check),
                    false,
                )
                .h(px(24.0))
                .px(px(SPACE_2))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| {
                        b.answer_workflow_approval(
                            req_approve.clone(),
                            aid_approve.clone(),
                            DecisionDto::Approve,
                            cx,
                        );
                    });
                })),
            )
            .into_any_element();

        StudioCallout::render(
            t,
            CalloutTone::Warn,
            format!("Approval: {}", approval.path_or_command),
            Some(approval.summary.clone().into()),
            Some(actions),
        )
    }

    fn render_run_detail(
        &self,
        run: &WorkflowRunDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_live = matches!(
            run.status,
            WorkflowStatus::Running | WorkflowStatus::AwaitingApproval | WorkflowStatus::Pending
        );
        let run_id_stop = run.run_id.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .p(px(SPACE_3))
            .rounded(px(RADIUS_SM))
            .bg(t.elevated)
            .border_1()
            .border_color(t.grid_minor)
            // Header
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .min_w_0()
                            .flex_1()
                            .child(icon(StudioIcon::Workflow, ICON_MD, t.pyrite))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(run.name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_1))
                                    .bg(workflow_status_well(run.status, t))
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(workflow_status_color(run.status, t))
                                    .child(workflow_status_label(run.status)),
                            ),
                    )
                    .when(is_live, |row| {
                        row.child(
                            StudioButton::new(
                                SharedString::from(format!("wf-stop-{}", run.run_id)),
                                "Stop",
                                t,
                                ButtonVariant::Danger,
                                Some(StudioIcon::Stop),
                                false,
                            )
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.bridge
                                        .update(cx, |b, cx| b.stop_workflow(&run_id_stop, cx));
                                },
                            )),
                        )
                    }),
            )
            // Usage telemetry
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_3))
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_BADGE))
                    .text_color(t.ink_muted)
                    .child(format!("{} tok", run.tokens))
                    .child(format!("${:.4} / ${:.2}", run.cost_usd, run.max_cost_usd))
                    .child(format!("{} steps", run.steps.len())),
            )
            .when_some(run.error.clone(), |col, err| {
                col.child(StudioCallout::render(
                    t,
                    CalloutTone::Error,
                    "Workflow error",
                    Some(err.into()),
                    None,
                ))
            })
            // Phases strip
            .when(!run.phases.is_empty(), |col| {
                col.child(div().flex().flex_wrap().gap(px(SPACE_1)).children(
                    run.phases.iter().map(|p| {
                        div()
                            .px(px(SPACE_2))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_2))
                            .bg(workflow_status_well(p.status, t))
                            .border_1()
                            .border_color(t.grid_minor)
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(workflow_status_color(p.status, t))
                            .child(p.name.clone())
                    }),
                ))
            })
            // Step rows
            .when(!run.steps.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .pt(px(SPACE_1))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .children(run.steps.iter().map(|step| {
                            let label = if step.label.is_empty() {
                                step.id.clone()
                            } else {
                                step.label.clone()
                            };
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .rounded(px(RADIUS_2))
                                .bg(t.well)
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(px(RADIUS_1))
                                                .bg(workflow_status_color(step.status, t))
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_META))
                                                .text_color(t.ink_primary)
                                                .child(label),
                                        ),
                                )
                                .when_some(step.detail.clone(), |r, detail| {
                                    r.child(
                                        div()
                                            .max_w(px(160.0))
                                            .truncate()
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(detail),
                                    )
                                })
                        })),
                )
            })
            // Reports
            .when(!run.reports.is_empty(), |col| {
                col.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_HALF))
                        .pt(px(SPACE_1))
                        .border_t_1()
                        .border_color(t.grid_minor)
                        .children(run.reports.iter().map(|rep| {
                            div()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_secondary)
                                .child(format!("• {}", rep.item))
                        })),
                )
            })
    }
}

impl Render for WorkflowsPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, runs, approvals, active_id) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.workflow_runs.clone(),
                b.workflow_approvals.clone(),
                b.active_workflow_run_id.clone(),
            )
        });
        let specs = &self.cached_specs;
        let active_run = active_id
            .as_deref()
            .and_then(|id| runs.iter().find(|r| r.run_id == id))
            .or_else(|| runs.first())
            .cloned();

        let is_empty = specs.is_empty() && runs.is_empty() && approvals.is_empty();

        div()
            .id("workflows-pane-root")
            .size_full()
            .bg(t.ground)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Standalone header (collapsed when embedded under an outer tab bar)
            .when(!self.embedded, |root| {
                root.child(
                    div()
                        .h(px(30.0))
                        .px(px(SPACE_2))
                        .flex_shrink_0()
                        .bg(t.surface)
                        .border_b_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(icon(StudioIcon::Workflow, ICON_SM, t.pyrite))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_bright)
                                        .child(if self.compact {
                                            "Automations"
                                        } else {
                                            "Workflows & Automations"
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(format!("{} runs", runs.len())),
                        ),
                )
            })
            .child(if is_empty {
                div()
                    .flex_1()
                    .min_h_0()
                    .child(StudioEmptyState::render(
                        t,
                        StudioIcon::Workflow,
                        "No workflows found",
                        "Place `.js` workflow scripts under `.skarn/workflows/` to inspect and run them here.",
                        None,
                    ))
                    .into_any_element()
            } else {
                div()
                    .id("workflows-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(SPACE_3))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    // Pending workflow approvals (always pinned visibly at top)
                    .children(
                        approvals
                            .iter()
                            .map(|ap| self.render_approval_card(ap, t, cx)),
                    )
                    // Workspace workflow scripts
                    .when(!specs.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .text_size(px(TYPE_BADGE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_muted)
                                        .child("WORKSPACE WORKFLOWS"),
                                )
                                .children(specs.iter().enumerate().map(|(ix, spec)| {
                                    let run_spec = spec.clone();
                                    let toggle_name = spec.name.clone();
                                    let expanded =
                                        self.selected_spec_name.as_deref() == Some(spec.name.as_str());
                                    div()
                                        .id(SharedString::from(format!("wf-spec-row-{ix}")))
                                        .p(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(if expanded { t.pyrite } else { t.grid_minor })
                                        .flex()
                                        .flex_col()
                                        .gap(px(SPACE_1))
                                        .cursor_pointer()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if this.selected_spec_name.as_deref()
                                                == Some(toggle_name.as_str())
                                            {
                                                this.selected_spec_name = None;
                                            } else {
                                                this.selected_spec_name =
                                                    Some(toggle_name.clone());
                                            }
                                            cx.notify();
                                        }))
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
                                                        .min_w_0()
                                                        .flex_1()
                                                        .truncate()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_META))
                                                        .text_color(t.ink_bright)
                                                        .child(spec.name.clone()),
                                                )
                                                .child(
                                                    StudioButton::new(
                                                        SharedString::from(format!(
                                                            "wf-run-spec-{ix}"
                                                        )),
                                                        "Run",
                                                        t,
                                                        ButtonVariant::Accent,
                                                        Some(StudioIcon::Play),
                                                        false,
                                                    )
                                                    .h(px(22.0))
                                                    .px(px(SPACE_2))
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.bridge.update(cx, |b, cx| {
                                                            b.run_workflow_spec(
                                                                run_spec.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    })),
                                                ),
                                        )
                                        .when(expanded, |card| {
                                            card.child(
                                                div()
                                                    .pt(px(SPACE_1))
                                                    .border_t_1()
                                                    .border_color(t.grid_minor)
                                                    .flex()
                                                    .flex_col()
                                                    .gap(px(SPACE_1))
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(format!(
                                                        "Budget cap: ${:.2} · {} command(s)",
                                                        spec.max_cost_usd,
                                                        spec.commands.len()
                                                    ))
                                                    .children(spec.commands.iter().map(|c| {
                                                        div()
                                                            .truncate()
                                                            .text_color(t.ink_secondary)
                                                            .child(format!("$ {c}"))
                                                    })),
                                            )
                                        })
                                })),
                        )
                    })
                    // Active run list
                    .when(!runs.is_empty(), |col| {
                        col.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .text_size(px(TYPE_BADGE))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_muted)
                                        .child("RUN HISTORY"),
                                )
                                .children(runs.iter().enumerate().map(|(ix, run)| {
                                    let is_selected = active_run
                                        .as_ref()
                                        .is_some_and(|a| a.run_id == run.run_id);
                                    let select_id = run.run_id.clone();
                                    div()
                                        .id(SharedString::from(format!("wf-run-item-{ix}")))
                                        .h(px(26.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            t.surface
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                b.select_workflow_run(select_id.clone(), cx);
                                            });
                                        }))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .truncate()
                                                .text_size(px(TYPE_META))
                                                .text_color(if is_selected {
                                                    t.ink_bright
                                                } else {
                                                    t.ink_primary
                                                })
                                                .child(run.name.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(workflow_status_color(run.status, t))
                                                .child(workflow_status_label(run.status)),
                                        )
                                })),
                        )
                    })
                    .when_some(active_run, |col, run| {
                        col.child(self.render_run_detail(&run, t, cx))
                    })
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_workspace_workflows_and_maps_status_labels() {
        let dir = tempfile::tempdir().expect("tempdir");
        let wf_dir = dir.path().join(".skarn/workflows");
        std::fs::create_dir_all(&wf_dir).expect("mkdir");
        std::fs::write(
            wf_dir.join("lint.js"),
            "// command: cargo clippy\nphase('lint');\n",
        )
        .expect("write workflow");

        let specs = discover_workspace_workflows(&dir.path().to_string_lossy());
        assert_eq!(specs.len(), 1);
        assert_eq!(specs[0].name, "lint");
        assert_eq!(specs[0].commands, vec!["cargo clippy".to_string()]);
        assert_eq!(workflow_status_label(WorkflowStatus::Running), "Running");
        assert_eq!(
            workflow_status_label(WorkflowStatus::AwaitingApproval),
            "Needs Approval"
        );
    }
}
