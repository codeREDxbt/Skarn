use gpui::{
    div, prelude::*, px, ClipboardItem, Context, FontWeight, MouseButton, SharedString, Window,
};
use skarn_protocol::SessionId;

use crate::runtime_bridge::{ProjectGroupView, SessionRowView, SidebarStatus};
use crate::theme::{
    mono_label, tabular_nums, StudioTheme, FONT_MONO, RADIUS_2, RADIUS_PILL, RADIUS_SM,
    SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2, SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ContextMenuEntry, ContextMenuItem, MonolithIndicator, MonolithState, StudioButton,
    StudioContextMenu, StudioIcon, StudioTextInput, ICON_SM, ICON_XS,
};

use super::{show_row_actions, SidebarView};

impl SidebarView {
    pub(super) fn open_session_context_menu(
        &mut self,
        sid: SessionId,
        title: String,
        pinned: bool,
        position: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let this = cx.entity().clone();
        let this_dismiss = this.clone();
        let bridge_pin = self.bridge.clone();
        let bridge_del = self.bridge.clone();
        let sid_pin = sid.clone();
        let sid_ren = sid.clone();
        let sid_del = sid.clone();
        let title_ren = title.clone();
        let title_copy = title.clone();
        let entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new(
                    "sb-pin-toggle",
                    if pinned { "Unpin" } else { "Pin" },
                    move |_, cx| {
                        bridge_pin.update(cx, |b, cx| {
                            b.pin_session(sid_pin.clone(), !pinned, cx);
                        });
                    },
                )
                .with_icon(StudioIcon::Pin),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("sb-rename", "Rename", move |w, cx| {
                    this.update(cx, |v, cx| {
                        v.begin_rename(sid_ren.clone(), title_ren.clone(), w, cx);
                    });
                })
                .with_icon(StudioIcon::Edit),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("sb-copy-title", "Copy Session Title", move |_, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(title_copy.clone()));
                })
                .with_icon(StudioIcon::Copy),
            ),
            ContextMenuEntry::Separator,
            ContextMenuEntry::Action(
                ContextMenuItem::new("sb-delete", "Delete", move |_, cx| {
                    bridge_del.update(cx, |b, cx| {
                        b.delete_session(sid_del.clone(), cx);
                    });
                })
                .with_icon(StudioIcon::Trash)
                .danger(true),
            ),
        ];
        let theme = self.bridge.read(cx).theme();
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                position,
                entries,
                None,
                move |_, cx| {
                    this_dismiss.update(cx, |v, cx| {
                        v.context_menu = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        self.context_menu = Some(menu);
        cx.notify();
    }

    fn begin_rename(
        &mut self,
        sid: SessionId,
        current_title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = self.bridge.read(cx).theme();
        let weak_self = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        let commit_sid = sid.clone();
        let input = cx.new(|cx| {
            StudioTextInput::new("sidebar-rename-input", "Session title…", theme, cx)
                .with_compact(true)
                .with_value(current_title)
                .on_submit(move |new_title, _, cx| {
                    let val = new_title.to_string();
                    let target = commit_sid.clone();
                    let _ = weak_self.update(cx, |view, cx| {
                        view.bridge.update(cx, |b, cx| {
                            b.rename_session(target, val, cx);
                        });
                        view.renaming_session_id = None;
                        view.rename_input = None;
                        cx.notify();
                    });
                })
                .on_cancel(move |_, cx| {
                    let _ = weak_cancel.update(cx, |view, cx| {
                        view.renaming_session_id = None;
                        view.rename_input = None;
                        cx.notify();
                    });
                })
        });
        input.update(cx, |inp, cx| inp.select_all_and_focus(window, cx));
        self.renaming_session_id = Some(sid);
        self.rename_input = Some(input);
        cx.notify();
    }

    /// Fixed 14px leading status slot — strictly mutually exclusive glyphs, zero bordered pills.
    /// Precedence: `NeedsApproval` > `Working` > `Error` > `Unread` > `Idle`.
    fn render_status_slot(
        &self,
        sid: &SessionId,
        status: SidebarStatus,
        t: StudioTheme,
        reduce_motion: bool,
    ) -> impl IntoElement {
        let slot = div()
            .w(px(14.0))
            .h(px(14.0))
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center();

        match status {
            SidebarStatus::NeedsApproval => slot
                .debug_selector(|| "sidebar-status-needs-approval".to_string())
                .child(
                    div()
                        .w(px(6.5))
                        .h(px(6.5))
                        .rounded(px(RADIUS_PILL))
                        .bg(t.pyrite),
                ),
            SidebarStatus::Working => slot
                .debug_selector(|| "sidebar-status-working".to_string())
                .child(MonolithIndicator::render(
                    format!("sb-working-{}", sid.as_str()),
                    t,
                    12.0,
                    MonolithState::Working,
                    reduce_motion,
                )),
            SidebarStatus::Error => slot
                .debug_selector(|| "sidebar-status-error".to_string())
                .child(icon(StudioIcon::Error, ICON_SM, t.err)),
            SidebarStatus::Unread => slot
                .debug_selector(|| "sidebar-status-unread".to_string())
                .child(
                    div()
                        .w(px(5.5))
                        .h(px(5.5))
                        .rounded(px(RADIUS_PILL))
                        .bg(t.ink_muted),
                ),
            SidebarStatus::Idle => slot,
        }
    }

    fn render_session_row(
        &self,
        row: &SessionRowView,
        active_session_id: Option<&SessionId>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_active = active_session_id == Some(&row.session_id);
        let is_renaming = self.renaming_session_id.as_ref() == Some(&row.session_id);
        let sid = row.session_id.clone();
        let pin_sid = row.session_id.clone();
        let rename_sid = row.session_id.clone();
        let delete_sid = row.session_id.clone();
        let qbadge_sid = row.session_id.clone();
        let current_title = row.title.clone();
        let pinned = row.pinned;
        let pending_q = self.bridge.read(cx).pending_question_count(&row.session_id);
        let group_name = SharedString::from(format!("row-grp-{}", sid.as_str()));
        let show_actions = show_row_actions(
            self.hovered_session_id.as_ref(),
            self.focused_session_id.as_ref(),
            &row.session_id,
        );
        let reduce_motion = cx.reduce_motion();
        let hover_sid = row.session_id.clone();

        if is_renaming {
            if let Some(ref input) = self.rename_input {
                return div()
                    .id(SharedString::from(format!(
                        "sidebar-session-rename-{}",
                        sid.as_str()
                    )))
                    .h(px(30.0))
                    .w_full()
                    .px(px(SPACE_1))
                    .flex()
                    .items_center()
                    .child(input.clone());
            }
        }

        div()
            .id(SharedString::from(format!(
                "sidebar-session-row-{}",
                sid.as_str()
            )))
            .group(group_name.clone())
            .relative()
            .h(px(30.0))
            .w_full()
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if is_active { t.elevated } else { t.surface })
            .hover(|s| {
                if is_active {
                    s.bg(t.elevated)
                } else {
                    s.bg(t.faint)
                }
            })
            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                if *hovered {
                    if this.hovered_session_id.as_ref() != Some(&hover_sid) {
                        this.hovered_session_id = Some(hover_sid.clone());
                        cx.notify();
                    }
                } else if this.hovered_session_id.as_ref() == Some(&hover_sid) {
                    this.hovered_session_id = None;
                    cx.notify();
                }
            }))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(SPACE_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = sid.clone();
                this.focused_session_id = Some(target.clone());
                this.bridge.update(cx, |b, cx| b.switch_session(target, cx));
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener({
                    let menu_sid = row.session_id.clone();
                    let menu_title = row.title.clone();
                    move |this, ev: &gpui::MouseDownEvent, window, cx| {
                        cx.stop_propagation();
                        this.open_session_context_menu(
                            menu_sid.clone(),
                            menu_title.clone(),
                            pinned,
                            ev.position,
                            window,
                            cx,
                        );
                    }
                }),
            )
            // 2px Pyrite left accent for active session
            .child(
                div()
                    .w(px(SIDEBAR_ACCENT_PX))
                    .h(px(16.0))
                    .rounded(px(RADIUS_PILL))
                    .bg(if is_active {
                        t.pyrite
                    } else {
                        t.surface.alpha(0.0)
                    })
                    .flex_shrink_0(),
            )
            // 14px mutually exclusive leading status slot
            .child(self.render_status_slot(&row.session_id, row.status, t, reduce_motion))
            // Single-line truncated session title
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(TYPE_UI))
                    .font_weight(if is_active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_active {
                        t.ink_bright
                    } else {
                        t.ink_primary
                    })
                    .child(row.title.clone()),
            )
            // Quiet "Needs you" micro-label when waiting on approval (zero bordered pill).
            .when(
                row.status == SidebarStatus::NeedsApproval && !show_actions,
                |el| {
                    el.child(
                        div()
                            .debug_selector(|| "sidebar-needs-you".to_string())
                            .flex_shrink_0()
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.pyrite)
                            .child("Needs you"),
                    )
                },
            )
            // Attention badge when session has pending interactive question(s)
            .when(pending_q > 0, |el| {
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "sidebar-session-qbadge-{}",
                            qbadge_sid.as_str()
                        )))
                        .h(px(16.0))
                        .px(px(SPACE_1))
                        .rounded(px(RADIUS_PILL))
                        .bg(t.tint_accent)
                        .border_1()
                        .border_color(t.pyrite)
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_HALF))
                        .child(icon(StudioIcon::Question, ICON_XS, t.pyrite))
                        .child(
                            mono_label(TYPE_BADGE, t.pyrite)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!("{pending_q}")),
                        ),
                )
            })
            // Subtle pin marker when pinned (hidden when action cluster is mounted)
            .when(
                pinned && row.status != SidebarStatus::NeedsApproval && !show_actions,
                |el| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .child(icon(StudioIcon::Pin, ICON_XS, t.pyrite)),
                    )
                },
            )
            // Muted tabular relative timestamp (hidden when action cluster is mounted)
            .when_some(
                row.relative_time
                    .clone()
                    .filter(|_| row.status != SidebarStatus::NeedsApproval && !show_actions),
                |el, rel| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .child(rel),
                    )
                },
            )
            // In-flow right flex-slot row actions — swaps cleanly with timestamp/pin
            // when hovered or focused (NO `.occlude()` overlay, so hovering the buttons
            // keeps the parent row's `on_hover` stable with zero flicker/oscillation).
            .when(show_actions, |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .h(px(22.0))
                        .px(px(SPACE_HALF))
                        .rounded(px(RADIUS_2))
                        .bg(if is_active { t.elevated } else { t.faint })
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .flex()
                        .items_center()
                        .gap(px(SPACE_HALF))
                        .child(
                            StudioButton::icon_only(
                                SharedString::from(format!("row-pin-{}", pin_sid.as_str())),
                                t,
                                StudioIcon::Pin,
                                20.0,
                                if pinned { t.pyrite } else { t.ink_muted },
                                t.surface_hover,
                            )
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let target = pin_sid.clone();
                                    this.bridge.update(cx, |b, cx| {
                                        b.pin_session(target, !pinned, cx);
                                    });
                                },
                            )),
                        )
                        .child(
                            StudioButton::icon_only(
                                SharedString::from(format!("row-rename-{}", rename_sid.as_str())),
                                t,
                                StudioIcon::Edit,
                                20.0,
                                t.ink_muted,
                                t.surface_hover,
                            )
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.begin_rename(
                                        rename_sid.clone(),
                                        current_title.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                        )
                        .child(
                            StudioButton::icon_only(
                                SharedString::from(format!("row-delete-{}", delete_sid.as_str())),
                                t,
                                StudioIcon::Trash,
                                20.0,
                                t.err,
                                t.err_well,
                            )
                            .debug_selector(|| "sidebar-row-delete".to_string())
                            .on_click(cx.listener(
                                move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    let target = delete_sid.clone();
                                    this.hovered_session_id = None;
                                    if this.focused_session_id.as_ref() == Some(&target) {
                                        this.focused_session_id = None;
                                    }
                                    this.bridge.update(cx, |b, cx| {
                                        b.delete_session(target, cx);
                                    });
                                },
                            )),
                        ),
                )
            })
    }

    pub(super) fn render_project_group(
        &self,
        group: &ProjectGroupView,
        active_session_id: Option<&SessionId>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let is_collapsed = self.collapsed_groups.contains(&group.key);
        let group_key = group.key.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .child(
                div()
                    .id(SharedString::from(format!(
                        "sidebar-group-toggle-{}",
                        group.key
                    )))
                    .h(px(26.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_2))
                    .hover(|s| s.bg(t.faint))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if this.collapsed_groups.contains(&group_key) {
                            this.collapsed_groups.remove(&group_key);
                        } else {
                            this.collapsed_groups.insert(group_key.clone());
                        }
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .min_w_0()
                            .flex_1()
                            .child(icon(
                                if is_collapsed {
                                    StudioIcon::ChevronRight
                                } else {
                                    StudioIcon::ChevronDown
                                },
                                ICON_XS,
                                t.ink_muted,
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .w_full()
                                    .truncate()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if group.is_active_project {
                                        t.ink_primary
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(group.label.clone()),
                            )
                            .when(group.is_active_project, |el| {
                                el.child(
                                    div()
                                        .w(px(5.0))
                                        .h(px(5.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.ok)
                                        .flex_shrink_0(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(group.sessions.len().to_string()),
                    ),
            )
            .when(!is_collapsed, |el| {
                el.children(
                    group
                        .sessions
                        .iter()
                        .map(|row| self.render_session_row(row, active_session_id, t, cx)),
                )
            })
    }
}
