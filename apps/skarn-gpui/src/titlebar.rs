//! Studio v3 frameless 40px 3-zone custom Windows titlebar.
//!
//! Left zone: monochrome Skarn SVG emblem + sidebar toggle (`Ctrl+B`).
//! Center zone: borderless single-line active session title + matte drag region.
//! Right zone: transcript view mode switcher (`Ctrl+O`), Settings gear (`Ctrl+,`),
//! and clean Windows caption controls (`Min` / `Max` / `Close`).

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    div, prelude::*, px, Anchor, Bounds, Context, Entity, FontWeight, Pixels, Render, Window,
    WindowControlArea,
};

use crate::inspector_pane::{render_overview_hub_body, OverviewSnapshot};
use crate::open_or_focus_editor_window;
use crate::runtime_bridge::{InspectorTab, RuntimeBridge, SettingsTab, TranscriptViewMode};
use crate::theme::{
    tabular_nums, StudioTheme, CONTROL_H_MD, CONTROL_H_XS, RADIUS_PILL, RADIUS_SM, SPACE_1,
    SPACE_2, SPACE_3, SPACE_HALF, TITLEBAR_HEIGHT_PX, TYPE_COMPACT, TYPE_META, TYPE_UI,
};
use crate::ui::{
    icon, spinner_icon, studio_tooltip, ButtonVariant, StudioButton, StudioIcon, StudioKeycap,
    StudioPopover, ICON_LG, ICON_MD, ICON_SM,
};
use crate::updates::UpdateStatus;

pub struct TitlebarView {
    bridge: Entity<RuntimeBridge>,
    view_menu_open: bool,
    view_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    overview_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    last_observer_key: u64,
}

impl TitlebarView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let initial_observer_key = bridge.read(cx).titlebar_observer_key();
        cx.observe(&bridge, |this, b, cx| {
            let key = b.read(cx).titlebar_observer_key();
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            view_menu_open: false,
            view_trigger_bounds: Rc::new(Cell::new(None)),
            overview_trigger_bounds: Rc::new(Cell::new(None)),
            last_observer_key: initial_observer_key,
        }
    }

    pub fn close_view_menu(&mut self, cx: &mut Context<Self>) -> bool {
        if self.view_menu_open {
            self.view_menu_open = false;
            cx.notify();
            true
        } else {
            false
        }
    }

    fn render_overview_control(
        &mut self,
        inspector_open: bool,
        overview_open: bool,
        running_subagents: usize,
        changed_count: usize,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reduce_motion = cx.reduce_motion();
        let insp_fg = if inspector_open || overview_open {
            t.ink_bright
        } else if running_subagents > 0 {
            t.pyrite
        } else {
            t.ink_secondary
        };
        let insp_icon = if running_subagents > 0 {
            spinner_icon(
                "titlebar-agents-spinner",
                ICON_MD,
                insp_fg,
                true,
                reduce_motion,
            )
        } else {
            icon(StudioIcon::PanelRight, ICON_MD, insp_fg).into_any_element()
        };
        let insp_label = if changed_count > 0 {
            format!("Overview ({changed_count})")
        } else {
            "Overview".to_string()
        };
        let trigger = StudioButton::new_with_icon_element(
            "titlebar-inspector-toggle",
            insp_label,
            t,
            ButtonVariant::Ghost,
            insp_icon,
            false,
        )
        .debug_selector(|| "titlebar-inspector-toggle".to_string())
        .tooltip(studio_tooltip(
            t,
            if inspector_open {
                "Close sidebar (Ctrl+Shift+I)".to_string()
            } else if running_subagents > 0 {
                format!(
                    "Overview — {running_subagents} subagent{} running (Ctrl+Shift+I)",
                    if running_subagents == 1 { "" } else { "s" }
                )
            } else {
                "Overview (Ctrl+Shift+I)".to_string()
            },
        ))
        .font_features(tabular_nums())
        .h(px(CONTROL_H_MD))
        .px(px(SPACE_2))
        .bg(if inspector_open || overview_open {
            t.elevated
        } else {
            t.surface.alpha(0.0)
        })
        .border_color(if inspector_open || overview_open {
            t.grid_major
        } else {
            t.surface.alpha(0.0)
        })
        .text_color(insp_fg)
        .when(running_subagents > 0, |btn| {
            btn.child(
                div()
                    .flex_shrink_0()
                    .px(px(SPACE_1))
                    .rounded(px(RADIUS_PILL))
                    .bg(t.tint_accent)
                    .font_features(tabular_nums())
                    .text_size(px(TYPE_META))
                    .text_color(t.pyrite)
                    .child(running_subagents.to_string()),
            )
        })
        .on_click(cx.listener(|this, _, _, cx| {
            this.view_menu_open = false;
            this.bridge
                .update(cx, |b, cx| b.toggle_overview_popover(cx));
        }))
        .into_any_element();

        let body = (overview_open && !inspector_open).then(|| {
            let snap = self
                .bridge
                .read_with(cx, |b, _| OverviewSnapshot::capture(b));
            let bridge_for_dock = self.bridge.clone();
            let bridge_for_body = self.bridge.clone();
            let header = div()
                .w_full()
                .min_w_0()
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .mb(px(SPACE_HALF))
                .border_b_1()
                .border_color(t.grid_minor)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(TYPE_UI))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_bright)
                        .child("Overview"),
                )
                .child(
                    StudioButton::icon_only(
                        "overview-popover-dock-btn",
                        t,
                        StudioIcon::PanelRight,
                        CONTROL_H_XS,
                        t.ink_secondary,
                        t.surface_hover,
                    )
                    .debug_selector(|| "overview-popover-dock-btn".to_string())
                    .tooltip(studio_tooltip(t, "Dock sidebar"))
                    .on_click(move |_, _, cx| {
                        bridge_for_dock.update(cx, |b, cx| b.dock_inspector_overview(cx));
                    }),
                );

            let content = render_overview_hub_body(
                "overview-popover",
                &snap,
                5,
                t,
                reduce_motion,
                bridge_for_body,
                None,
            );

            div()
                .id("overview-popover-body")
                .debug_selector(|| "overview-popover-body".to_string())
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .child(header)
                .child(content)
                .into_any_element()
        });

        let bridge_for_dismiss = self.bridge.clone();
        StudioPopover::render_anchored_trigger(
            "titlebar-overview-root",
            "overview-popover",
            t,
            Anchor::TopRight,
            4.0,
            292.0,
            overview_open && !inspector_open,
            reduce_motion,
            trigger,
            self.overview_trigger_bounds.clone(),
            None,
            body,
            move |_, cx| {
                bridge_for_dismiss.update(cx, |b, cx| {
                    let _ = b.close_overview_popover(cx);
                });
            },
        )
    }

    fn render_view_mode_switcher(
        &mut self,
        active_mode: TranscriptViewMode,
        t: StudioTheme,
        reduce_motion: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open = self.view_menu_open;
        let trigger = div()
            .id("titlebar-view-mode-trigger")
            .h(px(CONTROL_H_MD))
            .max_w_full()
            .min_w_0()
            .px(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(if open { t.pyrite } else { t.grid_minor })
            .bg(if open { t.surface_3 } else { t.elevated })
            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
            .active(|s| s.bg(t.surface_active))
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(SPACE_1))
            .text_size(px(TYPE_UI))
            .text_color(t.ink_primary)
            .on_click(cx.listener(|this, _, _, cx| {
                this.view_menu_open = !this.view_menu_open;
                if this.view_menu_open {
                    this.bridge.update(cx, |b, cx| {
                        let _ = b.close_overview_popover(cx);
                    });
                }
                cx.notify();
            }))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(format!("View: {}", active_mode.label())),
            )
            .child(icon(
                if open {
                    StudioIcon::ChevronUp
                } else {
                    StudioIcon::ChevronDown
                },
                ICON_SM,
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
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_muted)
                        .child("Transcript view")
                        .child(StudioKeycap::render(t, "Ctrl+O")),
                )
                .children(TranscriptViewMode::ALL.into_iter().map(|mode| {
                    let selected = mode == active_mode;
                    div()
                        .id(("view-mode-opt", mode as usize))
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(if selected {
                            t.surface_active
                        } else {
                            t.surface_floating
                        })
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(TYPE_UI))
                        .text_color(if selected {
                            t.ink_bright
                        } else {
                            t.ink_primary
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.set_view_mode(mode, cx);
                            });
                            this.view_menu_open = false;
                            cx.notify();
                        }))
                        .child(mode.label())
                        .when(selected, |row| {
                            row.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                        })
                }))
                .into_any_element()
        });

        let weak_self = cx.entity().downgrade();
        StudioPopover::render_anchored_trigger(
            "titlebar-view-mode-root",
            "titlebar-view-mode-popover",
            t,
            Anchor::TopRight,
            4.0,
            196.0,
            open,
            reduce_motion,
            trigger,
            self.view_trigger_bounds.clone(),
            None,
            body,
            move |_, cx| {
                let _ = weak_self.update(cx, |this, cx| {
                    this.close_view_menu(cx);
                });
            },
        )
    }
}

impl Render for TitlebarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Titlebar);
        let (
            t,
            title,
            sidebar_open,
            view_mode,
            settings_open,
            inspector_open,
            overview_open,
            terminal_open,
            running_subagents,
            changed_count,
            has_pending_update,
        ) = self.bridge.read_with(cx, |b, _| {
            let pending_upd = matches!(
                &b.update_status,
                UpdateStatus::UpdateAvailable(info) if info.newer
            ) || matches!(
                &b.update_status,
                UpdateStatus::RestartRequired { .. } | UpdateStatus::ManualInstall { .. }
            );
            (
                b.theme(),
                b.active_session_title(),
                b.sidebar_open,
                b.view_mode,
                b.settings_open,
                b.inspector_open,
                b.overview_popover_open,
                b.inspector_open
                    && !b.inspector_overview_mode
                    && b.inspector_tab == InspectorTab::Terminal,
                b.running_subagents_count(),
                b.git_entries.len(),
                pending_upd,
            )
        });
        let reduce_motion = cx.reduce_motion();
        let maximized = window.is_maximized();
        let bridge_for_editor = self.bridge.clone();

        div()
            .id("studio-titlebar")
            .h(px(TITLEBAR_HEIGHT_PX))
            .w_full()
            .flex_shrink_0()
            .bg(t.surface)
            .border_b_1()
            .border_color(t.grid_minor)
            .px(px(SPACE_2))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            // Zone 1: Left identity + sidebar toggle
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("titlebar-brand-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Emblem, ICON_LG, t.pyrite)),
                    )
                    .child(
                        StudioButton::icon_only(
                            "titlebar-sidebar-toggle",
                            t,
                            StudioIcon::Sidebar,
                            28.0,
                            if sidebar_open {
                                t.ink_bright
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Toggle sidebar (Ctrl+B)"))
                        .bg(if sidebar_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if sidebar_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_sidebar(cx));
                        })),
                    ),
            )
            // Zone 2: Center borderless single-line active session title + drag space
            .child(
                div()
                    .id("titlebar-center-drag")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SPACE_3))
                    .child(
                        div()
                            .w_full()
                            .max_w(px(460.0))
                            .min_w_0()
                            .text_center()
                            .truncate()
                            .text_size(px(TYPE_COMPACT))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(title),
                    ),
            )
            // Zone 3: Changes toggle + Open Editor peer button + View mode switcher + Settings + native window controls
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        StudioButton::icon_only(
                            "titlebar-terminal-toggle",
                            t,
                            StudioIcon::Terminal,
                            28.0,
                            if terminal_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Toggle terminal (Ctrl+`)"))
                        .bg(if terminal_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if terminal_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_inspector_terminal(cx));
                        })),
                    )
                    .child(self.render_overview_control(
                        inspector_open,
                        overview_open,
                        running_subagents,
                        changed_count,
                        t,
                        cx,
                    ))
                    // Single hairline-bordered peer button opening/focusing EditorWindow in the same process
                    .child(
                        StudioButton::new(
                            "titlebar-open-editor-btn",
                            "Open Editor",
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Code),
                            false,
                        )
                        .h(px(CONTROL_H_MD))
                        .px(px(SPACE_2))
                        .on_click(move |_, _, cx| {
                            open_or_focus_editor_window(bridge_for_editor.clone(), cx);
                        }),
                    )
                    .child(self.render_view_mode_switcher(view_mode, t, reduce_motion, cx))
                    .child(
                        div()
                            .relative()
                            .child(
                                StudioButton::icon_only(
                                    "titlebar-settings-btn",
                                    t,
                                    StudioIcon::Settings,
                                    28.0,
                                    if settings_open {
                                        t.pyrite
                                    } else {
                                        t.ink_secondary
                                    },
                                    t.surface_hover,
                                )
                                .tooltip(studio_tooltip(
                                    t,
                                    if has_pending_update {
                                        "Settings — update available (Ctrl+,)"
                                    } else {
                                        "Settings (Ctrl+,)"
                                    },
                                ))
                                .bg(if settings_open {
                                    t.elevated
                                } else {
                                    t.surface.alpha(0.0)
                                })
                                .border_1()
                                .border_color(if settings_open {
                                    t.pyrite
                                } else {
                                    t.surface.alpha(0.0)
                                })
                                .on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            if b.settings_open {
                                                b.close_settings(cx);
                                            } else if matches!(
                                                &b.update_status,
                                                UpdateStatus::UpdateAvailable(info) if info.newer
                                            ) || matches!(
                                                &b.update_status,
                                                UpdateStatus::RestartRequired { .. }
                                                    | UpdateStatus::ManualInstall { .. }
                                            ) {
                                                b.open_settings(SettingsTab::Updates, cx);
                                            } else {
                                                b.open_settings(SettingsTab::Providers, cx);
                                            }
                                        });
                                    },
                                )),
                            )
                            .when(has_pending_update, |wrap| {
                                wrap.child(
                                    div()
                                        .id("titlebar-update-badge")
                                        .absolute()
                                        .top(px(4.0))
                                        .right(px(4.0))
                                        .w(px(6.0))
                                        .h(px(6.0))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.pyrite),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w(px(1.0))
                            .h(px(16.0))
                            .mx(px(SPACE_HALF))
                            .bg(t.grid_major),
                    )
                    .child(
                        StudioButton::icon_only(
                            "win-ctrl-min",
                            t,
                            StudioIcon::Minimize,
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Minimize"))
                        .window_control_area(WindowControlArea::Min)
                        .on_click(|_, window, _| window.minimize_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "win-ctrl-max",
                            t,
                            if maximized {
                                StudioIcon::Restore
                            } else {
                                StudioIcon::Maximize
                            },
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(
                            t,
                            if maximized { "Restore" } else { "Maximize" },
                        ))
                        .window_control_area(WindowControlArea::Max)
                        .on_click(|_, window, _| window.zoom_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "win-ctrl-close",
                            t,
                            StudioIcon::Close,
                            28.0,
                            t.ink_secondary,
                            t.err_well,
                        )
                        .tooltip(studio_tooltip(t, "Close window"))
                        .window_control_area(WindowControlArea::Close)
                        .on_click(|_, window, cx| {
                            crate::clear_agents_window_handle(cx);
                            window.remove_window();
                        }),
                    ),
            )
    }
}
