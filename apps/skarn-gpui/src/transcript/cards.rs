use super::*;

impl TranscriptView {
    pub(super) fn render_plan_card(
        &self,
        plan: &PlanCardData,
        approved: bool,
        approval_payload: Option<ApprovalNeededDto>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stripe = if approved { t.ok } else { t.pyrite };
        let plan_id = plan.id.clone();
        let steps_for_build = plan.steps.clone();
        let deny_approval = approval_payload.clone();

        div()
            .id(SharedString::from(format!("plan-card-{}", plan.id)))
            .relative()
            .w_full()
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if approved {
                t.ok.alpha(0.5)
            } else {
                t.grid_major
            })
            .overflow_hidden()
            .pl(px(SPACE_3))
            .pr(px(SPACE_3))
            .py(px(SPACE_3))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(stripe),
            )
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
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Shield, ICON_MD, stripe))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(plan.title.clone()),
                            )
                            .child(
                                div()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .bg(if approved { t.ok_well } else { t.tint_accent })
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(stripe)
                                    .child(if approved {
                                        "APPROVED".to_string()
                                    } else {
                                        format!("{} STEPS", plan.steps.len())
                                    }),
                            ),
                    )
                    .when(!approved, |hdr| {
                        hdr.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .when_some(deny_approval, |actions, payload| {
                                    actions.child(
                                        StudioButton::new(
                                            SharedString::from(format!("plan-revise-{}", plan.id)),
                                            "Revise",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .h(px(24.0))
                                        .px(px(SPACE_2))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.resolve_approval(
                                                        &payload,
                                                        DecisionDto::Deny,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "plan-approve-build-{}",
                                            plan.id
                                        )),
                                        "Approve & Build",
                                        t,
                                        ButtonVariant::Accent,
                                        Some(StudioIcon::Check),
                                        false,
                                    )
                                    .h(px(24.0))
                                    .px(px(SPACE_2))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                if let Some(payload) = &approval_payload {
                                                    b.approved_plan_ids.insert(plan_id.clone());
                                                    b.set_work_mode(ComposerWorkMode::Build, cx);
                                                    b.resolve_approval(
                                                        payload,
                                                        DecisionDto::Approve,
                                                        cx,
                                                    );
                                                } else {
                                                    b.approve_plan_and_build(
                                                        plan_id.clone(),
                                                        steps_for_build.clone(),
                                                        cx,
                                                    );
                                                }
                                            });
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .when_some(plan.summary.clone(), |el, summary| {
                el.child(
                    div()
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_secondary)
                        .child(summary),
                )
            })
            .child(div().flex().flex_col().gap(px(SPACE_1)).children(
                plan.steps.iter().enumerate().map(|(i, step)| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(if approved { t.ok } else { t.pyrite })
                                .child(format!("{:02}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_primary)
                                .child(step.clone()),
                        )
                }),
            ))
            .into_any_element()
    }

    pub(super) fn render_question_card(
        &mut self,
        question_dto: &ApprovalNeededDto,
        step_index: usize,
        step_total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let qid = question_dto.approval_id.as_str().to_string();
        let card = self
            .question_cards
            .entry(qid)
            .or_insert_with(|| {
                let bridge = self.bridge.clone();
                let dto = question_dto.clone();
                cx.new(|cx| QuestionCardView::new(bridge, dto, step_index, step_total, cx))
            })
            .clone();
        card.update(cx, |view, _| view.set_step_position(step_index, step_total));
        card.into_any_element()
    }

    pub(super) fn render_approval_card(
        &mut self,
        approval: &ApprovalNeededDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if approval.prompt.is_some() {
            return self.render_question_card(approval, 0, 1, cx);
        }
        if let Some(plan) = &approval.plan {
            let card = PlanCardData {
                id: format!("approval-{}", approval.approval_id.as_str()),
                title: "Proposed Plan".into(),
                summary: plan.summary.clone(),
                steps: plan.steps.clone(),
            };
            let approved = self.bridge.read(cx).approved_plan_ids.contains(&card.id);
            return self.render_plan_card(&card, approved, Some(approval.clone()), t, cx);
        }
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
            .id(SharedString::from(format!(
                "approval-card-{}",
                approval.approval_id.as_str()
            )))
            .debug_selector(|| "transcript-approval-card".to_string())
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if is_high_risk { t.err } else { t.warn })
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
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
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(
                                StudioIcon::Shield,
                                ICON_MD,
                                if is_high_risk { t.err } else { t.warn },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(approval.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .bg(if is_high_risk {
                                        t.err_well
                                    } else {
                                        t.warn_well
                                    })
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if is_high_risk { t.err } else { t.warn })
                                    .child(risk_label),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .child("Action required"),
                    ),
            )
            .when(!approval.risk_reasons.is_empty(), |el| {
                let reason_text = approval.risk_reasons.join(" · ");
                let strip_fg = if is_high_risk {
                    t.warn
                } else {
                    t.ink_secondary
                };
                let strip_bg = if is_high_risk { t.warn_well } else { t.surface };
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "approval-risk-reasons-{}",
                            approval.approval_id.as_str()
                        )))
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(concentric_radius(RADIUS_MD, SPACE_3)))
                        .bg(strip_bg)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(icon(StudioIcon::Warning, ICON_XS, strip_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_BADGE))
                                .line_height(lh_ui(TYPE_BADGE))
                                .text_color(strip_fg)
                                .child(reason_text),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .bg(t.well)
                    .font_family(FONT_MONO)
                    .text_size(px(TYPE_UI))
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
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .font_family(FONT_MONO)
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_secondary)
                        .child(preview),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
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
}
