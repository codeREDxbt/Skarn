use gpui::{canvas, div, prelude::*, px, App, Context, Entity, Task, Window};

use super::{EditorWindow, EDITOR_EMPTY_SUBTITLE};
use crate::diff_view::{flatten_file_diff, parse_unified_diff, render_diff_panel};
use crate::image_preview_window::open_image_preview_window;
use crate::media_preview::{
    drop_render_image, is_image_preview_path, is_pdf_path, load_decoded_image_from_path,
    render_binary_or_pdf_card, render_inline_image_surface, PdfWebViewHost, PREVIEW_MAX_EDGE_PX,
};
use crate::runtime_bridge::{format_file_size_bytes, EditorTabKind, RuntimeBridge};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_PILL, SPACE_1, SPACE_2, SPACE_3, TYPE_BADGE,
    TYPE_META,
};
use crate::ui::{
    context_menu::{open_file_externally, reveal_in_file_explorer},
    icon, ButtonVariant, StudioButton, StudioEmptyState, StudioIcon, ICON_SM,
};

impl EditorWindow {
    fn resolve_active_binary_abs(
        bridge: &Entity<RuntimeBridge>,
        rel_path: &str,
        cx: &App,
    ) -> Option<std::path::PathBuf> {
        let root = bridge.read(cx).workspace_root()?.to_string();
        let root_canon = std::fs::canonicalize(&root).ok()?;
        let target_canon = std::fs::canonicalize(root_canon.join(rel_path)).ok()?;
        (target_canon.starts_with(&root_canon) && target_canon.is_file()).then_some(target_canon)
    }

    fn drop_active_binary_image(&mut self, cx: &mut Context<Self>) {
        if let Some(old) = self.binary_image_data.take() {
            drop_render_image(old.render_image, cx);
        }
    }

    pub(super) fn sync_active_binary_media(&mut self, cx: &mut Context<Self>) {
        let (active_binary, open_binary_paths) = self.bridge.read_with(cx, |b, _| {
            let active = match &b.active_tab {
                Some(EditorTabKind::Binary { path, .. }) => Some(path.as_str().replace('\\', "/")),
                _ => None,
            };
            let open_set: std::collections::HashSet<String> = b
                .open_tabs
                .iter()
                .filter_map(|tab| match tab {
                    EditorTabKind::Binary { path, .. } => Some(path.as_str().replace('\\', "/")),
                    _ => None,
                })
                .collect();
            (active, open_set)
        });
        let evicted_closed = self
            .binary_image_cache
            .retain_and_take_evicted(|key| open_binary_paths.contains(key));
        for (_, old) in evicted_closed {
            drop_render_image(old.render_image, cx);
        }
        let Some(rel) = active_binary else {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            self.pdf_host = None;
            self.last_pdf_rect = None;
            self.pdf_init_error = None;
            return;
        };
        if is_pdf_path(&rel) {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            let abs = Self::resolve_active_binary_abs(&self.bridge, &rel, cx);
            if self.pdf_host.as_ref().map(|h| &h.abs_path) != abs.as_ref() {
                self.pdf_host = None;
                self.last_pdf_rect = None;
                self.pdf_init_error = None;
            }
            return;
        }
        self.pdf_host = None;
        self.last_pdf_rect = None;
        self.pdf_init_error = None;
        if !is_image_preview_path(&rel) {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = None;
            self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
            self._binary_image_task = Task::ready(());
            return;
        }
        let Some(abs) = Self::resolve_active_binary_abs(&self.bridge, &rel, cx) else {
            self.binary_image_path = None;
            self.drop_active_binary_image(cx);
            self.binary_image_error = Some("File is unavailable or outside workspace.".to_string());
            return;
        };
        if self.binary_image_path.as_ref() == Some(&abs) && self.binary_image_data.is_some() {
            return;
        }
        if let Some(cached) = self.binary_image_cache.get_touch(&rel).cloned() {
            self.binary_image_path = Some(abs);
            self.drop_active_binary_image(cx);
            self.binary_image_data = Some(cached);
            self.binary_image_error = None;
            return;
        }
        self.binary_image_path = Some(abs.clone());
        self.drop_active_binary_image(cx);
        self.binary_image_error = None;
        self.binary_image_gen = self.binary_image_gen.wrapping_add(1);
        let gen = self.binary_image_gen;
        let seed = format!("editor-img-{}", rel);
        let rel_for_cache = rel;
        let task = cx
            .background_executor()
            .spawn(async move { load_decoded_image_from_path(&abs, &seed, PREVIEW_MAX_EDGE_PX) });
        self._binary_image_task = cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |view, cx| {
                if view.binary_image_gen != gen {
                    if let Ok(stale) = outcome {
                        drop_render_image(stale.render_image, cx);
                    }
                    return;
                }
                match outcome {
                    Ok(data) => {
                        let evicted = view.binary_image_cache.insert(rel_for_cache, data.clone());
                        for (_, old) in evicted {
                            drop_render_image(old.render_image, cx);
                        }
                        view.drop_active_binary_image(cx);
                        view.binary_image_data = Some(data);
                        view.binary_image_error = None;
                    }
                    Err(err) => {
                        view.drop_active_binary_image(cx);
                        view.binary_image_error = Some(err);
                    }
                }
                cx.notify();
            });
        });
    }

    fn ensure_pdf_host_for_slot(
        &mut self,
        abs_path: &std::path::Path,
        slot: (f32, f32, f32, f32),
        window: &mut Window,
    ) {
        if self.pdf_init_error.is_some() {
            return;
        }
        if let Some(host) = &self.pdf_host {
            if host.abs_path == abs_path {
                let changed = self.last_pdf_rect.is_none_or(|prev| {
                    (slot.0 - prev.0).abs() >= 1.5
                        || (slot.1 - prev.1).abs() >= 1.5
                        || (slot.2 - prev.2).abs() >= 1.5
                        || (slot.3 - prev.3).abs() >= 1.5
                });
                if changed {
                    host.set_bounds(slot);
                    self.last_pdf_rect = Some(slot);
                }
                return;
            }
            self.pdf_host = None;
            self.last_pdf_rect = None;
        }
        match PdfWebViewHost::create(window, abs_path, slot) {
            Ok(host) => {
                self.last_pdf_rect = Some(slot);
                self.pdf_host = Some(host);
            }
            Err(err) => {
                self.pdf_init_error = Some(err);
            }
        }
    }

    pub(super) fn render_center_workbench(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (tabs, active_tab, diff_payload, live_browser_open, bottom_dock_open) =
            self.bridge.read_with(cx, |b, _| {
                let tabs: Vec<(EditorTabKind, String, bool, bool)> = b
                    .open_tabs
                    .iter()
                    .map(|tab| match tab {
                        EditorTabKind::File(id) => {
                            let buf = b.buffer_by_id(id);
                            let label = buf
                                .map(|bf| {
                                    let p = bf.path.as_str().replace('\\', "/");
                                    p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p)
                                })
                                .unwrap_or_else(|| "Untitled".to_string());
                            let dirty = buf.is_some_and(|bf| bf.dirty);
                            (tab.clone(), label, dirty, false)
                        }
                        EditorTabKind::Diff { path, staged } => {
                            let p = path.as_str().replace('\\', "/");
                            let name = p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p);
                            let suffix = if *staged { " · S" } else { " · Δ" };
                            (tab.clone(), format!("{name}{suffix}"), false, true)
                        }
                        EditorTabKind::Binary { path, .. } => {
                            let p = path.as_str().replace('\\', "/");
                            let name = p.rsplit_once('/').map(|(_, f)| f.to_string()).unwrap_or(p);
                            (tab.clone(), name, false, false)
                        }
                    })
                    .collect();
                let diff_payload = match &b.active_tab {
                    Some(EditorTabKind::Diff { path, staged }) => {
                        let rows = b
                            .diff_for(path.as_str(), *staged)
                            .map(|d| {
                                if !d.file_diff.is_empty() || d.file_diff.truncated {
                                    flatten_file_diff(&d.file_diff)
                                } else {
                                    parse_unified_diff(&d.fallback_unified)
                                }
                            })
                            .unwrap_or_default();
                        Some((path.as_str().to_string(), *staged, rows))
                    }
                    _ => None,
                };
                (
                    tabs,
                    b.active_tab.clone(),
                    diff_payload,
                    b.live_browser_open,
                    b.bottom_dock_open,
                )
            });

        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(t.well)
            .flex()
            .flex_col()
            .overflow_hidden()
            // Tab strip
            .when(!tabs.is_empty(), |col| {
                col.child(
                    div()
                        .id("editor-tab-strip")
                        .h(px(34.0))
                        .w_full()
                        .flex_shrink_0()
                        .bg(t.surface)
                        .border_b_1()
                        .border_color(t.grid_major)
                        .flex()
                        .items_center()
                        .overflow_x_scroll()
                        .children(tabs.into_iter().enumerate().map(
                            |(idx, (tab, label, dirty, is_diff))| {
                                let is_active = active_tab.as_ref() == Some(&tab);
                                let tab_select = tab.clone();
                                let tab_close = tab.clone();
                                div()
                                    .id(("editor-tab", idx))
                                    .relative()
                                    .h_full()
                                    .px(px(SPACE_3))
                                    .bg(if is_active { t.well } else { t.surface })
                                    .border_r_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| {
                                        s.bg(if is_active { t.well } else { t.surface_hover })
                                    })
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .flex_shrink_0()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.set_active_tab(tab_select.clone(), cx);
                                        });
                                        if matches!(tab_select, EditorTabKind::File(_)) {
                                            this.code_editor
                                                .update(cx, |ed, cx| ed.focus(window, cx));
                                        }
                                    }))
                                    .when(is_active, |el| {
                                        el.child(
                                            div()
                                                .absolute()
                                                .left_0()
                                                .right_0()
                                                .top_0()
                                                .h(px(2.0))
                                                .bg(t.pyrite),
                                        )
                                    })
                                    .child(icon(
                                        if is_diff {
                                            StudioIcon::Diff
                                        } else {
                                            StudioIcon::File
                                        },
                                        ICON_SM,
                                        if is_active { t.pyrite } else { t.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .max_w(px(220.0))
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(label),
                                    )
                                    .when(dirty, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .w(px(6.0))
                                                .h(px(6.0))
                                                .rounded(px(RADIUS_PILL))
                                                .bg(t.warn),
                                        )
                                    })
                                    .child(
                                        StudioButton::icon_only(
                                            ("editor-tab-close", idx),
                                            t,
                                            StudioIcon::Close,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Close tab (Ctrl+W)"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.close_tab(&tab_close, cx);
                                                });
                                            }),
                                        ),
                                    )
                            },
                        )),
                )
            })
            // Active editor / diff / lazy live browser / empty state
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(if live_browser_open {
                        self.live_browser.clone().into_any_element()
                    } else {
                        match active_tab {
                            Some(EditorTabKind::File(_)) => {
                                self.code_editor.clone().into_any_element()
                            }
                            Some(EditorTabKind::Diff { .. }) => {
                                if let Some((path, staged, rows)) = diff_payload {
                                    render_diff_panel(
                                        "editor-diff-view",
                                        &path,
                                        staged,
                                        rows,
                                        t,
                                        None,
                                    )
                                } else {
                                    StudioEmptyState::render(
                                        t,
                                        StudioIcon::Diff,
                                        "No diff loaded",
                                        "Select a modified file in Changes to inspect its diff.",
                                        None,
                                    )
                                    .into_any_element()
                                }
                            }
                            Some(EditorTabKind::Binary {
                                path,
                                size_bytes,
                                file_type,
                            }) => {
                                let p = path.as_str().replace('\\', "/");
                                let file_name = p
                                    .rsplit_once('/')
                                    .map(|(_, f)| f.to_string())
                                    .unwrap_or_else(|| p.clone());
                                let abs_path =
                                    Self::resolve_active_binary_abs(&self.bridge, &p, cx);
                                if is_image_preview_path(&p) {
                                    if let (Some(abs), Some(data)) =
                                        (abs_path.clone(), self.binary_image_data.clone())
                                    {
                                        let bridge_for_pop = self.bridge.clone();
                                        let pop_data = data.to_preview_data();
                                        render_inline_image_surface(
                                            "editor-binary",
                                            &data,
                                            abs,
                                            t,
                                            move |_, cx| {
                                                open_image_preview_window(
                                                    pop_data.clone(),
                                                    bridge_for_pop.clone(),
                                                    cx,
                                                );
                                            },
                                        )
                                    } else {
                                        let subtitle = self
                                            .binary_image_error
                                            .clone()
                                            .unwrap_or_else(|| "Loading image…".to_string());
                                        render_binary_or_pdf_card(
                                            "editor-binary-img-fallback",
                                            file_name,
                                            &file_type,
                                            size_bytes,
                                            abs_path,
                                            Some(subtitle),
                                            t,
                                        )
                                    }
                                } else if is_pdf_path(&p) {
                                    let show_pdf = self.bridge.read_with(cx, |b, _| {
                                        !b.live_browser_open
                                            && !b.settings_open
                                            && !b.command_palette_open
                                            && !b.quick_open_visible
                                    });
                                    let pdf_area = if show_pdf
                                        && cfg!(all(windows, not(test)))
                                        && self.pdf_init_error.is_none()
                                        && abs_path.is_some()
                                    {
                                        let abs_for_slot = abs_path.clone().expect("checked");
                                        let weak_self = cx.entity().downgrade();
                                        let slot_probe = canvas(
                                            move |bounds, window, cx| {
                                                let x = f32::from(bounds.origin.x);
                                                let y = f32::from(bounds.origin.y);
                                                let w = f32::from(bounds.size.width);
                                                let h = f32::from(bounds.size.height);
                                                if w > 40.0 && h > 40.0 {
                                                    let path = abs_for_slot.clone();
                                                    let _ = weak_self.update(cx, |this, _| {
                                                        this.ensure_pdf_host_for_slot(
                                                            &path,
                                                            (x, y, w, h),
                                                            window,
                                                        );
                                                    });
                                                }
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full();
                                        div()
                                            .id("editor-binary-pdf-host")
                                            .relative()
                                            .flex_1()
                                            .min_h_0()
                                            .w_full()
                                            .bg(t.well)
                                            .child(slot_probe)
                                            .into_any_element()
                                    } else {
                                        render_binary_or_pdf_card(
                                            "editor-binary-pdf",
                                            file_name.clone(),
                                            &file_type,
                                            size_bytes,
                                            abs_path.clone(),
                                            self.pdf_init_error.clone(),
                                            t,
                                        )
                                    };
                                    let footer = div()
                                        .w_full()
                                        .flex_shrink_0()
                                        .px(px(SPACE_3))
                                        .py(px(SPACE_2))
                                        .border_t_1()
                                        .border_color(t.grid_minor)
                                        .bg(t.surface)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .font_features(tabular_nums())
                                                .text_size(px(TYPE_META))
                                                .text_color(t.ink_muted)
                                                .child(format!(
                                                    "PDF · {file_name} · {}",
                                                    format_file_size_bytes(size_bytes)
                                                )),
                                        )
                                        .when_some(abs_path, |bar, abs| {
                                            let abs_reveal = abs.clone();
                                            let abs_ext = abs;
                                            bar.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .child(
                                                        StudioButton::new(
                                                            "editor-pdf-reveal",
                                                            "Reveal",
                                                            t,
                                                            ButtonVariant::Ghost,
                                                            Some(StudioIcon::Folder),
                                                            false,
                                                        )
                                                        .h(px(22.0))
                                                        .px(px(SPACE_2))
                                                        .text_size(px(TYPE_BADGE))
                                                        .on_click(move |_, _, _| {
                                                            reveal_in_file_explorer(&abs_reveal);
                                                        }),
                                                    )
                                                    .child(
                                                        StudioButton::new(
                                                            "editor-pdf-external",
                                                            "Open externally",
                                                            t,
                                                            ButtonVariant::Hairline,
                                                            Some(StudioIcon::PopOut),
                                                            false,
                                                        )
                                                        .h(px(22.0))
                                                        .px(px(SPACE_2))
                                                        .text_size(px(TYPE_BADGE))
                                                        .on_click(move |_, _, _| {
                                                            open_file_externally(&abs_ext);
                                                        }),
                                                    ),
                                            )
                                        });
                                    div()
                                        .id("editor-binary-pdf-root")
                                        .size_full()
                                        .flex()
                                        .flex_col()
                                        .bg(t.well)
                                        .child(pdf_area)
                                        .child(footer)
                                        .into_any_element()
                                } else {
                                    render_binary_or_pdf_card(
                                        "editor-binary-preview",
                                        file_name,
                                        &file_type,
                                        size_bytes,
                                        abs_path,
                                        None,
                                        t,
                                    )
                                }
                            }
                            None => StudioEmptyState::render(
                                t,
                                StudioIcon::Code,
                                "Editor",
                                EDITOR_EMPTY_SUBTITLE,
                                Some(
                                    StudioButton::new(
                                        "editor-empty-quick-open-btn",
                                        "Quick Open (Ctrl+P)",
                                        t,
                                        ButtonVariant::Hairline,
                                        Some(StudioIcon::Search),
                                        false,
                                    )
                                    .tooltip(crate::ui::studio_tooltip(t, "Quick Open (Ctrl+P)"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
                                        if this.bridge.read(cx).quick_open_visible {
                                            this.quick_open
                                                .update(cx, |q, cx| q.focus_input(window, cx));
                                        }
                                    }))
                                    .into_any_element(),
                                ),
                            )
                            .into_any_element(),
                        }
                    }),
            )
            .when(bottom_dock_open, |col| {
                col.child(self.render_bottom_dock(t, cx))
            })
    }
}
