use super::*;

/// Normalize a workspace-relative artifact path into a canonical dedup key so
/// `./apps/skarn-gpui/src/updates.rs`, `apps\skarn-gpui\src\updates.rs:42`,
/// and `apps/skarn-gpui/src/updates.rs` always collapse to one entry.
pub(super) fn canonical_artifact_key(rel_path: &str) -> String {
    let norm = rel_path.trim().replace('\\', "/");
    let norm = norm.strip_prefix("//?/").unwrap_or(&norm);
    let norm = norm.strip_prefix("./").unwrap_or(norm);
    let norm = crate::runtime_bridge::strip_line_col_suffix(norm).trim();
    norm.to_ascii_lowercase()
}

/// Collapse file/PDF artifact lists by default whenever code/text files are present
/// or more than 3 PDFs are referenced (inline image thumbnail cards remain visible).
pub(super) fn should_collapse_artifact_files_by_default(files: &[ResolvedWorkspaceFile]) -> bool {
    let has_non_pdf = files.iter().any(|(rel, _, _)| !is_pdf_path(rel));
    has_non_pdf || files.len() > 3
}

/// Return display titles for artifact file rows, showing the full relative path
/// when two distinct files share the same basename (e.g. `apps/skarn-gpui/src/updates.rs`
/// vs `crates/skarn-ai/src/updates.rs`).
pub(super) fn disambiguated_artifact_titles(files: &[ResolvedWorkspaceFile]) -> Vec<String> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (rel, _, _) in files {
        let leaf = leaf_filename(rel).to_ascii_lowercase();
        *counts.entry(leaf).or_insert(0) += 1;
    }
    files
        .iter()
        .map(|(rel, _, _)| {
            let leaf = leaf_filename(rel);
            if counts.get(&leaf.to_ascii_lowercase()).copied().unwrap_or(0) > 1 {
                rel.clone()
            } else {
                leaf.to_string()
            }
        })
        .collect()
}

impl TranscriptView {
    pub(super) fn sync_workspace_image_cache(
        &mut self,
        ws_root: Option<String>,
        tree_rev: u64,
        session_id: Option<String>,
        window: &mut Window,
    ) {
        if self.workspace_image_root != ws_root
            || self.workspace_image_tree_rev != tree_rev
            || self.workspace_image_session_id != session_id
        {
            self.workspace_image_root = ws_root;
            self.workspace_image_tree_rev = tree_rev;
            self.workspace_image_session_id = session_id;
            for (_, entry) in self.workspace_image_cache.clear() {
                if let Ok(img) = entry {
                    drop_render_image_in_window(img.render_image, window);
                }
            }
            self.workspace_image_inflight.clear();
        }
    }

    fn ensure_workspace_image_loaded(
        &mut self,
        rel_path: String,
        abs_path: std::path::PathBuf,
        cx: &mut Context<Self>,
    ) {
        if self.workspace_image_cache.contains_key(&rel_path)
            || self.workspace_image_inflight.contains(&rel_path)
        {
            return;
        }
        let expected_root = self.workspace_image_root.clone();
        let expected_rev = self.workspace_image_tree_rev;
        let expected_session = self.workspace_image_session_id.clone();
        let id_seed = format!("artifact-{expected_rev}-{rel_path}");
        self.workspace_image_inflight.insert(rel_path.clone());
        let weak = cx.weak_entity();
        cx.spawn(async move |_, app| {
            let result = app
                .background_executor()
                .spawn(async move {
                    load_decoded_image_from_path(&abs_path, &id_seed, THUMBNAIL_MAX_EDGE_PX)
                })
                .await;
            let _ = weak.update(app, |this, cx| {
                this.workspace_image_inflight.remove(&rel_path);
                if this.workspace_image_root != expected_root
                    || this.workspace_image_tree_rev != expected_rev
                    || this.workspace_image_session_id != expected_session
                {
                    if let Ok(stale) = result {
                        drop_render_image(stale.render_image, cx);
                    }
                    return;
                }
                let evicted = this.workspace_image_cache.insert(rel_path, result);
                for (_, old) in evicted {
                    if let Ok(img) = old {
                        drop_render_image(img.render_image, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn collect_referenced_artifacts(
        &self,
        prose: &str,
        work: Option<&TurnWorkSummaryData>,
    ) -> (Vec<ResolvedWorkspaceFile>, Vec<ResolvedWorkspaceFile>) {
        let mut candidates = extract_referenced_local_paths(prose);
        let mut changed_paths = HashSet::new();
        if let Some(w) = work {
            for fc in &w.file_changes {
                let norm = fc.path.replace('\\', "/");
                if is_image_preview_path(&norm) || is_pdf_path(&norm) {
                    candidates.push(norm.clone());
                }
                changed_paths.insert(norm.to_ascii_lowercase());
            }
        }
        if candidates.is_empty() {
            return (Vec::new(), Vec::new());
        }

        let mut cache = self
            .file_resolve_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let mut seen = HashSet::new();
        let mut images = Vec::new();
        let mut files = Vec::new();
        for raw in candidates {
            let Some(resolved) = cache.resolve_with_meta(&raw) else {
                continue;
            };
            let key = canonical_artifact_key(&resolved.0);
            if !seen.insert(key.clone()) {
                continue;
            }
            if is_image_preview_path(&resolved.0) {
                if images.len() < 6 {
                    images.push(resolved);
                }
            } else if (is_pdf_path(&resolved.0) || !changed_paths.contains(&key))
                && files.len() < 12
            {
                files.push(resolved);
            }
        }
        (images, files)
    }

    pub(super) fn render_referenced_artifacts_strip(
        &mut self,
        scope_id: &str,
        prose: &str,
        work: Option<&TurnWorkSummaryData>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let (images, files) = self.collect_referenced_artifacts(prose, work);
        if images.is_empty() && files.is_empty() {
            return None;
        }
        let in_editor = self.in_editor;
        let mut section = div()
            .id(SharedString::from(format!("artifacts-{scope_id}")))
            .debug_selector(|| "transcript-artifacts-strip".to_string())
            .w_full()
            .flex()
            .flex_col()
            .gap(px(SPACE_2));

        if !images.is_empty() {
            let mut img_cards = Vec::with_capacity(images.len());
            for (ix, (rel_path, abs_path, size_bytes)) in images.into_iter().enumerate() {
                self.ensure_workspace_image_loaded(rel_path.clone(), abs_path.clone(), cx);
                let cached = self.workspace_image_cache.get_touch(&rel_path).cloned();
                let filename = leaf_filename(&rel_path).to_string();
                let rel_open = rel_path.clone();
                let abs_ext = abs_path.clone();
                let abs_reveal = abs_path.clone();
                let abs_popout = abs_path.clone();
                let seed_popout = format!("artifact-popout-{rel_path}");
                let meta_text = match &cached {
                    Some(Ok(data)) => data.metadata_label(),
                    Some(Err(_)) => {
                        format!(
                            "{} · preview unavailable",
                            format_file_size_bytes(size_bytes)
                        )
                    }
                    None => format!("{} · loading…", format_file_size_bytes(size_bytes)),
                };
                let has_popout = matches!(&cached, Some(Ok(_)));
                let preview_surface = match cached {
                    Some(Ok(data)) => img(data.render_image)
                        .w_full()
                        .h_full()
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    Some(Err(_)) => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(StudioIcon::Image, ICON_MD, t.ink_muted))
                        .into_any_element(),
                    None => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon(StudioIcon::Image, ICON_MD, t.ink_muted))
                        .into_any_element(),
                };
                img_cards.push(
                    div()
                        .id(SharedString::from(format!("artifact-img-{scope_id}-{ix}")))
                        .debug_selector(|| "transcript-artifact-image".to_string())
                        .w(px(220.0))
                        .min_w_0()
                        .overflow_hidden()
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .border_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "artifact-img-open-{scope_id}-{ix}"
                                )))
                                .h(px(124.0))
                                .w_full()
                                .bg(t.well)
                                .border_b_1()
                                .border_color(t.grid_minor)
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| {
                                        if in_editor {
                                            b.open_file_tab(&rel_open, cx);
                                        } else {
                                            b.open_file_preview(
                                                &rel_open,
                                                false,
                                                FilePreviewMode::Preview,
                                                cx,
                                            );
                                        }
                                    });
                                }))
                                .child(preview_surface),
                        )
                        .child(
                            div()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_1))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(1.0))
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(TYPE_META))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.ink_primary)
                                                .child(filename),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .font_features(tabular_nums())
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(meta_text),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_HALF))
                                        .when(has_popout, |row| {
                                            row.child(
                                                StudioButton::icon_only(
                                                    SharedString::from(format!(
                                                        "artifact-img-popout-{scope_id}-{ix}"
                                                    )),
                                                    t,
                                                    StudioIcon::PopOut,
                                                    22.0,
                                                    t.ink_muted,
                                                    t.surface_hover,
                                                )
                                                .tooltip(studio_tooltip(t, "Pop out image"))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let path = abs_popout.clone();
                                                    let seed = seed_popout.clone();
                                                    let bridge = this.bridge.clone();
                                                    cx.spawn(async move |_, app| {
                                                        let loaded = app
                                                            .background_executor()
                                                            .spawn(async move {
                                                                load_decoded_image_from_path(
                                                                    &path,
                                                                    &seed,
                                                                    PREVIEW_MAX_EDGE_PX,
                                                                )
                                                            })
                                                            .await;
                                                        if let Ok(decoded) = loaded {
                                                            let preview = decoded.to_preview_data();
                                                            app.update(|cx| {
                                                                open_image_preview_window(
                                                                    preview, bridge, cx,
                                                                );
                                                            });
                                                        }
                                                    })
                                                    .detach();
                                                })),
                                            )
                                        })
                                        .child(
                                            StudioButton::icon_only(
                                                SharedString::from(format!(
                                                    "artifact-img-ext-{scope_id}-{ix}"
                                                )),
                                                t,
                                                StudioIcon::ArrowRight,
                                                22.0,
                                                t.ink_muted,
                                                t.surface_hover,
                                            )
                                            .tooltip(studio_tooltip(t, "Open externally"))
                                            .on_click(
                                                move |_, _, _| {
                                                    open_file_externally(&abs_ext);
                                                },
                                            ),
                                        )
                                        .child(
                                            StudioButton::icon_only(
                                                SharedString::from(format!(
                                                    "artifact-img-reveal-{scope_id}-{ix}"
                                                )),
                                                t,
                                                StudioIcon::Folder,
                                                22.0,
                                                t.ink_muted,
                                                t.surface_hover,
                                            )
                                            .tooltip(studio_tooltip(t, "Reveal in folder"))
                                            .on_click(
                                                move |_, _, _| {
                                                    reveal_in_file_explorer(&abs_reveal);
                                                },
                                            ),
                                        ),
                                ),
                        ),
                );
            }
            section = section.child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .gap(px(SPACE_2))
                    .children(img_cards),
            );
        }

        if !files.is_empty() {
            let all_pdfs = files.iter().all(|(rel, _, _)| is_pdf_path(rel));
            let collapsed_by_default = should_collapse_artifact_files_by_default(&files);
            let strip_key = scope_id.to_string();
            let is_expanded = if collapsed_by_default {
                self.expanded_artifact_strips.contains(&strip_key)
            } else {
                !self.expanded_artifact_strips.contains(&strip_key)
            };
            let total_add = work.map(TurnWorkSummaryData::total_additions).unwrap_or(0);
            let total_del = work.map(TurnWorkSummaryData::total_deletions).unwrap_or(0);
            let has_diff_stats = !all_pdfs && (total_add > 0 || total_del > 0);
            let header_label = match (all_pdfs, files.len(), has_diff_stats) {
                (true, 1, _) => "1 PDF referenced".to_string(),
                (true, n, _) => format!("{n} PDFs referenced"),
                (false, 1, true) => format!("1 file · +{total_add} -{total_del}"),
                (false, n, true) => format!("{n} files · +{total_add} -{total_del}"),
                (false, 1, false) => "1 file referenced".to_string(),
                (false, n, false) => format!("{n} files referenced"),
            };
            let display_titles = disambiguated_artifact_titles(&files);
            let rows: Vec<AnyElement> = if is_expanded {
                files
                    .into_iter()
                    .zip(display_titles)
                    .enumerate()
                    .map(|(ix, ((rel_path, abs_path, size_bytes), display_title))| {
                        let is_pdf = is_pdf_path(&rel_path);
                        let parent_dir = if display_title.contains('/') {
                            String::new()
                        } else {
                            rel_path
                                .rsplit_once('/')
                                .map(|(d, _)| d)
                                .unwrap_or("")
                                .to_string()
                        };
                        let detail = if parent_dir.is_empty() {
                            format_file_size_bytes(size_bytes)
                        } else {
                            format!("{parent_dir} · {}", format_file_size_bytes(size_bytes))
                        };
                        let rel_row = rel_path.clone();
                        let rel_btn = rel_path;
                        let abs_ext = abs_path.clone();
                        let abs_reveal = abs_path;
                        div()
                            .id(SharedString::from(format!("artifact-file-{scope_id}-{ix}")))
                            .debug_selector(|| "transcript-artifact-file".to_string())
                            .w_full()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .rounded(px(RADIUS_2))
                            .hover(|s| s.bg(t.surface_hover))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .id(SharedString::from(format!(
                                        "artifact-file-link-{scope_id}-{ix}"
                                    )))
                                    .flex_1()
                                    .min_w_0()
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            if in_editor {
                                                b.open_file_tab(&rel_row, cx);
                                            } else {
                                                b.open_file_preview(
                                                    &rel_row,
                                                    false,
                                                    FilePreviewMode::Preview,
                                                    cx,
                                                );
                                            }
                                        });
                                    }))
                                    .child(icon(
                                        StudioIcon::File,
                                        ICON_SM,
                                        if is_pdf { t.pyrite } else { t.ink_muted },
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.0))
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(t.ink_primary)
                                                    .child(display_title),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .font_family(FONT_MONO)
                                                    .font_features(tabular_nums())
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(detail),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        StudioButton::new(
                                            SharedString::from(format!(
                                                "artifact-file-open-{scope_id}-{ix}"
                                            )),
                                            "Open",
                                            t,
                                            ButtonVariant::Hairline,
                                            None,
                                            false,
                                        )
                                        .h(px(22.0))
                                        .px(px(SPACE_2))
                                        .text_size(px(TYPE_BADGE))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    if in_editor {
                                                        b.open_file_tab(&rel_btn, cx);
                                                    } else {
                                                        b.open_file_preview(
                                                            &rel_btn,
                                                            false,
                                                            FilePreviewMode::Preview,
                                                            cx,
                                                        );
                                                    }
                                                });
                                            }),
                                        ),
                                    )
                                    .child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "artifact-file-ext-{scope_id}-{ix}"
                                            )),
                                            t,
                                            StudioIcon::PopOut,
                                            22.0,
                                            t.ink_muted,
                                            t.surface_hover,
                                        )
                                        .tooltip(studio_tooltip(t, "Open externally"))
                                        .on_click(
                                            move |_, _, _| {
                                                open_file_externally(&abs_ext);
                                            },
                                        ),
                                    )
                                    .child(
                                        StudioButton::icon_only(
                                            SharedString::from(format!(
                                                "artifact-file-reveal-{scope_id}-{ix}"
                                            )),
                                            t,
                                            StudioIcon::Folder,
                                            22.0,
                                            t.ink_muted,
                                            t.surface_hover,
                                        )
                                        .tooltip(studio_tooltip(t, "Reveal in folder"))
                                        .on_click(
                                            move |_, _, _| {
                                                reveal_in_file_explorer(&abs_reveal);
                                            },
                                        ),
                                    ),
                            )
                            .into_any_element()
                    })
                    .collect()
            } else {
                Vec::new()
            };

            let toggle_key = strip_key;
            section = section.child(
                div()
                    .w_full()
                    .rounded(px(RADIUS_SM))
                    .when(is_expanded, |el| {
                        el.bg(t.surface)
                            .border_1()
                            .border_color(t.grid_minor)
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "artifact-files-toggle-{scope_id}"
                            )))
                            .debug_selector(|| "transcript-artifacts-toggle".to_string())
                            .h(px(24.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .cursor_pointer()
                            .hover(|s| s.bg(t.faint))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.expanded_artifact_strips.remove(&toggle_key) {
                                    this.expanded_artifact_strips.insert(toggle_key.clone());
                                }
                                cx.notify();
                            }))
                            .child(icon(
                                if is_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                ICON_XS,
                                t.ink_muted,
                            ))
                            .child(icon(StudioIcon::Files, ICON_XS, t.ink_muted))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(t.ink_secondary)
                                    .child(header_label),
                            ),
                    )
                    .when(is_expanded, |el| el.children(rows)),
            );
        }

        Some(section.into_any_element())
    }
}
