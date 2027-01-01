use gpui::{div, prelude::*, px, AnyElement, Context, FontWeight, SharedString};
use skarn_protocol::SubagentTerminalStatus;

use crate::runtime_bridge::{SubagentCardState, SubagentLogKind};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM, SPACE_1, SPACE_2,
    SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, spinner_icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon, ICON_SM, ICON_XS,
};

use super::InspectorPaneView;

impl InspectorPaneView {
    pub(super) fn render_agents_tab(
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
}
