use gpui::{
    div, prelude::*, px, AnyElement, Context, FontWeight, MouseButton, Render, SharedString, Window,
};

use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, SPACE_1, SPACE_2, SPACE_3,
    SPACE_HALF, TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{icon, ButtonVariant, StudioButton, StudioIcon, ICON_SM};

use super::GitPaneView;

fn status_color(letter: char, t: StudioTheme) -> gpui::Rgba {
    match letter {
        'M' => t.warn,
        'A' => t.ok,
        'D' => t.err,
        'U' | '?' => t.info,
        'R' => t.pyrite,
        _ => t.ink_muted,
    }
}

struct GitPaneTooltip {
    text: &'static str,
    t: StudioTheme,
}

impl Render for GitPaneTooltip {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_2))
            .bg(self.t.elevated)
            .border_1()
            .border_color(self.t.grid_major)
            .text_size(px(TYPE_BADGE))
            .text_color(self.t.ink_primary)
            .child(self.text)
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum GitSectionKind {
    Staged,
    Worktree,
    Untracked,
}

impl GitPaneView {
    pub(super) fn render_section(
        &mut self,
        title: &'static str,
        rows: Vec<(String, char)>,
        kind: GitSectionKind,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if rows.is_empty() {
            return None;
        }
        let count = rows.len();
        let in_drawer = self.open_in_agents_drawer;
        let confirm_path = self.confirm_discard_path.clone();

        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(SPACE_HALF))
                .child(
                    div()
                        .px(px(SPACE_3))
                        .pt(px(SPACE_2))
                        .pb(px(SPACE_1))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_muted)
                                .child(title),
                        )
                        .child(
                            div()
                                .px(px(SPACE_1))
                                .rounded(px(RADIUS_1))
                                .bg(t.elevated)
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_secondary)
                                .child(count.to_string()),
                        ),
                )
                .children(rows.into_iter().enumerate().map(|(idx, (rel, letter))| {
                    let file_name = rel
                        .rsplit_once('/')
                        .map(|(_, f)| f.to_string())
                        .unwrap_or_else(|| rel.clone());
                    let staged_flag = kind == GitSectionKind::Staged;
                    let is_confirming = confirm_path.as_deref() == Some(rel.as_str());
                    let rel_open = rel.clone();
                    let rel_editor = rel.clone();
                    let rel_editor_dbg = rel.clone();
                    let rel_menu = rel.clone();
                    let rel_act = rel.clone();
                    let rel_discard = rel.clone();
                    let rel_confirm = rel.clone();
                    let show_open_in_editor = in_drawer && letter != 'D';

                    let row_el = div()
                        .id(SharedString::from(format!("git-row-{title}-{idx}")))
                        .group("git-row")
                        .w_full()
                        .h(px(26.0))
                        .px(px(SPACE_3))
                        .hover(|s| s.bg(t.surface_hover))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if in_drawer {
                                this.bridge.update(cx, |b, cx| {
                                    b.select_agents_diff(&rel_open, staged_flag, cx);
                                });
                            } else {
                                this.bridge.update(cx, |b, cx| {
                                    b.open_git_diff_tab(&rel_open, staged_flag, cx);
                                });
                            }
                        }))
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                this.open_row_context_menu(
                                    rel_menu.clone(),
                                    staged_flag,
                                    ev.position,
                                    window,
                                    cx,
                                );
                            }),
                        )
                        .child(icon(StudioIcon::File, ICON_SM, t.ink_muted))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_primary)
                                .child(file_name),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_HALF))
                                .when(show_open_in_editor, |acts| {
                                    acts.child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "git-open-editor-{title}-{idx}"
                                            )),
                                            t,
                                            StudioIcon::PopOut,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .debug_selector(move || {
                                            format!("inspector-change-open-editor-{rel_editor_dbg}")
                                        })
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| GitPaneTooltip {
                                                text: "Open in Editor",
                                                t,
                                            })
                                            .into()
                                        })
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                let bridge = this.bridge.clone();
                                                let path = rel_editor.clone();
                                                bridge.update(cx, |b, cx| {
                                                    b.record_editor_handoff(&path, cx);
                                                });
                                                crate::open_or_focus_editor_window(bridge, cx);
                                            }),
                                        ),
                                    )
                                })
                                .when(!staged_flag, |acts| {
                                    acts.child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "git-discard-{title}-{idx}"
                                            )),
                                            t,
                                            StudioIcon::Undo,
                                            20.0,
                                            t.ink_muted,
                                            t.surface_active,
                                        )
                                        .tooltip(crate::ui::studio_tooltip(t, "Discard changes"))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.confirm_discard_path =
                                                    Some(rel_discard.clone());
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    StudioButton::icon_only(
                                        SharedString::from(format!(
                                            "git-stage-toggle-{title}-{idx}"
                                        )),
                                        t,
                                        if staged_flag {
                                            StudioIcon::Minus
                                        } else {
                                            StudioIcon::Plus
                                        },
                                        20.0,
                                        if staged_flag { t.ink_secondary } else { t.ok },
                                        t.surface_active,
                                    )
                                    .tooltip(crate::ui::studio_tooltip(
                                        t,
                                        if staged_flag {
                                            "Unstage file"
                                        } else {
                                            "Stage file"
                                        },
                                    ))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.bridge.update(cx, |b, cx| {
                                                if staged_flag {
                                                    b.git_unstage(&rel_act, cx);
                                                } else {
                                                    b.git_stage(&rel_act, cx);
                                                }
                                            });
                                        },
                                    )),
                                ),
                        )
                        .child(
                            div()
                                .w(px(14.0))
                                .text_right()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(status_color(letter, t))
                                .child(letter.to_string()),
                        );

                    if is_confirming {
                        div()
                            .flex()
                            .flex_col()
                            .on_key_down(cx.listener(|this, ev: &gpui::KeyDownEvent, _, cx| {
                                if ev.keystroke.key.eq_ignore_ascii_case("escape") {
                                    cx.stop_propagation();
                                    this.confirm_discard_path = None;
                                    cx.notify();
                                }
                            }))
                            .child(row_el)
                            .child(
                                div()
                                    .mx(px(SPACE_2))
                                    .mb(px(SPACE_1))
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.err_well)
                                    .border_1()
                                    .border_color(t.err)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_META))
                                            .text_color(t.ink_bright)
                                            .child("Discard changes?"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "git-discard-cancel-{title}-{idx}"
                                                    )),
                                                    "No",
                                                    t,
                                                    ButtonVariant::Ghost,
                                                    None,
                                                    false,
                                                )
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.confirm_discard_path = None;
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                StudioButton::new(
                                                    SharedString::from(format!(
                                                        "git-discard-ok-{title}-{idx}"
                                                    )),
                                                    "Discard",
                                                    t,
                                                    ButtonVariant::Danger,
                                                    None,
                                                    false,
                                                )
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.confirm_discard_path = None;
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.git_discard(&rel_confirm, cx);
                                                    });
                                                })),
                                            ),
                                    ),
                            )
                            .into_any_element()
                    } else {
                        row_el.into_any_element()
                    }
                }))
                .into_any_element(),
        )
    }
}
