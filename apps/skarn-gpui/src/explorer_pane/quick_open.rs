use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    div, prelude::*, px, uniform_list, App, Context, Entity, FocusHandle, Focusable, FontWeight,
    Render, ScrollStrategy, UniformListScrollHandle, Window,
};

use crate::runtime_bridge::{FilePreviewMode, RuntimeBridge};
use crate::theme::{FONT_MONO, RADIUS_SM, SPACE_2, SPACE_3, TYPE_META, TYPE_UI};
use crate::ui::{
    icon, StudioEmptyState, StudioIcon, StudioKeycap, StudioModal, StudioTextInput, ICON_MD,
    ICON_SM,
};

use super::{
    collect_workspace_files, rank_quick_open_files, QuickOpenAccept, QuickOpenCancel,
    QuickOpenDown, QuickOpenUp,
};

/// Fuzzy Quick Open (`Ctrl+P`) modal powered by `skarn_fs::fuzzy::fuzzy_find`.
pub struct QuickOpenModal {
    bridge: Entity<RuntimeBridge>,
    inline_preview_mode: bool,
    input: Entity<StudioTextInput>,
    query: String,
    selected_idx: usize,
    scroll_handle: UniformListScrollHandle,
    cached_tree_rev: Cell<Option<u64>>,
    cached_all_files: RefCell<Vec<(PathBuf, String)>>,
    focus_handle: FocusHandle,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl QuickOpenModal {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, false, cx)
    }

    pub fn new_inline_preview(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, true, cx)
    }

    fn new_inner(
        bridge: Entity<RuntimeBridge>,
        inline_preview_mode: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let this_weak = cx.entity().downgrade();
        let input = cx.new(|cx| {
            StudioTextInput::new("quick-open-input", "Jump to file...", t, cx)
                .with_monospace(true)
                .on_change({
                    let weak = this_weak.clone();
                    move |val, _, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.query = val.to_string();
                            m.selected_idx = 0;
                            cx.notify();
                        });
                    }
                })
                .on_submit({
                    let weak = this_weak.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.accept_selected(cx);
                        });
                    }
                })
                .on_cancel({
                    let weak = this_weak.clone();
                    move |_, cx| {
                        let _ = weak.update(cx, |m, cx| {
                            m.bridge.update(cx, |b, cx| b.close_quick_open(cx));
                        });
                    }
                })
        });

        let (initial_key, initial_theme_variant) =
            bridge.read_with(cx, |b, _| (b.quick_open_observer_key(), b.theme_variant));
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.quick_open_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            inline_preview_mode,
            input,
            query: String::new(),
            selected_idx: 0,
            scroll_handle: UniformListScrollHandle::new(),
            cached_tree_rev: Cell::new(None),
            cached_all_files: RefCell::new(Vec::new()),
            focus_handle: cx.focus_handle(),
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.selected_idx = 0;
        self.input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    pub fn filtered_matches(&self, cx: &App) -> Vec<(String, String)> {
        let b = self.bridge.read(cx);
        let rev = b.file_tree_revision;
        if self.cached_tree_rev.get() != Some(rev) {
            let collected = b
                .file_tree
                .root
                .as_ref()
                .map(collect_workspace_files)
                .unwrap_or_default();
            *self.cached_all_files.borrow_mut() = collected;
            self.cached_tree_rev.set(Some(rev));
        }
        let cached = self.cached_all_files.borrow();
        rank_quick_open_files(cached.as_slice(), &self.query)
    }

    fn accept_selected(&mut self, cx: &mut Context<Self>) {
        let matches = self.filtered_matches(cx);
        if let Some((path, _)) = matches.get(self.selected_idx).or_else(|| matches.first()) {
            let target = path.clone();
            let inline_preview = self.inline_preview_mode;
            self.bridge.update(cx, |b, cx| {
                if inline_preview {
                    b.open_file_preview(&target, false, FilePreviewMode::Preview, cx);
                } else {
                    b.open_file_tab(&target, cx);
                }
                b.close_quick_open(cx);
            });
        } else {
            self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
        }
    }

    fn on_up(&mut self, _: &QuickOpenUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
        self.scroll_handle
            .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_down(&mut self, _: &QuickOpenDown, _window: &mut Window, cx: &mut Context<Self>) {
        let len = self.filtered_matches(cx).len();
        if len > 0 {
            self.selected_idx = (self.selected_idx + 1).min(len - 1);
            self.scroll_handle
                .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn on_accept(&mut self, _: &QuickOpenAccept, _window: &mut Window, cx: &mut Context<Self>) {
        self.accept_selected(cx);
    }

    fn on_cancel(&mut self, _: &QuickOpenCancel, _window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.close_quick_open(cx));
    }
}

impl Focusable for QuickOpenModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for QuickOpenModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.bridge.read(cx).theme();
        let matches = self.filtered_matches(cx);
        let selected_idx = self.selected_idx.min(matches.len().saturating_sub(1));
        let bridge_for_backdrop = self.bridge.clone();

        let body = div()
            .id("quick-open-modal-body")
            .key_context("QuickOpenModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_accept))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(SPACE_3))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_MD, t.ink_muted))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        div()
                            .id("quick-open-esc-btn")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.close_quick_open(cx));
                            }))
                            .child(StudioKeycap::render(t, "ESC")),
                    ),
            )
            .child(if matches.is_empty() {
                div().flex_1().child(StudioEmptyState::render(
                    t,
                    StudioIcon::Search,
                    "No matching files",
                    "Try a different filename or path fragment.",
                    None,
                ))
            } else {
                let count = matches.len();
                div().flex_1().min_h_0().p(px(SPACE_2)).child(
                    uniform_list(
                        "quick-open-results",
                        count,
                        cx.processor(move |_this, range: Range<usize>, _window, _cx| {
                            range
                                .map(|idx| {
                                    let (path, dir_tag) = &matches[idx];
                                    let is_selected = idx == selected_idx;
                                    let target = path.clone();
                                    let file_name = path
                                        .rsplit_once('/')
                                        .map(|(_, f)| f.to_string())
                                        .unwrap_or_else(|| path.clone());
                                    div()
                                        .id(("quick-open-row", idx))
                                        .w_full()
                                        .h(px(30.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            t.surface_floating
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .on_click(_cx.listener(move |this, _, _, cx| {
                                            let inline_preview = this.inline_preview_mode;
                                            this.bridge.update(cx, |b, cx| {
                                                if inline_preview {
                                                    b.open_file_preview(
                                                        &target,
                                                        false,
                                                        FilePreviewMode::Preview,
                                                        cx,
                                                    );
                                                } else {
                                                    b.open_file_tab(&target, cx);
                                                }
                                                b.close_quick_open(cx);
                                            });
                                        }))
                                        .child(icon(
                                            StudioIcon::File,
                                            ICON_SM,
                                            if is_selected { t.pyrite } else { t.ink_muted },
                                        ))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(TYPE_UI))
                                                .font_weight(if is_selected {
                                                    FontWeight::MEDIUM
                                                } else {
                                                    FontWeight::NORMAL
                                                })
                                                .text_color(if is_selected {
                                                    t.ink_bright
                                                } else {
                                                    t.ink_primary
                                                })
                                                .child(file_name),
                                        )
                                        .when(!dir_tag.is_empty(), |row| {
                                            row.child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_muted)
                                                    .child(dir_tag.clone()),
                                            )
                                        })
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                )
            });

        StudioModal::render(
            "quick-open-modal",
            t,
            560.0,
            400.0,
            body.into_any_element(),
            move |_, _, cx| {
                bridge_for_backdrop.update(cx, |b, cx| b.close_quick_open(cx));
            },
        )
    }
}
