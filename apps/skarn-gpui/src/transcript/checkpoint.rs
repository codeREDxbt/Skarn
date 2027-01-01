use super::*;

impl TranscriptView {
    fn set_confirming_undo_turn(
        &mut self,
        turn_id: &str,
        next: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.confirming_undo_turn = next;
        if let Some(footer_idx) = self.cached_items.iter().position(|it| {
            matches!(it, TranscriptItem::AssistantFooter { turn_id: tid, .. } if tid == turn_id)
        }) {
            self.splice_preserving_scroll(footer_idx..footer_idx + 1, 1);
        }
        cx.notify();
    }

    pub(super) fn render_turn_checkpoint_card(
        &self,
        turn_id: &str,
        work: &TurnWorkSummaryData,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let count = work.file_changes.len();
        let total_add = work.total_additions();
        let total_del = work.total_deletions();
        let in_editor = self.in_editor;
        let first_path = work
            .file_changes
            .first()
            .map(|fc| fc.path.clone())
            .unwrap_or_default();

        let (active_sid, is_undone, can_undo) = self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let undone = sid
                .as_ref()
                .and_then(|s| b.checkpoint_for_turn(s, turn_id))
                .is_some_and(|cp| cp.undone);
            let safe = sid
                .as_ref()
                .is_some_and(|s| b.is_checkpoint_safely_undoable(s, turn_id));
            (sid, undone, safe)
        });
        let confirming = self.confirming_undo_turn.as_deref() == Some(turn_id);
        let turn_id_view = turn_id.to_string();
        let turn_id_editor = turn_id.to_string();
        let turn_id_undo = turn_id.to_string();
        let turn_id_undo_target = turn_id.to_string();
        let turn_id_confirm = turn_id.to_string();
        let turn_id_cancel = turn_id.to_string();
        let turn_id_confirm_sel = turn_id.to_string();
        let turn_id_cancel_sel = turn_id.to_string();
        let turn_id_confirm_footer = turn_id.to_string();
        let turn_id_cancel_footer = turn_id.to_string();

        div()
            .id(SharedString::from(format!("turn-checkpoint-{turn_id}")))
            .debug_selector(|| "transcript-turn-checkpoint".to_string())
            .w_full()
            .px(px(SPACE_3))
            .py(px(SPACE_2))
            .rounded(px(RADIUS_SM))
            .bg(t.surface)
            .border_1()
            .border_color(t.grid_minor)
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            // Primary checkpoint summary + action bar
            .child(
                div()
                    .w_full()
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
                            .child(icon(StudioIcon::Diff, ICON_SM, t.ink_muted))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.ink_primary)
                                    .child(format!(
                                        "Edited {count} {}",
                                        if count == 1 { "file" } else { "files" }
                                    )),
                            )
                            .when(total_add > 0 || total_del > 0, |hdr| {
                                hdr.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .child(
                                            div().text_color(t.ok).child(format!("+{total_add}")),
                                        )
                                        .child(
                                            div().text_color(t.err).child(format!("-{total_del}")),
                                        ),
                                )
                            })
                            .when(is_undone, |hdr| {
                                hdr.child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child("· Undone"),
                                )
                            }),
                    )
                    .child(if confirming {
                        let sid_for_confirm = active_sid.clone();
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .font_family(FONT_UI)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .child(if count == 1 {
                                        "Undo this 1 file edit?".to_string()
                                    } else {
                                        format!("Undo these {count} file edits?")
                                    }),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "turn-checkpoint-undo-confirm-{turn_id_confirm}"
                                    )))
                                    .debug_selector(move || {
                                        format!(
                                            "turn-checkpoint-undo-confirm-{turn_id_confirm_sel}"
                                        )
                                    })
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.err_well)
                                    .border_1()
                                    .border_color(t.err.alpha(0.5))
                                    .hover(|s| s.bg(t.tint_err))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(t.err)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target_turn = turn_id_confirm_footer.clone();
                                        this.set_confirming_undo_turn(&target_turn, None, cx);
                                        if let (Some(sid), Ok(tid)) =
                                            (sid_for_confirm.clone(), TurnId::new(target_turn))
                                        {
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.undo_agent_turn(sid, tid, cx)
                                            });
                                        }
                                    }))
                                    .child("Confirm"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "turn-checkpoint-undo-cancel-{turn_id_cancel}"
                                    )))
                                    .debug_selector(move || {
                                        format!("turn-checkpoint-undo-cancel-{turn_id_cancel_sel}")
                                    })
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_confirming_undo_turn(
                                            &turn_id_cancel_footer,
                                            None,
                                            cx,
                                        );
                                    }))
                                    .child("Cancel"),
                            )
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "turn-checkpoint-view-changes-{turn_id_view}"
                                    )))
                                    .debug_selector({
                                        let sel = turn_id_view.clone();
                                        move || format!("turn-checkpoint-view-changes-{sel}")
                                    })
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_primary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_changes_inspector(cx);
                                        });
                                    }))
                                    .child("View changes"),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "turn-checkpoint-open-editor-{turn_id_editor}"
                                    )))
                                    .debug_selector({
                                        let sel = turn_id_editor.clone();
                                        move || format!("turn-checkpoint-open-editor-{sel}")
                                    })
                                    .h(px(22.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let target = first_path.clone();
                                        let bridge = this.bridge.clone();
                                        bridge.update(cx, |b, cx| {
                                            if !target.is_empty() {
                                                b.record_editor_handoff(&target, cx);
                                            }
                                        });
                                        crate::open_or_focus_editor_window(bridge, cx);
                                    }))
                                    .child("Open in Editor"),
                            )
                            .when(can_undo, |bar| {
                                bar.child(
                                    div()
                                        .id(SharedString::from(format!(
                                            "turn-checkpoint-undo-{turn_id_undo}"
                                        )))
                                        .debug_selector({
                                            let sel = turn_id_undo.clone();
                                            move || format!("turn-checkpoint-undo-{sel}")
                                        })
                                        .h(px(22.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.surface)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .hover(|s| s.bg(t.err_well).border_color(t.err.alpha(0.45)))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_secondary)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let target = turn_id_undo_target.clone();
                                            this.set_confirming_undo_turn(
                                                &target,
                                                Some(target.clone()),
                                                cx,
                                            );
                                        }))
                                        .child("Undo"),
                                )
                            })
                            .into_any_element()
                    }),
            )
            // Compact per-file diff pills row
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(SPACE_1))
                    .children(work.file_changes.iter().enumerate().map(|(i, fc)| {
                        let target_path = fc.path.clone();
                        let target_path_menu = fc.path.clone();
                        let leaf = leaf_filename(&fc.path).to_string();
                        let add = fc.additions;
                        let del = fc.deletions;
                        div()
                            .id(SharedString::from(format!("turn-file-pill-{turn_id}-{i}")))
                            .max_w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .bg(t.elevated)
                            .border_1()
                            .border_color(t.grid_minor)
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .active(|s| s.bg(t.surface_active))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.open_turn_file_diff(&target_path, in_editor, cx);
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                    cx.stop_propagation();
                                    let p_prev = target_path_menu.clone();
                                    let p_diff = target_path_menu.clone();
                                    let p_chat = target_path_menu.clone();
                                    let p_copy = target_path_menu.clone();
                                    let bridge_prev = this.bridge.clone();
                                    let bridge_diff = this.bridge.clone();
                                    let bridge_chat = this.bridge.clone();
                                    let entries = vec![
                                        ContextMenuEntry::Action(
                                            ContextMenuItem::new(
                                                "pill-open-preview",
                                                "Open in Preview",
                                                move |_, cx| {
                                                    bridge_prev.update(cx, |b, cx| {
                                                        b.open_file_preview(
                                                            &p_prev,
                                                            false,
                                                            FilePreviewMode::Preview,
                                                            cx,
                                                        );
                                                    });
                                                },
                                            )
                                            .with_icon(StudioIcon::File),
                                        ),
                                        ContextMenuEntry::Action(
                                            ContextMenuItem::new(
                                                "pill-open-diff",
                                                "Open Diff",
                                                move |_, cx| {
                                                    bridge_diff.update(cx, |b, cx| {
                                                        if in_editor {
                                                            b.open_git_diff_tab(&p_diff, false, cx);
                                                        } else {
                                                            b.open_file_preview(
                                                                &p_diff,
                                                                false,
                                                                FilePreviewMode::Diff,
                                                                cx,
                                                            );
                                                        }
                                                    });
                                                },
                                            )
                                            .with_icon(StudioIcon::Diff),
                                        ),
                                        ContextMenuEntry::Action(
                                            ContextMenuItem::new(
                                                "pill-add-chat",
                                                "Add to Chat (@file)",
                                                move |_, cx| {
                                                    bridge_chat.update(cx, |b, cx| {
                                                        b.queue_composer_mention(
                                                            format!("@{p_chat}"),
                                                            "Added @file mention",
                                                            cx,
                                                        );
                                                    });
                                                },
                                            )
                                            .with_icon(StudioIcon::Plus),
                                        ),
                                        ContextMenuEntry::Separator,
                                        ContextMenuEntry::Action(
                                            ContextMenuItem::new(
                                                "pill-copy-path",
                                                "Copy Path",
                                                move |_, cx| {
                                                    cx.write_to_clipboard(
                                                        ClipboardItem::new_string(p_copy.clone()),
                                                    );
                                                },
                                            )
                                            .with_icon(StudioIcon::Copy),
                                        ),
                                    ];
                                    this.show_context_menu(ev.position, entries, window, cx);
                                }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(t.ink_primary)
                                    .child(leaf),
                            )
                            .when(add > 0 || del > 0, |pill| {
                                pill.child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .text_size(px(TYPE_BADGE))
                                        .child(div().text_color(t.ok).child(format!("+{add}")))
                                        .child(div().text_color(t.err).child(format!("-{del}"))),
                                )
                            })
                    })),
            )
            .into_any_element()
    }
}
