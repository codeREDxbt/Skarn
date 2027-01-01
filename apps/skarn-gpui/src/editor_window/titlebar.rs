use gpui::{div, prelude::*, px, Context, FontWeight, Window, WindowControlArea};

use super::EditorWindow;
use crate::open_or_focus_agents_window;
use crate::runtime_bridge::{BottomDockTab, EditorTabKind, SettingsTab};
use crate::theme::{
    StudioTheme, FONT_MONO, SPACE_2, SPACE_3, SPACE_HALF, TITLEBAR_HEIGHT_PX, TYPE_UI,
};
use crate::ui::{icon, ButtonVariant, StudioButton, StudioIcon, ICON_LG};

impl EditorWindow {
    pub(super) fn render_titlebar(
        &mut self,
        t: StudioTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            ws_name,
            active_label,
            left_open,
            right_open,
            bottom_open,
            browser_open,
            settings_open,
        ) = self.bridge.read_with(cx, |b, _| {
            let label = if b.live_browser_open {
                "Live Browser".to_string()
            } else {
                match &b.active_tab {
                    Some(EditorTabKind::File(id)) => b
                        .buffer_by_id(id)
                        .map(|buf| buf.path.as_str().to_string())
                        .unwrap_or_else(|| b.workspace_display_name()),
                    Some(EditorTabKind::Diff { path, staged }) => {
                        let side = if *staged { "staged" } else { "working" };
                        format!("{} ({side})", path.as_str())
                    }
                    Some(EditorTabKind::Binary { path, .. }) => path.as_str().to_string(),
                    None => b.workspace_display_name(),
                }
            };
            (
                b.workspace_display_name(),
                label,
                b.editor_left_sidebar_open,
                b.editor_right_dock_open,
                b.bottom_dock_open,
                b.live_browser_open,
                b.settings_open,
            )
        });
        let maximized = window.is_maximized();
        let bridge_for_agents = self.bridge.clone();

        div()
            .id("editor-titlebar")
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
            // Zone 1: Brand + left sidebar toggle + workspace pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .id("editor-brand-drag")
                            .window_control_area(WindowControlArea::Drag)
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Emblem, ICON_LG, t.pyrite)),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-left-toggle",
                            t,
                            StudioIcon::Sidebar,
                            28.0,
                            if left_open {
                                t.ink_bright
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if left_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if left_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_editor_left_sidebar(cx));
                        })),
                    )
                    .child(
                        div()
                            .max_w(px(180.0))
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .text_color(t.ink_secondary)
                            .child(ws_name),
                    ),
            )
            // Zone 2: Center active file / diff label + drag region
            .child(
                div()
                    .id("editor-center-drag")
                    .window_control_area(WindowControlArea::Drag)
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(SPACE_3))
                    .child(
                        div()
                            .max_w(px(440.0))
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_bright)
                            .child(active_label),
                    ),
            )
            // Zone 3: Quick Open + Agents peer button + Agent dock toggle + Settings + caption controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(
                        StudioButton::new(
                            "editor-quick-open-btn",
                            "Quick Open",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Search),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .tooltip(crate::ui::studio_tooltip(t, "Quick Open (Ctrl+P)"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
                            if this.bridge.read(cx).quick_open_visible {
                                this.quick_open
                                    .update(cx, |q, cx| q.focus_input(window, cx));
                            }
                        })),
                    )
                    // Borderless ghost toggle for on-demand lazy Live Browser
                    .child(
                        StudioButton::new(
                            "editor-live-browser-toggle",
                            "Live Browser",
                            t,
                            ButtonVariant::Ghost,
                            Some(StudioIcon::Globe),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .bg(if browser_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_color(if browser_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .text_color(if browser_open {
                            t.ink_bright
                        } else {
                            t.ink_secondary
                        })
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_live_browser(cx));
                        })),
                    )
                    // Terminal / Process bottom dock toggle (Ctrl+J / Ctrl+`)
                    .child(
                        StudioButton::icon_only(
                            "editor-bottom-dock-toggle",
                            t,
                            StudioIcon::Terminal,
                            28.0,
                            if bottom_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if bottom_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if bottom_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .tooltip(crate::ui::studio_tooltip(t, "Toggle bottom dock (Ctrl+J)"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.bridge.update(cx, |b, cx| b.toggle_bottom_dock(cx));
                            if this.bridge.read(cx).bottom_dock_open
                                && this.bridge.read(cx).bottom_dock_tab == BottomDockTab::Terminal
                            {
                                this.terminal_pane.update(cx, |t, cx| t.focus(window, cx));
                            }
                        })),
                    )
                    // Single hairline-bordered peer button returning to Standalone Agents window
                    .child(
                        StudioButton::new(
                            "editor-open-agents-peer-btn",
                            "Agents",
                            t,
                            ButtonVariant::Hairline,
                            Some(StudioIcon::Spark),
                            false,
                        )
                        .h(px(28.0))
                        .px(px(SPACE_2))
                        .on_click(move |_, _, cx| {
                            open_or_focus_agents_window(bridge_for_agents.clone(), cx);
                        }),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-right-dock-toggle",
                            t,
                            StudioIcon::PanelRight,
                            28.0,
                            if right_open {
                                t.pyrite
                            } else {
                                t.ink_secondary
                            },
                            t.surface_hover,
                        )
                        .bg(if right_open {
                            t.elevated
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .border_1()
                        .border_color(if right_open {
                            t.grid_minor
                        } else {
                            t.surface.alpha(0.0)
                        })
                        .tooltip(crate::ui::studio_tooltip(t, "Toggle Agent dock"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.toggle_editor_right_dock(cx));
                        })),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-settings-btn",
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
                        .tooltip(crate::ui::studio_tooltip(t, "Settings (Ctrl+,)"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                if b.settings_open {
                                    b.close_settings(cx);
                                } else {
                                    b.open_settings(SettingsTab::Providers, cx);
                                }
                            });
                        })),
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
                            "editor-win-min",
                            t,
                            StudioIcon::Minimize,
                            28.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Minimize"))
                        .window_control_area(WindowControlArea::Min)
                        .on_click(|_, window, _| window.minimize_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-win-max",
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
                        .tooltip(crate::ui::studio_tooltip(
                            t,
                            if maximized { "Restore" } else { "Maximize" },
                        ))
                        .window_control_area(WindowControlArea::Max)
                        .on_click(|_, window, _| window.zoom_window()),
                    )
                    .child(
                        StudioButton::icon_only(
                            "editor-win-close",
                            t,
                            StudioIcon::Close,
                            28.0,
                            t.ink_secondary,
                            t.err_well,
                        )
                        .tooltip(crate::ui::studio_tooltip(t, "Close editor window"))
                        .window_control_area(WindowControlArea::Close)
                        .on_click(|_, window, cx| {
                            crate::clear_editor_window_handle(cx);
                            window.remove_window();
                        }),
                    ),
            )
    }
}
