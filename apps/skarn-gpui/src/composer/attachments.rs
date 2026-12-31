use super::*;

impl ComposerView {
    /// Partition and attach dropped/pasted/picked paths:
    /// raster images keep the multimodal pipeline; other regular files attach as lightweight
    /// `AttachmentKindDto::File` references (metadata-only, deduplicated, capped).
    pub(crate) fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> usize {
        let workspace_root = self.bridge.read(cx).workspace_root().map(PathBuf::from);
        let mut image_paths = Vec::new();
        let mut file_paths = Vec::new();
        for path in paths {
            if is_supported_image_path(&path) {
                image_paths.push(path);
            } else {
                file_paths.push(path);
            }
        }

        let mut attached = 0usize;
        for path in image_paths {
            if self.pending_images.len() >= MAX_IMAGES_PER_MESSAGE {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Warn,
                        "Image limit reached",
                        Some(format!(
                            "You can attach up to {MAX_IMAGES_PER_MESSAGE} images per message."
                        )),
                        None,
                        cx,
                    );
                });
                break;
            }
            match from_file_path(&path) {
                Ok(att) => {
                    self.bridge.read(cx).persist_pending_image(&att);
                    self.pending_images.push(att);
                    attached += 1;
                }
                Err(err) => {
                    self.bridge.update(cx, |b, cx| {
                        b.push_toast(
                            ToastTone::Error,
                            "Could not attach image",
                            Some(err),
                            None,
                            cx,
                        );
                    });
                }
            }
        }

        for path in file_paths {
            if self.pending_files.len() >= MAX_FILES_PER_MESSAGE {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Warn,
                        "File limit reached",
                        Some(format!(
                            "You can attach up to {MAX_FILES_PER_MESSAGE} files per message."
                        )),
                        None,
                        cx,
                    );
                });
                break;
            }
            match PendingFileAttachment::from_path(&path, workspace_root.as_deref()) {
                Ok(att) => {
                    if self.pending_files.iter().any(|f| f.path == att.path) {
                        continue;
                    }
                    self.pending_files.push(att);
                    attached += 1;
                }
                Err(err) => {
                    self.bridge.update(cx, |b, cx| {
                        b.push_toast(
                            ToastTone::Warn,
                            "Could not attach file",
                            Some(err),
                            None,
                            cx,
                        );
                    });
                }
            }
        }

        if attached > 0 {
            cx.notify();
        }
        attached
    }

    pub(super) fn open_image_picker(&mut self, cx: &mut Context<Self>) {
        let prompt_rx = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt_rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.attach_paths(paths, cx);
                });
            }
        })
        .detach();
    }

    pub(super) fn render_pending_image_tray(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.pending_images.is_empty() {
            return None;
        }
        let items: Vec<_> = self.pending_images.to_vec();
        Some(
            div()
                .id("composer-image-tray")
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_start()
                .gap(px(SPACE_2))
                .children(items.into_iter().map(|att| {
                    let id = att.id.clone();
                    let remove_id = att.id.clone();
                    let preview_click = att.to_preview_data();
                    let preview_popout = att.to_preview_data();
                    let dims = format!("{}×{}", att.width, att.height);
                    let size_lbl = format_byte_size(att.byte_size);
                    let group_name = SharedString::from(format!("pending-img-{id}"));

                    div()
                        .group(group_name.clone())
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_1))
                        .w(px(64.0))
                        .min_w_0()
                        .child(
                            div()
                                .id(SharedString::from(format!("pending-thumb-{id}")))
                                .relative()
                                .w(px(52.0))
                                .h(px(52.0))
                                .rounded(px(RADIUS_SM))
                                .bg(t.well)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.border_color(t.pyrite))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let data = preview_click.clone();
                                    this.bridge.update(cx, |b, cx| b.open_lightbox(data, cx));
                                }))
                                .child(
                                    img(att.render_image.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                // Remove × button (discoverable at rest, full opacity on hover/focus)
                                .child(
                                    div()
                                        .id(SharedString::from(format!("pending-remove-{id}")))
                                        .opacity(0.75)
                                        .group_hover(group_name.clone(), |s| s.opacity(1.0))
                                        .focus_visible(|s| s.opacity(1.0).border_color(t.pyrite))
                                        .absolute()
                                        .top(px(2.0))
                                        .right(px(2.0))
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| {
                                            s.bg(t.err_well).border_color(t.err).opacity(1.0)
                                        })
                                        .active(|s| s.bg(t.tint_err))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(studio_tooltip(t, "Remove image"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.remove_pending_image(&remove_id, cx);
                                        }))
                                        .child(icon(StudioIcon::Close, ICON_XS, t.ink_bright)),
                                )
                                // Pop Out icon button (discoverable at rest, full opacity on hover/focus)
                                .child(
                                    div()
                                        .id(SharedString::from(format!("pending-popout-{id}")))
                                        .opacity(0.75)
                                        .group_hover(group_name, |s| s.opacity(1.0))
                                        .focus_visible(|s| s.opacity(1.0).border_color(t.pyrite))
                                        .absolute()
                                        .bottom(px(2.0))
                                        .right(px(2.0))
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| {
                                            s.bg(t.surface_hover)
                                                .border_color(t.pyrite)
                                                .opacity(1.0)
                                        })
                                        .active(|s| s.bg(t.surface_active))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .tooltip(studio_tooltip(t, "Pop out image preview"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let bridge = this.bridge.clone();
                                            let data = preview_popout.clone();
                                            open_image_preview_window(data, bridge, cx);
                                        }))
                                        .child(icon(StudioIcon::PopOut, ICON_XS, t.ink_bright)),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .min_w_0()
                                .overflow_hidden()
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(div().min_w_0().truncate().child(dims))
                                .child(div().min_w_0().truncate().child(size_lbl)),
                        )
                })),
        )
    }

    pub(super) fn render_pending_file_tray(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.pending_files.is_empty() {
            return None;
        }
        let items: Vec<_> = self.pending_files.to_vec();
        Some(
            div()
                .id("composer-file-tray")
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_2))
                .children(items.into_iter().enumerate().map(|(idx, att)| {
                    let remove_id = att.id.clone();
                    let size_lbl = att.formatted_size();
                    div()
                        .id(("pending-file-chip", idx))
                        .h(px(26.0))
                        .max_w(px(280.0))
                        .pl(px(SPACE_2))
                        .pr(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.grid_major)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .tooltip(studio_tooltip(t, att.display_path.clone()))
                        .child(
                            div()
                                .flex_shrink_0()
                                .px(px(4.0))
                                .py(px(1.0))
                                .rounded(px(RADIUS_1))
                                .bg(t.well)
                                .border_1()
                                .border_color(t.grid_minor)
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.pyrite)
                                .child(att.ext),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_bright)
                                .child(att.name),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(size_lbl),
                        )
                        .child(
                            div()
                                .id(("pending-file-remove", idx))
                                .flex_shrink_0()
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(RADIUS_1))
                                .hover(|s| s.bg(t.err_well))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .tooltip(studio_tooltip(t, "Remove file"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.remove_pending_file(&remove_id, cx);
                                }))
                                .child(icon(StudioIcon::Close, ICON_XS, t.ink_secondary)),
                        )
                })),
        )
    }

    pub(super) fn render_pending_snippet_tray(
        &self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.pending_snippets.is_empty() {
            return None;
        }
        let items: Vec<_> = self.pending_snippets.to_vec();
        Some(
            div()
                .id("composer-snippet-tray")
                .w_full()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_2))
                .children(items.into_iter().enumerate().map(|(idx, snip)| {
                    let remove_id = snip.id.clone();
                    let preview_name = snip.filename.clone();
                    let preview_content = snip.content.clone();
                    let meta = format!(
                        "{} · {} lines",
                        format_byte_size(snip.byte_size),
                        snip.line_count
                    );
                    div()
                        .id(("pending-snippet-chip", idx))
                        .h(px(26.0))
                        .pl(px(SPACE_2))
                        .pr(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.grid_major)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .child(icon(StudioIcon::File, ICON_SM, t.pyrite))
                        .child(
                            div()
                                .id(("pending-snippet-preview", idx))
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.85))
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| {
                                        b.open_inline_preview(
                                            preview_name.clone(),
                                            preview_content.clone(),
                                            Some("text".into()),
                                            cx,
                                        );
                                    });
                                }))
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_bright)
                                        .child(snip.filename),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(meta),
                                ),
                        )
                        .child(
                            div()
                                .id(("pending-snippet-remove", idx))
                                .w(px(18.0))
                                .h(px(18.0))
                                .rounded(px(RADIUS_1))
                                .hover(|s| s.bg(t.err_well))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_center()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending_snippets.retain(|s| s.id != remove_id);
                                    cx.notify();
                                }))
                                .child(icon(StudioIcon::Close, ICON_XS, t.ink_secondary)),
                        )
                })),
        )
    }
}
