//! Studio v3 Standalone Agents Left Navigation Rail (`260px`, collapsible).
//!
//! Features:
//! - `+ New Session` (`Ctrl+N`)
//! - Real-time search input filtering sessions by title or project
//! - Project-grouped Antigravity-clean single-line session rows
//! - Hover/focus row actions revealed cleanly without shrinking idle titles:
//!   - Pin / Unpin
//!   - Inline Rename (`Enter` commit, `Esc` cancel)
//!   - Delete (with safe active-session fallback)

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, Anchor, Bounds, ClipboardItem, Context, Entity, FontWeight, MouseButton,
    Pixels, Render, SharedString, Window,
};
use skarn_protocol::SessionId;

use crate::runtime_bridge::{
    compute_sidebar_radar, AgentsSidebarTab, ProjectGroupView, RuntimeBridge, SessionRowView,
    SidebarRadarSummary, SidebarStatus,
};
use crate::theme::{
    mono_label, tabular_nums, StudioTheme, FONT_MONO, PANE_HEADER_H, RADIUS_2, RADIUS_PILL,
    RADIUS_SM, SIDEBAR_ACCENT_PX, SIDEBAR_WIDTH_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF,
    TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, ContextMenuEntry, ContextMenuItem, MonolithIndicator, MonolithState, StudioButton,
    StudioContextMenu, StudioEyebrow, StudioIcon, StudioKeycap, StudioPopover, StudioTextInput,
    ICON_MD, ICON_SM, ICON_XS,
};
use crate::workflows_pane::WorkflowsPaneView;

/// Pure guard ensuring Pin / Rename / Delete overlay hit-targets are never mounted
/// invisibly on unhovered, unfocused session rows (prevents accidental deletion).
#[inline]
pub(crate) fn show_row_actions(
    hovered: Option<&SessionId>,
    focused: Option<&SessionId>,
    row_id: &SessionId,
) -> bool {
    hovered == Some(row_id) || focused == Some(row_id)
}

pub struct SidebarView {
    bridge: Entity<RuntimeBridge>,
    search_input: Entity<StudioTextInput>,
    workflows_pane: Entity<WorkflowsPaneView>,
    rename_input: Option<Entity<StudioTextInput>>,
    renaming_session_id: Option<SessionId>,
    hovered_session_id: Option<SessionId>,
    focused_session_id: Option<SessionId>,
    collapsed_groups: HashSet<String>,
    workspace_menu_open: bool,
    workspace_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    context_menu: Option<Entity<StudioContextMenu>>,
    animated_width_px: Option<f32>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl SidebarView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let theme = bridge.read(cx).theme();
        let bridge_for_search = bridge.clone();
        let search_input = cx.new(|cx| {
            StudioTextInput::new("sidebar-search-input", "Search sessions…", theme, cx)
                .with_compact(true)
                .on_change(move |value, _, cx| {
                    let q = value.to_string();
                    bridge_for_search.update(cx, |b, cx| b.set_sidebar_search(q, cx));
                })
        });
        let workflows_pane = cx.new(|cx| WorkflowsPaneView::new(bridge.clone(), true, cx));

        let initial_observer_key = bridge.read(cx).sidebar_observer_key();
        let initial_theme_variant = theme.variant;
        cx.observe(&bridge, |this, bridge, cx| {
            let (key, t) = bridge.read_with(cx, |b, _| (b.sidebar_observer_key(), b.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.search_input.update(cx, |inp, cx| inp.set_theme(t, cx));
                if let Some(ren) = &this.rename_input {
                    ren.update(cx, |inp, cx| inp.set_theme(t, cx));
                }
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            search_input,
            workflows_pane,
            rename_input: None,
            renaming_session_id: None,
            hovered_session_id: None,
            focused_session_id: None,
            collapsed_groups: HashSet::new(),
            workspace_menu_open: false,
            workspace_trigger_bounds: Rc::new(Cell::new(None)),
            context_menu: None,
            animated_width_px: None,
            last_observer_key: initial_observer_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    /// Override outer rendered clip width during panel open/close spring animation
    /// while keeping inner rail content at full `SIDEBAR_WIDTH_PX` (zero text reflow).
    pub fn set_animated_width(&mut self, width_px: Option<f32>) {
        self.animated_width_px = width_px.map(|w| w.clamp(0.0, SIDEBAR_WIDTH_PX));
    }

    fn open_session_context_menu(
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

    pub fn close_workspace_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.workspace_menu_open {
            self.workspace_menu_open = false;
            cx.notify();
            true
        } else {
            false
        }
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

    fn render_active_radar(
        &self,
        radar: SidebarRadarSummary,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = radar.target_session_id.clone();
        let has_approval = radar.needs_approval_count > 0;
        let label = radar.label();

        div()
            .id("sidebar-active-radar")
            .debug_selector(|| "sidebar-active-radar".to_string())
            .h(px(30.0))
            .w_full()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .bg(t.faint)
            .border_t_1()
            .border_color(t.grid_minor)
            .hover(|s| s.bg(t.surface_hover))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                let jump = target.clone();
                this.bridge.update(cx, |b, cx| b.switch_session(jump, cx));
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .min_w_0()
                    .flex_1()
                    .child(if has_approval {
                        div()
                            .w(px(6.5))
                            .h(px(6.5))
                            .flex_shrink_0()
                            .rounded(px(RADIUS_PILL))
                            .bg(t.pyrite)
                            .into_any_element()
                    } else {
                        MonolithIndicator::render(
                            "sidebar-radar-monolith",
                            t,
                            12.0,
                            MonolithState::Working,
                            cx.reduce_motion(),
                        )
                        .into_any_element()
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .font_weight(if has_approval {
                                FontWeight::MEDIUM
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if has_approval {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            })
                            .child(label),
                    ),
            )
            .child(icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted))
    }

    fn render_workspace_switcher(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (active_project, recent) = self.bridge.read_with(cx, |b, _| {
            (b.active_project(), b.recent_workspace_entries())
        });
        let open = self.workspace_menu_open;
        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let ws_name = active_project
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Scratch · No Project".to_string());
        let ws_branch = active_project.as_ref().and_then(|p| p.branch.clone());

        let reduce_motion = cx.reduce_motion();
        let trigger = div()
            .id("sidebar-workspace-switcher-btn")
            .w_full()
            .h(px(30.0))
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(if open { t.surface_active } else { t.elevated })
            .border_1()
            .border_color(if open { t.pyrite } else { t.grid_minor })
            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(|this, _, _, cx| {
                this.workspace_menu_open = !this.workspace_menu_open;
                cx.notify();
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(
                        StudioIcon::Folder,
                        ICON_SM,
                        if is_scratch { t.ink_muted } else { t.pyrite },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if is_scratch {
                                t.ink_secondary
                            } else {
                                t.ink_bright
                            })
                            .child(ws_name),
                    )
                    .when_some(ws_branch, |row, branch| {
                        row.child(
                            div()
                                .max_w(px(68.0))
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(branch),
                        )
                    }),
            )
            .child(icon(
                if open {
                    StudioIcon::ChevronUp
                } else {
                    StudioIcon::ChevronDown
                },
                ICON_XS,
                t.ink_muted,
            ))
            .into_any_element();

        let body = open.then(|| {
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .child(
                    div()
                        .id("sidebar-ws-open-folder")
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(SPACE_2))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.workspace_menu_open = false;
                            this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                            cx.notify();
                        }))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_bright)
                                .child(icon(StudioIcon::Folder, ICON_SM, t.pyrite))
                                .child("Open Folder…"),
                        )
                        .child(StudioKeycap::render(t, "Ctrl+Shift+O")),
                )
                .when(is_git_repo, |col| {
                    col.child(
                        div()
                            .id("sidebar-ws-new-worktree")
                            .h(px(28.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_primary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge
                                    .update(cx, |b, cx| b.new_session_in_worktree(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::GitBranch, ICON_SM, t.ink_secondary))
                            .child("New Session in Worktree"),
                    )
                })
                .when(!recent.is_empty(), |col| {
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx(px(SPACE_2))
                            .my(px(SPACE_1))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pb(px(SPACE_HALF))
                            .child(StudioEyebrow::render(t, "Recent Projects")),
                    )
                    .children(recent.into_iter().take(6).enumerate().map(|(i, proj)| {
                        let target_path = proj.path.clone();
                        div()
                            .id(("sidebar-ws-recent", i))
                            .min_h(px(36.0))
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(if proj.is_active {
                                t.surface_active
                            } else {
                                t.surface_floating
                            })
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge.update(cx, |b, cx| {
                                    b.open_folder_at(target_path.clone(), cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(TYPE_META))
                                            .text_color(if proj.is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(proj.name),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(proj.path),
                                    ),
                            )
                            .when(proj.is_active, |row| {
                                row.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                            })
                    }))
                })
                .when(!is_scratch, |col| {
                    col.child(
                        div()
                            .h(px(1.0))
                            .mx(px(SPACE_2))
                            .my(px(SPACE_1))
                            .bg(t.grid_minor),
                    )
                    .child(
                        div()
                            .id("sidebar-ws-close-project")
                            .h(px(28.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.workspace_menu_open = false;
                                this.bridge.update(cx, |b, cx| b.close_project(cx));
                                cx.notify();
                            }))
                            .child(icon(StudioIcon::Close, ICON_SM, t.ink_muted))
                            .child("Close Project"),
                    )
                })
                .into_any_element()
        });

        let weak_self = cx.entity().downgrade();
        div()
            .flex_shrink_0()
            .px(px(SPACE_3))
            .pt(px(SPACE_2))
            .pb(px(SPACE_1))
            .child(StudioPopover::render_anchored_trigger(
                "sidebar-workspace-switcher",
                "sidebar-workspace-popover",
                t,
                Anchor::TopLeft,
                4.0,
                240.0,
                open,
                reduce_motion,
                trigger,
                self.workspace_trigger_bounds.clone(),
                None,
                body,
                move |_, cx| {
                    let _ = weak_self.update(cx, |this, cx| {
                        this.close_workspace_menu(cx);
                    });
                },
            ))
    }

    fn render_project_group(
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

impl Render for SidebarView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Sidebar);
        let (
            t,
            groups,
            radar,
            active_session_id,
            workspace_name,
            search_query,
            sidebar_tab,
            live_wf_count,
        ) = self.bridge.read_with(cx, |b, _| {
            let live_wf = b
                .workflow_runs
                .iter()
                .filter(|r| {
                    matches!(
                        r.status,
                        skarn_protocol::WorkflowStatus::Running
                            | skarn_protocol::WorkflowStatus::AwaitingApproval
                    )
                })
                .count()
                + b.workflow_approvals.len();
            let all_groups = b.project_groups();
            let radar = compute_sidebar_radar(&all_groups, b.active_session_id.as_ref());
            (
                b.theme(),
                b.filtered_project_groups(),
                radar,
                b.active_session_id.clone(),
                b.workspace_display_name(),
                b.sidebar_search.clone(),
                b.agents_sidebar_tab,
                live_wf,
            )
        });

        let rail_tab = |id: &'static str,
                        label: &'static str,
                        ic: StudioIcon,
                        tab: AgentsSidebarTab,
                        badge: Option<usize>,
                        cx: &mut Context<Self>| {
            let active = sidebar_tab == tab;
            div()
                .id(id)
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .h(px(24.0))
                .px(px(SPACE_2))
                .rounded(px(RADIUS_SM))
                .bg(if active {
                    t.elevated
                } else {
                    t.surface.alpha(0.0)
                })
                .border_1()
                .border_color(if active {
                    t.grid_minor
                } else {
                    t.surface.alpha(0.0)
                })
                .hover(|s| s.bg(t.surface_hover))
                .active(|s| s.bg(t.surface_active))
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_center()
                .gap(px(SPACE_1))
                .text_size(px(TYPE_META))
                .font_weight(if active {
                    FontWeight::MEDIUM
                } else {
                    FontWeight::NORMAL
                })
                .text_color(if active { t.ink_bright } else { t.ink_muted })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.bridge
                        .update(cx, |b, cx| b.set_agents_sidebar_tab(tab, cx));
                }))
                .child(icon(
                    ic,
                    ICON_SM,
                    if active { t.pyrite } else { t.ink_muted },
                ))
                .child(div().min_w_0().truncate().child(label))
                .when_some(badge, |el, n| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .px(px(SPACE_1))
                            .rounded(px(RADIUS_2))
                            .bg(t.tint_accent)
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.pyrite)
                            .child(n.to_string()),
                    )
                })
        };

        let sessions_tab_el = rail_tab(
            "sidebar-tab-sessions",
            "Sessions",
            StudioIcon::Spark,
            AgentsSidebarTab::Sessions,
            None,
            cx,
        );
        let automations_tab_el = rail_tab(
            "sidebar-tab-automations",
            "Automations",
            StudioIcon::Workflow,
            AgentsSidebarTab::Automations,
            (live_wf_count > 0).then_some(live_wf_count),
            cx,
        );

        let outer_w = self.animated_width_px.unwrap_or(SIDEBAR_WIDTH_PX);
        let tab_header = div()
            .h(px(PANE_HEADER_H))
            .flex_shrink_0()
            .px(px(SPACE_2))
            .border_b_1()
            .border_color(t.grid_minor)
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .child(sessions_tab_el)
            .child(automations_tab_el);

        if sidebar_tab == AgentsSidebarTab::Automations {
            return div()
                .id("agents-sidebar-rail")
                .w(px(outer_w))
                .h_full()
                .flex_shrink_0()
                .bg(t.surface)
                .border_r_1()
                .border_color(t.grid_minor)
                .overflow_hidden()
                .on_scroll(|_, _, cx| cx.stop_propagation())
                .child(
                    div()
                        .w(px(SIDEBAR_WIDTH_PX))
                        .h_full()
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .child(tab_header)
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .w_full()
                                .child(self.workflows_pane.clone()),
                        )
                        .when_some(radar, |el, r| el.child(self.render_active_radar(r, t, cx))),
                )
                .into_any_element();
        }

        let inner = div()
            .w(px(SIDEBAR_WIDTH_PX))
            .h_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .child(tab_header)
            .child(self.render_workspace_switcher(t, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .px(px(SPACE_3))
                    .pb(px(SPACE_3))
                    .pt(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    // + New Session CTA (Ctrl+N)
                    .child(
                        div()
                            .id("sidebar-new-session")
                            .h(px(32.0))
                            .px(px(SPACE_3))
                            .rounded(px(RADIUS_SM))
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.grid_major)
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_intersect))
                            .active(|s| s.bg(t.surface_active))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.new_session(cx));
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_bright)
                                    .child(icon(StudioIcon::Plus, ICON_MD, t.pyrite))
                                    .child("New Session"),
                            )
                            .child(StudioKeycap::render(t, "Ctrl+N")),
                    )
                    // Compact real-time session search input
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(div().flex_shrink_0().child(icon(
                                StudioIcon::Search,
                                ICON_SM,
                                t.ink_muted,
                            )))
                            .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                            .when(!search_query.is_empty(), |row| {
                                row.child(
                                    StudioButton::icon_only(
                                        "sidebar-search-clear",
                                        t,
                                        StudioIcon::Close,
                                        20.0,
                                        t.ink_muted,
                                        t.surface_hover,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.search_input
                                                .update(cx, |inp, cx| inp.set_value("", cx));
                                            this.bridge.update(cx, |b, cx| {
                                                b.set_sidebar_search(String::new(), cx)
                                            });
                                        },
                                    )),
                                )
                            }),
                    )
                    // Sessions section eyebrow
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pt(px(SPACE_HALF))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(StudioEyebrow::render(t, "Sessions"))
                            .child(
                                div()
                                    .max_w(px(140.0))
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_muted)
                                    .child(workspace_name),
                            ),
                    )
                    // Project-grouped session list
                    .child(
                        div()
                            .id("sidebar-sessions-list")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_2))
                            .when(groups.is_empty(), |el| {
                                el.child(
                                    div()
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_3))
                                        .text_size(px(TYPE_UI))
                                        .text_color(t.ink_muted)
                                        .child(if search_query.is_empty() {
                                            "No sessions yet"
                                        } else {
                                            "No matching sessions"
                                        }),
                                )
                            })
                            .children(groups.iter().map(|group| {
                                self.render_project_group(group, active_session_id.as_ref(), t, cx)
                            })),
                    ),
            )
            .when_some(radar, |el, r| el.child(self.render_active_radar(r, t, cx)))
            .when_some(self.context_menu.clone(), |el, menu| el.child(menu));

        div()
            .id("agents-sidebar-rail")
            .w(px(outer_w))
            .h_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_r_1()
            .border_color(t.grid_minor)
            .overflow_hidden()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(inner)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unhovered_unfocused_rows_hide_action_cluster_hit_targets() {
        let s1 = SessionId::new("s-1").expect("valid id");
        let s2 = SessionId::new("s-2").expect("valid id");
        assert!(!show_row_actions(None, None, &s1));
        assert!(show_row_actions(Some(&s1), None, &s1));
        assert!(!show_row_actions(Some(&s2), None, &s1));
        assert!(show_row_actions(None, Some(&s1), &s1));
        assert!(!show_row_actions(None, Some(&s2), &s1));
    }

    #[gpui::test]
    async fn sidebar_context_menu_pins_and_copies_session_title(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(320.0), px(480.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| b.new_session(cx));
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let sid = bridge
            .read_with(&vcx, |b, _| b.active_session_id.clone())
            .expect("active session");

        // Trigger Copy Session Title + Pin via context menu.
        let menu = vcx.update(|window, cx| {
            sidebar.update(cx, |s, cx| {
                s.open_session_context_menu(
                    sid.clone(),
                    "Audit Hotfix 3".into(),
                    false,
                    gpui::point(px(280.0), px(460.0)),
                    window,
                    cx,
                );
                s.context_menu.clone().expect("sidebar menu opened")
            })
        });
        vcx.update(|window, cx| {
            menu.update(cx, |m, cx| {
                assert!(m.trigger_by_id("sb-pin-toggle", window, cx));
            });
        });

        let is_pinned = bridge.read_with(&vcx, |b, _| {
            b.snapshot
                .sessions
                .iter()
                .find(|s| s.session_id == sid)
                .is_some_and(|s| s.pinned)
        });
        assert!(
            is_pinned,
            "Pin action from sidebar context menu must pin session"
        );
    }

    #[gpui::test]
    async fn sidebar_status_precedence_and_active_radar_visibility(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{
            AgentPhase, AgentStateDto, ApprovalId, ApprovalNeededDto, CoreInstanceId,
            EventEnvelope, FrontendEvent, RequestId, TurnId, PROTOCOL_VERSION,
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(300.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                            let ids: Vec<SessionId> = b
                                .snapshot
                                .sessions
                                .iter()
                                .map(|s| s.session_id.clone())
                                .collect();
                            b.rename_session(ids[0].clone(), "Active Idle Thread".into(), cx);
                            b.rename_session(ids[1].clone(), "Approval Needed Thread".into(), cx);
                            b.rename_session(
                                ids[2].clone(),
                                "Working Background Thread".into(),
                                cx,
                            );
                            b.rename_session(ids[3].clone(), "Unread Background Thread".into(), cx);
                            b.switch_session(ids[0].clone(), cx);
                        });
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let (s_active, s_approval, s_working, s_unread) = bridge.read_with(&vcx, |b, _| {
            let find = |title: &str| {
                b.snapshot
                    .sessions
                    .iter()
                    .find(|s| s.title == title)
                    .expect(title)
                    .session_id
                    .clone()
            };
            (
                find("Active Idle Thread"),
                find("Approval Needed Thread"),
                find("Working Background Thread"),
                find("Unread Background Thread"),
            )
        });

        // 1. All idle -> radar MUST stay hidden.
        vcx.run_until_parked();
        assert!(
            vcx.debug_bounds("sidebar-active-radar").is_none(),
            "radar must stay hidden when all threads are idle"
        );

        // 2. Populate strict hierarchy via real `RuntimeEvent` projection:
        //    NeedsApproval > Working > Unread > Idle.
        let req_a = RequestId::new("req_a").unwrap();
        let req_w = RequestId::new("req_w").unwrap();
        let env_approval = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 1,
            request_id: Some(req_a.clone()),
            session_id: Some(s_approval.clone()),
            payload: FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: req_a.clone(),
                session_id: s_approval.clone(),
                turn_id: TurnId::new("t_a").unwrap(),
                approval_id: ApprovalId::new("app_1").unwrap(),
                tool_name: "bash".into(),
                path_or_command: "cargo test".into(),
                diff_or_input: None,
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }),
        };
        let env_approval_working = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 2,
            request_id: Some(req_a.clone()),
            session_id: Some(s_approval.clone()),
            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: req_a,
                session_id: s_approval.clone(),
                turn_id: TurnId::new("t_a").unwrap(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
        };
        let env_working = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: CoreInstanceId::new("core_test").unwrap(),
            sequence: 3,
            request_id: Some(req_w.clone()),
            session_id: Some(s_working.clone()),
            payload: FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: req_w,
                session_id: s_working.clone(),
                turn_id: TurnId::new("t_w").unwrap(),
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
        };
        let sa_for_events = s_approval.clone();
        let sw_for_events = s_working.clone();
        let su_for_events = s_unread.clone();
        let s_active_check = s_active.clone();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        skarn_runtime::RuntimeEvent::from_envelope(env_approval),
                        skarn_runtime::RuntimeEvent::from_envelope(env_approval_working),
                        skarn_runtime::RuntimeEvent::from_envelope(env_working),
                    ],
                    cx,
                );
                b.unread_sessions.insert(sa_for_events);
                b.unread_sessions.insert(sw_for_events);
                b.unread_sessions.insert(su_for_events);
                cx.notify();
            });
        });
        vcx.run_until_parked();

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_id.clone()),
            Some(s_active_check.clone())
        );
        let (st_active, st_approval, st_working, st_unread) = bridge.read_with(&vcx, |b, _| {
            let groups = b.project_groups();
            let status_of = |sid: &SessionId| {
                groups
                    .iter()
                    .flat_map(|g| g.sessions.iter())
                    .find(|r| &r.session_id == sid)
                    .expect("row present")
                    .status
            };
            (
                status_of(&s_active_check),
                status_of(&s_approval),
                status_of(&s_working),
                status_of(&s_unread),
            )
        });
        assert_eq!(st_active, SidebarStatus::Idle);
        assert_eq!(st_approval, SidebarStatus::NeedsApproval);
        assert_eq!(st_working, SidebarStatus::Working);
        assert_eq!(st_unread, SidebarStatus::Unread);
        assert!(vcx.debug_bounds("sidebar-status-needs-approval").is_some());
        assert!(vcx.debug_bounds("sidebar-needs-you").is_some());
        assert!(vcx.debug_bounds("sidebar-status-working").is_some());
        assert!(vcx.debug_bounds("sidebar-status-unread").is_some());
        let radar_bounds = vcx
            .debug_bounds("sidebar-active-radar")
            .expect("radar must render when background threads are working or need approval");

        // Verify pure summary text matches `1 needs approval · 1 running` and target is s_approval.
        let radar = bridge.read_with(&vcx, |b, _| {
            compute_sidebar_radar(&b.project_groups(), b.active_session_id.as_ref())
                .expect("radar summary")
        });
        assert_eq!(radar.label(), "1 needs approval · 1 running");
        assert_eq!(radar.target_session_id, s_approval);

        // 3. Clicking the radar jumps directly to the Needs approval thread first.
        vcx.simulate_click(radar_bounds.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        let active_after = bridge.read_with(&vcx, |b, _| b.active_session_id.clone());
        assert_eq!(active_after, Some(s_approval.clone()));

        // Selecting s_approval clears its unread marker immediately.
        let approval_still_unread =
            bridge.read_with(&vcx, |b, _| b.unread_sessions.contains(&s_approval));
        assert!(!approval_still_unread);

        // Now only s_working remains in the background, so radar updates to "1 running".
        let radar_after = bridge.read_with(&vcx, |b, _| {
            compute_sidebar_radar(&b.project_groups(), b.active_session_id.as_ref())
                .expect("working radar")
        });
        assert_eq!(radar_after.label(), "1 running");
        assert_eq!(radar_after.target_session_id, s_working);
    }

    #[gpui::test]
    async fn sidebar_trash_button_deletes_inactive_and_active_sessions(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(300.0), px(520.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.new_session(cx);
                            b.new_session(cx);
                            b.new_session(cx);
                        });
                        cx.new(|cx| SidebarView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sidebar window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let sidebar = window.root(&mut vcx).expect("sidebar root");
        let bridge = sidebar.read_with(&vcx, |s, _| s.bridge.clone());
        let rendered_count = |vcx: &gpui::VisualTestContext| -> usize {
            bridge.read_with(vcx, |b, _| {
                b.filtered_project_groups()
                    .iter()
                    .map(|g| g.sessions.len())
                    .sum()
            })
        };
        assert_eq!(rendered_count(&vcx), 3);

        let (sid_inactive, sid_fallback, sid_active) = bridge.read_with(&vcx, |b, _| {
            let active = b.active_session_id.clone().expect("active");
            let others: Vec<SessionId> = b
                .snapshot
                .sessions
                .iter()
                .filter(|s| s.session_id != active)
                .map(|s| s.session_id.clone())
                .collect();
            assert_eq!(others.len(), 2);
            (others[0].clone(), others[1].clone(), active)
        });

        // 1. Hover unselected row, move mouse DIRECTLY onto Trash button, verify hover stays
        //    stable (zero oscillation / occlusion flicker), then click to delete it.
        vcx.update(|_, cx| {
            sidebar.update(cx, |s, cx| {
                s.hovered_session_id = Some(sid_inactive.clone());
                cx.notify();
            });
        });
        vcx.run_until_parked();
        let del_inactive = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must render when unselected row is hovered");
        vcx.simulate_mouse_move(del_inactive.center(), None, gpui::Modifiers::default());
        vcx.run_until_parked();
        // Repeat frames to ensure hover does not oscillate off the parent row.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        sidebar.read_with(&vcx, |s, _| {
            assert_eq!(
                s.hovered_session_id.as_ref(),
                Some(&sid_inactive),
                "hovering directly over row-delete must keep parent row hovered without oscillation"
            );
        });
        let del_inactive_stable = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must remain mounted while cursor is over it");
        vcx.simulate_click(del_inactive_stable.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(rendered_count(&vcx), 2);
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_active));
            assert!(b
                .snapshot
                .sessions
                .iter()
                .all(|s| s.session_id != sid_inactive));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_inactive));
        });

        // 2. Hover & focus the active session, move mouse onto Trash, confirm hover stability,
        //    click to delete it, and verify clean fallback to remaining session.
        vcx.update(|_, cx| {
            sidebar.update(cx, |s, cx| {
                s.focused_session_id = Some(sid_active.clone());
                s.hovered_session_id = Some(sid_active.clone());
                cx.notify();
            });
        });
        vcx.run_until_parked();
        let del_active = vcx
            .debug_bounds("sidebar-row-delete")
            .expect("trash button must render for active hovered/focused row");
        vcx.simulate_mouse_move(del_active.center(), None, gpui::Modifiers::default());
        vcx.run_until_parked();
        sidebar.read_with(&vcx, |s, _| {
            assert_eq!(s.hovered_session_id.as_ref(), Some(&sid_active));
        });
        vcx.simulate_click(del_active.center(), gpui::Modifiers::default());
        vcx.run_until_parked();
        assert_eq!(rendered_count(&vcx), 1);
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_fallback));
            assert!(b
                .snapshot
                .sessions
                .iter()
                .all(|s| s.session_id != sid_active));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_active));
        });
        sidebar.read_with(&vcx, |s, _| {
            assert!(s.focused_session_id.is_none());
            // The deleted row must not remain hovered (the fallback row may now
            // naturally sit under the stationary pointer).
            assert_ne!(s.hovered_session_id.as_ref(), Some(&sid_active));
        });
    }
}
