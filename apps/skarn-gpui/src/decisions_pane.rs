//! Studio v3 Decisions & Guardrails Audit Trail (`decisions_pane.rs`).
//!
//! Displays:
//! - Workspace `local_only` privacy policy state (with live toggle)
//! - Active scoped grants (`ScopedGrantDto`) with 1-click session/project revocation
//! - Scoped approval & decision trace history (`DecisionTraceDto`) showing FSM phase,
//!   risk level, tier, privacy blocks, latency, and reason codes.

use gpui::{div, prelude::*, px, Context, Entity, FontWeight, Render, SharedString, Window};
use skarn_protocol::{
    ActionClassDto, DecisionPhaseDto, ExecutionTierDto, GrantDecisionDto, RiskLevelDto,
};

use crate::runtime_bridge::RuntimeBridge;
use crate::theme::{
    tabular_nums, StudioTheme, CONTROL_H_XS, DRAWER_HEADER_H, FONT_MONO, RADIUS_1, RADIUS_SM,
    SPACE_1, SPACE_2, SPACE_3, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ButtonVariant, CalloutTone, StudioButton, StudioCallout, StudioEmptyState, StudioEyebrow,
    StudioIcon, ICON_SM,
};

pub fn action_class_label(c: ActionClassDto) -> &'static str {
    match c {
        ActionClassDto::ReadInspect => "Read / Inspect",
        ActionClassDto::FileEdit => "File Edit",
        ActionClassDto::FileDelete => "File Delete",
        ActionClassDto::CommandAllowlisted => "Cmd (Allowlisted)",
        ActionClassDto::CommandGated => "Cmd (Gated)",
        ActionClassDto::Workflow => "Workflow",
        ActionClassDto::PlanControl => "Plan Control",
        ActionClassDto::Question => "Question",
    }
}

pub fn risk_label(r: RiskLevelDto) -> &'static str {
    match r {
        RiskLevelDto::Low => "LOW",
        RiskLevelDto::Medium => "MED",
        RiskLevelDto::High => "HIGH",
        RiskLevelDto::Critical => "CRIT",
    }
}

fn risk_color(r: RiskLevelDto, t: StudioTheme) -> gpui::Rgba {
    match r {
        RiskLevelDto::Low => t.ok,
        RiskLevelDto::Medium => t.warn,
        RiskLevelDto::High | RiskLevelDto::Critical => t.err,
    }
}

fn risk_well(r: RiskLevelDto, t: StudioTheme) -> gpui::Rgba {
    match r {
        RiskLevelDto::Low => t.ok_well,
        RiskLevelDto::Medium => t.warn_well,
        RiskLevelDto::High | RiskLevelDto::Critical => t.err_well,
    }
}

pub fn is_session_scoped_grant(decision: GrantDecisionDto) -> bool {
    matches!(
        decision,
        GrantDecisionDto::AllowSession | GrantDecisionDto::DenySession
    )
}

pub fn grant_decision_label(decision: GrantDecisionDto) -> &'static str {
    match decision {
        GrantDecisionDto::AllowOnce => "Allow once",
        GrantDecisionDto::AllowSession => "Allow session",
        GrantDecisionDto::AllowProject => "Allow project",
        GrantDecisionDto::DenyOnce => "Deny once",
        GrantDecisionDto::DenySession => "Deny session",
        GrantDecisionDto::DenyProject => "Deny project",
    }
}

fn tier_label(tier: ExecutionTierDto) -> &'static str {
    match tier {
        ExecutionTierDto::Tier1Deterministic => "T1 Det",
        ExecutionTierDto::Tier2DecisionModel => "T2 Decision",
        ExecutionTierDto::Tier3GeneralLlm => "T3 LLM",
    }
}

fn phase_label(phase: DecisionPhaseDto) -> &'static str {
    match phase {
        DecisionPhaseDto::Snapshotted => "Snapshotted",
        DecisionPhaseDto::Routed => "Routed",
        DecisionPhaseDto::Inferred => "Inferred",
        DecisionPhaseDto::SchemaValidated => "Validated",
        DecisionPhaseDto::PolicyEvaluated => "Policy",
        DecisionPhaseDto::ApprovalPending => "Pending",
        DecisionPhaseDto::SnapshotRechecked => "Rechecked",
        DecisionPhaseDto::Executed => "Executed",
        DecisionPhaseDto::Verified => "Verified",
        DecisionPhaseDto::Stale => "Stale",
        DecisionPhaseDto::Escalated => "Escalated",
        DecisionPhaseDto::Rejected => "Rejected",
        DecisionPhaseDto::Cancelled => "Cancelled",
        DecisionPhaseDto::Failed => "Failed",
    }
}

pub struct DecisionsPaneView {
    bridge: Entity<RuntimeBridge>,
    embedded: bool,
    last_observer_key: u64,
}

impl DecisionsPaneView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let initial_key = bridge.read(cx).decisions_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let key = b.read(cx).decisions_observer_key();
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            embedded: false,
            last_observer_key: initial_key,
        }
    }

    pub fn with_embedded(mut self, embedded: bool) -> Self {
        self.embedded = embedded;
        self
    }
}

impl Render for DecisionsPaneView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (t, local_only, grants, traces) = self.bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.local_only,
                b.scoped_grants.clone(),
                b.decision_traces.clone(),
            )
        });

        let embedded = self.embedded;
        let grants_len = grants.len();
        let traces_len = traces.len();
        let header_controls = div()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .child(
                div()
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_BADGE))
                    .text_color(t.ink_muted)
                    .child(format!("{grants_len} grants · {traces_len} traces")),
            )
            .child(
                StudioButton::new(
                    "decisions-local-only-toggle",
                    if local_only {
                        "Local-only: ON"
                    } else {
                        "Local-only: OFF"
                    },
                    t,
                    if local_only {
                        ButtonVariant::Accent
                    } else {
                        ButtonVariant::Hairline
                    },
                    Some(if local_only {
                        StudioIcon::Lock
                    } else {
                        StudioIcon::Unlock
                    }),
                    false,
                )
                .h(px(CONTROL_H_XS))
                .px(px(SPACE_2))
                .text_size(px(TYPE_META))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bridge.update(cx, |b, cx| {
                        b.set_local_only(!local_only, cx);
                    });
                })),
            );
        let (standalone_controls, embedded_controls) = if embedded {
            (None, Some(header_controls))
        } else {
            (Some(header_controls), None)
        };

        div()
            .id("decisions-pane-root")
            .size_full()
            .bg(t.ground)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Standalone policy header (collapsed into inline utility row when embedded in dock)
            .when(!self.embedded, |root| {
                root.child(
                    div()
                        .h(px(DRAWER_HEADER_H))
                        .px(px(SPACE_2))
                        .flex_shrink_0()
                        .bg(t.surface)
                        .border_b_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .child(icon(StudioIcon::Shield, ICON_SM, t.pyrite))
                                .child(
                                    div()
                                        .text_size(px(TYPE_UI))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(t.ink_bright)
                                        .child("Decisions & Guardrails"),
                                ),
                        )
                        .when_some(standalone_controls, |hdr, ctrl| hdr.child(ctrl)),
                )
            })
            // Scroll body
            .child(
                div()
                    .id("decisions-scroll-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(SPACE_2))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    .when_some(embedded_controls, |col, ctrl| {
                        col.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_end()
                                .child(ctrl),
                        )
                    })
                    .when(local_only, |col| {
                        col.child(StudioCallout::render(
                            t,
                            CalloutTone::Ok,
                            "Local-only privacy boundary active",
                            Some(
                                "Cloud decision providers are blocked at the orchestrator boundary."
                                    .into(),
                            ),
                            None,
                        ))
                    })
                    // Active scoped grants
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(StudioEyebrow::render(t, "Active Scoped Grants"))
                            .when(grants.is_empty(), |sec| {
                                sec.child(
                                    div()
                                        .p(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child("No active session or project grants."),
                                )
                            })
                            .children(grants.into_iter().enumerate().map(|(ix, g)| {
                                let action_class = g.action_class;
                                let target_pattern = g.target_pattern.clone();
                                let session_scoped = is_session_scoped_grant(g.decision);
                                let allow = matches!(
                                    g.decision,
                                    GrantDecisionDto::AllowOnce
                                        | GrantDecisionDto::AllowSession
                                        | GrantDecisionDto::AllowProject
                                );

                                div()
                                    .id(SharedString::from(format!("grant-row-{ix}")))
                                    .w_full()
                                    .min_w_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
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
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(SPACE_1))
                                                    .py(px(SPACE_HALF))
                                                    .rounded(px(RADIUS_1))
                                                    .bg(if allow { t.ok_well } else { t.err_well })
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(if allow { t.ok } else { t.err })
                                                    .child(grant_decision_label(g.decision)),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.ink_primary)
                                                    .child(action_class_label(g.action_class)),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_secondary)
                                                    .child(g.target_pattern.clone()),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(SPACE_1))
                                                    .rounded(px(RADIUS_1))
                                                    .bg(risk_well(g.max_risk, t))
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(risk_color(g.max_risk, t))
                                                    .child(risk_label(g.max_risk)),
                                            ),
                                    )
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!("grant-revoke-{ix}")),
                                            "Revoke",
                                            t,
                                            ButtonVariant::Danger,
                                            Some(StudioIcon::Trash),
                                            false,
                                        )
                                        .h(px(22.0))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_BADGE))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                b.revoke_scoped_grant(
                                                    action_class,
                                                    target_pattern.clone(),
                                                    session_scoped,
                                                    cx,
                                                );
                                            });
                                        })),
                                    )
                            })),
                    )
                    // Decision trace audit trail
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(StudioEyebrow::render(t, "Decision & Approval History"))
                            .when(traces.is_empty(), |sec| {
                                sec.child(
                                    div().min_h(px(130.0)).w_full().child(StudioEmptyState::render(
                                        t,
                                        StudioIcon::Shield,
                                        "No decision traces yet",
                                        "Tool validations, policy checks, and privacy blocks appear here in real time.",
                                        None,
                                    )),
                                )
                            })
                            .children(traces.iter().enumerate().map(|(ix, tr)| {
                                div()
                                    .id(SharedString::from(format!("decision-trace-{ix}")))
                                    .w_full()
                                    .min_w_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.surface)
                                    .border_1()
                                    .border_color(t.grid_minor)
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
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .px(px(SPACE_1))
                                                    .rounded(px(RADIUS_1))
                                                    .bg(risk_well(tr.risk, t))
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(risk_color(tr.risk, t))
                                                    .child(risk_label(tr.risk)),
                                            )
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_bright)
                                                    .child(tr.action_id.clone()),
                                            )
                                            .child(
                                                div()
                                                    .px(px(SPACE_1))
                                                    .rounded(px(RADIUS_1))
                                                    .bg(t.elevated)
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_secondary)
                                                    .child(phase_label(tr.phase)),
                                            )
                                            .when(tr.privacy_blocked_cloud, |r| {
                                                r.child(
                                                    div()
                                                        .px(px(SPACE_1))
                                                        .rounded(px(RADIUS_1))
                                                        .bg(t.ok_well)
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.ok)
                                                        .child("BLOCKED CLOUD"),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(tr.reason_code.clone()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(tier_label(tr.selected_tier))
                                            .when_some(tr.latency_ms, |r, ms| {
                                                r.child(format!("{ms}ms"))
                                            }),
                                    )
                            })),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grant_scope_and_labels_match_decision_contract() {
        assert!(is_session_scoped_grant(GrantDecisionDto::AllowSession));
        assert!(is_session_scoped_grant(GrantDecisionDto::DenySession));
        assert!(!is_session_scoped_grant(GrantDecisionDto::AllowProject));
        assert!(!is_session_scoped_grant(GrantDecisionDto::AllowOnce));
        assert_eq!(risk_label(RiskLevelDto::Critical), "CRIT");
        assert_eq!(action_class_label(ActionClassDto::FileEdit), "File Edit");
    }
}
