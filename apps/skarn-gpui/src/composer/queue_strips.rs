use super::*;

impl ComposerView {
    pub(super) fn render_recovery_bar(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = self
            .bridge
            .read_with(cx, |b, _| b.active_recovery_state())?;
        let action_btn =
            |id: &'static str, label: &'static str, is_primary: bool, t: StudioTheme| {
                div()
                    .id(id)
                    .debug_selector(move || id.to_string())
                    .h(px(22.0))
                    .px(px(SPACE_2))
                    .flex_shrink_0()
                    .rounded(px(RADIUS_SM))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if is_primary { t.pyrite } else { t.grid_major })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .text_size(px(TYPE_META))
                    .font_weight(if is_primary {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if is_primary {
                        t.pyrite
                    } else {
                        t.ink_secondary
                    })
                    .child(label)
            };

        let (lead_icon, icon_color, message, actions_el) = match state {
            ComposerRecoveryState::FolderMissing { session_id, .. } => {
                let archive_sid = session_id;
                let acts = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .flex_shrink_0()
                    .child(
                        action_btn("composer-recovery-choose-folder", "Choose folder", true, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                            })),
                    )
                    .child(
                        action_btn("composer-recovery-archive-session", "Archive", false, t)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let sid = archive_sid.clone();
                                this.bridge.update(cx, |b, cx| b.delete_session(sid, cx));
                            })),
                    )
                    .into_any_element();
                (
                    StudioIcon::Folder,
                    t.pyrite,
                    "Workspace folder not found".to_string(),
                    acts,
                )
            }
            ComposerRecoveryState::WorkspaceUntrusted { reason, .. } => {
                let msg = if reason.trim().is_empty() {
                    "Trust this workspace to allow file edits and commands".to_string()
                } else {
                    reason
                };
                let acts = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .flex_shrink_0()
                    .child(
                        action_btn(
                            "composer-recovery-trust-workspace",
                            "Trust workspace",
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| b.trust_active_workspace(cx));
                        })),
                    )
                    .child(
                        action_btn(
                            "composer-recovery-workspace-settings",
                            "Workspace settings",
                            false,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge
                                .update(cx, |b, cx| b.open_settings(SettingsTab::Workspace, cx));
                        })),
                    )
                    .into_any_element();
                (StudioIcon::Shield, t.pyrite, msg, acts)
            }
            ComposerRecoveryState::BranchDrifted {
                expected, current, ..
            } => {
                let msg = format!("Branch changed from {expected} to {current}");
                let acts = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .flex_shrink_0()
                    .child(
                        action_btn(
                            "composer-recovery-restore-branch",
                            "Restore branch",
                            true,
                            t,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                let _ = b.restore_expected_branch(cx);
                            });
                        })),
                    )
                    .child(
                        action_btn("composer-recovery-keep-branch", "Keep current", false, t)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.keep_current_branch(cx);
                                });
                            })),
                    )
                    .into_any_element();
                (StudioIcon::GitBranch, t.pyrite, msg, acts)
            }
            ComposerRecoveryState::TurnFailed { message, .. } => {
                let acts = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .flex_shrink_0()
                    .child(
                        action_btn("composer-recovery-retry", "Retry", true, t).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.retry_last_failed_turn(cx));
                            }),
                        ),
                    )
                    .child(
                        action_btn("composer-recovery-switch-model", "Switch model", false, t)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_model_switcher_default(window, cx);
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .id("composer-recovery-dismiss")
                            .debug_selector(|| "composer-recovery-dismiss".to_string())
                            .w(px(20.0))
                            .h(px(20.0))
                            .rounded(px(RADIUS_1))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| b.dismiss_recovery_bar(cx));
                            }))
                            .child(icon(StudioIcon::Close, ICON_XS, t.ink_muted)),
                    )
                    .into_any_element();
                (StudioIcon::Warning, t.err, message, acts)
            }
        };

        Some(
            div()
                .id("composer-recovery-bar")
                .debug_selector(|| "composer-recovery-bar".to_string())
                .w_full()
                .min_w_0()
                .min_h(px(30.0))
                .px(px(SPACE_2))
                .py(px(SPACE_1))
                .rounded(px(RADIUS_SM))
                .bg(t.surface)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .flex_1()
                        .min_w(px(140.0))
                        .child(icon(lead_icon, ICON_SM, icon_color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_primary)
                                .child(message),
                        ),
                )
                .child(actions_el)
                .into_any_element(),
        )
    }

    pub(super) fn render_queued_prompts_strip(
        &self,
        t: StudioTheme,
        session_id: SessionId,
        queued_prompts: Vec<QueuedPrompt>,
        is_paused: bool,
        can_steer: bool,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        if queued_prompts.is_empty() {
            return None;
        }
        let total = queued_prompts.len();
        let inner_btn_r = concentric_radius(RADIUS_SM, SPACE_1);
        let clear_sid = session_id.clone();
        let next_sid = session_id.clone();
        Some(
            div()
                .id("composer-queued-prompts")
                .debug_selector(|| "composer-queued-prompts".to_string())
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(SPACE_1))
                .when(is_paused, |col| {
                    col.child(
                        div()
                            .id("composer-queue-paused-bar")
                            .w_full()
                            .min_w_0()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .rounded(px(RADIUS_SM))
                            .bg(t.warn_well)
                            .border_1()
                            .border_color(t.warn.alpha(0.45))
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .min_w_0()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.warn)
                                    .child(format!("Queue paused · {total} waiting")),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .id("composer-queue-send-next")
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .rounded(px(inner_btn_r))
                                            .bg(t.surface)
                                            .border_1()
                                            .border_color(t.grid_major)
                                            .tooltip(studio_tooltip(t, "Send next queued prompt"))
                                            .hover(|s| s.bg(t.surface_hover))
                                            .active(|s| s.bg(t.surface_active))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let sid = next_sid.clone();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.send_next_queued_prompt(&sid, cx);
                                                });
                                            }))
                                            .child(icon(StudioIcon::Play, ICON_XS, t.ink_primary))
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.ink_primary)
                                                    .child("Send next"),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .id("composer-queue-clear")
                                            .h(px(CONTROL_H_XS))
                                            .px(px(SPACE_2))
                                            .rounded(px(inner_btn_r))
                                            .border_1()
                                            .border_color(t.grid_minor)
                                            .tooltip(studio_tooltip(t, "Clear all queued prompts"))
                                            .hover(|s| s.bg(t.err_well))
                                            .active(|s| s.bg(t.tint_err))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let sid = clear_sid.clone();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.clear_queued_prompts(&sid, cx);
                                                });
                                            }))
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_secondary)
                                                    .child("Clear"),
                                            ),
                                    ),
                            ),
                    )
                })
                .children(queued_prompts.into_iter().enumerate().map(|(idx, item)| {
                    let preview = item.preview_text();
                    let has_reply = item.has_reply();
                    let img_count = item.images.len();
                    let snip_count = item.snippets.len();
                    let item_id_steer = item.id.clone();
                    let item_id_edit = item.id.clone();
                    let item_id_remove = item.id.clone();
                    let sid_steer = session_id.clone();
                    let sid_edit = session_id.clone();
                    let sid_remove = session_id.clone();
                    div()
                        .id(("queued-prompt-row", idx))
                        .debug_selector(move || format!("queued-prompt-row-{idx}"))
                        .w_full()
                        .min_w_0()
                        .min_h(px(CONTROL_H_SM))
                        .pl(px(SPACE_2))
                        .pr(px(SPACE_1))
                        .py(px(SPACE_HALF))
                        .rounded(px(RADIUS_SM))
                        .bg(t.elevated)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(SPACE_1))
                                .py(px(1.0))
                                .rounded(px(RADIUS_1))
                                .bg(t.surface)
                                .border_1()
                                .border_color(t.grid_minor)
                                .child(
                                    mono_label(TYPE_BADGE, t.ink_secondary)
                                        .font_features(tabular_nums())
                                        .child("Queued"),
                                ),
                        )
                        .when(has_reply, |row| {
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_1))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_1))
                                    .bg(t.tint_accent)
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_HALF))
                                    .child(icon(StudioIcon::Undo, ICON_XS, t.pyrite))
                                    .child(mono_label(TYPE_BADGE, t.pyrite).child("Reply")),
                            )
                        })
                        .when(img_count > 0 || snip_count > 0, |row| {
                            let label = match (img_count, snip_count) {
                                (i, 0) => format!("{i} img"),
                                (0, s) => format!("{s} snip"),
                                (i, s) => format!("{i} img · {s} snip"),
                            };
                            row.child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_1))
                                    .py(px(1.0))
                                    .rounded(px(RADIUS_1))
                                    .bg(t.surface)
                                    .child(
                                        mono_label(TYPE_BADGE, t.ink_muted)
                                            .font_features(tabular_nums())
                                            .child(label),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_META))
                                .line_height(lh_ui(TYPE_META))
                                .text_color(t.ink_primary)
                                .child(preview),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(px(SPACE_HALF))
                                .when(can_steer, |actions| {
                                    actions.child(
                                        div()
                                            .id(("queued-prompt-steer", idx))
                                            .debug_selector(move || {
                                                format!("queued-prompt-steer-{idx}")
                                            })
                                            .w(px(CONTROL_H_XS))
                                            .h(px(CONTROL_H_XS))
                                            .flex_shrink_0()
                                            .rounded(px(inner_btn_r))
                                            .tooltip(studio_tooltip(t, "Steer now"))
                                            .hover(|s| s.bg(t.tint_accent))
                                            .active(|s| s.bg(t.tint_accent_strong))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                let sid = sid_steer.clone();
                                                let qid = item_id_steer.clone();
                                                this.bridge.update(cx, |b, cx| {
                                                    b.promote_queued_prompt_to_steer(
                                                        &sid, &qid, cx,
                                                    );
                                                });
                                            }))
                                            .child(icon(StudioIcon::Bolt, ICON_XS, t.pyrite)),
                                    )
                                })
                                .child(
                                    div()
                                        .id(("queued-prompt-edit", idx))
                                        .debug_selector(move || format!("queued-prompt-edit-{idx}"))
                                        .w(px(CONTROL_H_XS))
                                        .h(px(CONTROL_H_XS))
                                        .flex_shrink_0()
                                        .rounded(px(inner_btn_r))
                                        .tooltip(studio_tooltip(t, "Edit queued prompt"))
                                        .hover(|s| s.bg(t.surface_hover))
                                        .active(|s| s.bg(t.surface_active))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let sid = sid_edit.clone();
                                            let qid = item_id_edit.clone();
                                            this.bridge.update(cx, |b, cx| {
                                                b.pop_queued_prompt_for_edit(&sid, &qid, cx);
                                            });
                                        }))
                                        .child(icon(StudioIcon::Edit, ICON_XS, t.ink_secondary)),
                                )
                                .child(
                                    div()
                                        .id(("queued-prompt-remove", idx))
                                        .debug_selector(move || {
                                            format!("queued-prompt-remove-{idx}")
                                        })
                                        .w(px(CONTROL_H_XS))
                                        .h(px(CONTROL_H_XS))
                                        .flex_shrink_0()
                                        .rounded(px(inner_btn_r))
                                        .tooltip(studio_tooltip(t, "Remove queued prompt"))
                                        .hover(|s| s.bg(t.err_well))
                                        .active(|s| s.bg(t.tint_err))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let sid = sid_remove.clone();
                                            let qid = item_id_remove.clone();
                                            this.bridge.update(cx, |b, cx| {
                                                b.remove_queued_prompt(&sid, &qid, cx);
                                            });
                                        }))
                                        .child(icon(StudioIcon::Close, ICON_XS, t.ink_secondary)),
                                ),
                        )
                }))
                .into_any_element(),
        )
    }

    pub(super) fn render_edit_pill(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let _target = self.bridge.read(cx).active_edit_target()?;
        Some(
            div()
                .id("composer-edit-pill")
                .debug_selector(|| "composer-edit-pill".to_string())
                .relative()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .rounded_r(px(RADIUS_2))
                .bg(t.surface)
                .flex()
                .flex_row()
                .items_stretch()
                .child(
                    div()
                        .w(px(SIDEBAR_ACCENT_PX))
                        .flex_shrink_0()
                        .bg(t.pyrite.alpha(0.85)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(icon(StudioIcon::Edit, ICON_SM, t.pyrite))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ink_bright)
                                .child("Editing prompt"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_muted)
                                .child("· Rewinds conversation to here · Files kept"),
                        )
                        .child(
                            div()
                                .id("composer-edit-cancel")
                                .debug_selector(|| "composer-edit-cancel".to_string())
                                .flex_shrink_0()
                                .h(px(20.0))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_1))
                                .tooltip(studio_tooltip(t, "Cancel edit (Esc)"))
                                .hover(|s| s.bg(t.surface_hover).text_color(t.ink_primary))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_muted)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.cancel_edit_mode(window, cx);
                                }))
                                .child("Cancel"),
                        ),
                )
                .into_any_element(),
        )
    }

    pub(super) fn render_reply_pill(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let target = self.bridge.read(cx).active_reply_target()?.clone();
        Some(
            div()
                .id("composer-reply-pill")
                .debug_selector(|| "composer-reply-pill".to_string())
                .relative()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .rounded_r(px(RADIUS_2))
                .bg(t.surface)
                .flex()
                .flex_row()
                .items_stretch()
                .child(
                    div()
                        .w(px(SIDEBAR_ACCENT_PX))
                        .flex_shrink_0()
                        .bg(t.pyrite.alpha(0.75)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(icon(StudioIcon::Undo, ICON_SM, t.ink_muted))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ink_secondary)
                                .child("Replying to"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_muted)
                                .child(target.excerpt),
                        )
                        .child(
                            div()
                                .id("composer-reply-dismiss")
                                .debug_selector(|| "composer-reply-dismiss".to_string())
                                .flex_shrink_0()
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(RADIUS_1))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| b.clear_reply_target(cx));
                                }))
                                .child(icon(StudioIcon::Close, ICON_XS, t.ink_muted)),
                        ),
                )
                .into_any_element(),
        )
    }
}
