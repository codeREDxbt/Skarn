//! Virtualized Studio v3 Unified Diff Viewer (`gpui::uniform_list`).
//!
//! Renders structured `skarn_git::FileDiff` hunks (or parsed unified diff text)
//! with `CommitMono` `tabular-nums` old/new line-number gutters, restrained
//! mineral add/remove line tints (zero neon), and `@@ ... @@` hunk headers.

use std::ops::Range;

use gpui::{div, prelude::*, px, uniform_list, AnyElement, FontWeight, SharedString};

use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, SPACE_1, SPACE_2, SPACE_3, SPACE_HALF,
    TYPE_BADGE, TYPE_META, TYPE_UI,
};
use crate::ui::{StudioEmptyState, StudioIcon};

/// One flattened virtualized row rendered inside the Unified Diff Viewer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum DiffRow {
    HunkHeader(String),
    Line {
        origin: char,
        old_no: Option<u32>,
        new_no: Option<u32>,
        content: String,
    },
    Notice(String),
}

/// Flatten a `skarn_git::FileDiff` into virtualized `DiffRow`s.
pub fn flatten_file_diff(diff: &skarn_git::FileDiff) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    for hunk in &diff.hunks {
        rows.push(DiffRow::HunkHeader(format!(
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        )));
        for line in &hunk.lines {
            rows.push(DiffRow::Line {
                origin: line.origin,
                old_no: line.old_no,
                new_no: line.new_no,
                content: line.content.clone(),
            });
        }
    }
    if diff.truncated {
        rows.push(DiffRow::Notice(
            "Diff truncated: file is too large or binary to show in full.".to_string(),
        ));
    }
    rows
}

/// Parse raw unified diff text (e.g. from `GitDiffReady` event) into `DiffRow`s.
pub fn parse_unified_diff(unified: &str) -> Vec<DiffRow> {
    let mut rows = Vec::new();
    let mut old_line = 0u32;
    let mut new_line = 0u32;

    for raw in unified.lines() {
        if raw.starts_with("--- ") || raw.starts_with("+++ ") || raw.starts_with("diff --git") {
            continue;
        }
        if raw.starts_with("@@") {
            if let Some((o, n)) = parse_hunk_starts(raw) {
                old_line = o;
                new_line = n;
            }
            rows.push(DiffRow::HunkHeader(raw.to_string()));
            continue;
        }
        if let Some(content) = raw.strip_prefix('+') {
            rows.push(DiffRow::Line {
                origin: '+',
                old_no: None,
                new_no: Some(new_line),
                content: content.to_string(),
            });
            new_line = new_line.saturating_add(1);
        } else if let Some(content) = raw.strip_prefix('-') {
            rows.push(DiffRow::Line {
                origin: '-',
                old_no: Some(old_line),
                new_no: None,
                content: content.to_string(),
            });
            old_line = old_line.saturating_add(1);
        } else if let Some(content) = raw.strip_prefix(' ') {
            rows.push(DiffRow::Line {
                origin: ' ',
                old_no: Some(old_line),
                new_no: Some(new_line),
                content: content.to_string(),
            });
            old_line = old_line.saturating_add(1);
            new_line = new_line.saturating_add(1);
        } else if raw.starts_with('\\') || raw.starts_with("[diff truncated") {
            rows.push(DiffRow::Notice(raw.to_string()));
        }
    }

    rows
}

fn parse_hunk_starts(header: &str) -> Option<(u32, u32)> {
    let body = header.strip_prefix("@@ -")?;
    let (old_part, rest) = body.split_once(" +")?;
    let old_start = old_part.split(',').next()?.parse::<u32>().ok()?;
    let new_part = rest.split(" @@").next()?;
    let new_start = new_part.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

/// Summary counts `(added, removed)` for the diff header badge.
pub fn diff_line_counts(rows: &[DiffRow]) -> (usize, usize) {
    let mut added = 0usize;
    let mut removed = 0usize;
    for row in rows {
        if let DiffRow::Line { origin, .. } = row {
            match origin {
                '+' => added += 1,
                '-' => removed += 1,
                _ => {}
            }
        }
    }
    (added, removed)
}

/// Render a full virtualized unified diff panel with header + mineral tints.
pub fn render_diff_panel(
    id_prefix: impl Into<SharedString>,
    path: &str,
    staged: bool,
    rows: Vec<DiffRow>,
    theme: StudioTheme,
    header_action: Option<AnyElement>,
) -> AnyElement {
    let prefix = id_prefix.into();
    let (added, removed) = diff_line_counts(&rows);

    div()
        .id((prefix.clone(), 0usize))
        .size_full()
        .bg(theme.well)
        .flex()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .h(px(34.0))
                .w_full()
                .flex_shrink_0()
                .px(px(SPACE_3))
                .bg(theme.surface)
                .border_b_1()
                .border_color(theme.grid_major)
                .flex()
                .items_center()
                .justify_between()
                .gap(px(SPACE_2))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .px(px(SPACE_1))
                                .py(px(SPACE_HALF))
                                .rounded(px(RADIUS_1))
                                .bg(if staged {
                                    theme.ok_well
                                } else {
                                    theme.elevated
                                })
                                .border_1()
                                .border_color(if staged { theme.ok } else { theme.grid_minor })
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if staged {
                                    theme.ok
                                } else {
                                    theme.ink_secondary
                                })
                                .child(if staged { "STAGED" } else { "WORKING" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_UI))
                                .text_color(theme.ink_bright)
                                .child(path.to_string()),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_2))
                        .flex_shrink_0()
                        .font_family(FONT_MONO)
                        .font_features(tabular_nums())
                        .text_size(px(TYPE_META))
                        .child(div().text_color(theme.ok).child(format!("+{added}")))
                        .child(div().text_color(theme.err).child(format!("-{removed}")))
                        .when_some(header_action, |el, act| el.child(act)),
                ),
        )
        .child(render_diff_rows_only(prefix, rows, theme))
        .into_any_element()
}

/// Render only the virtualized diff rows (without a header bar) for embedding
/// inside `FilePreviewPaneView`'s `Preview | Diff` toggle.
pub fn render_diff_rows_only(
    id_prefix: impl Into<SharedString>,
    rows: Vec<DiffRow>,
    theme: StudioTheme,
) -> AnyElement {
    let prefix = id_prefix.into();
    let count = rows.len();
    if rows.is_empty() {
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(StudioEmptyState::render(
                theme,
                StudioIcon::Diff,
                "No differences",
                "This file matches its comparison baseline.",
                None,
            ))
            .into_any_element()
    } else {
        let mut max_line_no: u32 = 0;
        let mut max_chars: usize = 0;
        for row in &rows {
            match row {
                DiffRow::HunkHeader(h) | DiffRow::Notice(h) => {
                    max_chars = max_chars.max(h.chars().count());
                }
                DiffRow::Line {
                    old_no,
                    new_no,
                    content,
                    ..
                } => {
                    if let Some(n) = old_no {
                        max_line_no = max_line_no.max(*n);
                    }
                    if let Some(n) = new_no {
                        max_line_no = max_line_no.max(*n);
                    }
                    max_chars = max_chars.max(content.chars().count());
                }
            }
        }
        let gutter_digits = if max_line_no >= 100_000 {
            6
        } else if max_line_no >= 10_000 {
            5
        } else {
            4
        };
        let gutter_w = match gutter_digits {
            6 => 104.0,
            5 => 92.0,
            _ => 76.0,
        };
        let min_row_w = gutter_w + 18.0 + 16.0 + (max_chars as f32 * 7.6) + 24.0;
        let list_id = SharedString::from(format!("{prefix}-rows"));
        let scroll_id = SharedString::from(format!("{prefix}-rows-scroll"));
        div()
            .id(scroll_id)
            .flex_1()
            .min_h_0()
            .min_w_0()
            .w_full()
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .child(
                uniform_list(list_id, count, move |range: Range<usize>, _window, _cx| {
                    range
                        .map(|idx| render_diff_row(&rows[idx], theme, gutter_digits, gutter_w))
                        .collect()
                })
                .h_full()
                .min_w_full()
                .w(px(min_row_w)),
            )
            .into_any_element()
    }
}

fn render_diff_row(
    row: &DiffRow,
    t: StudioTheme,
    gutter_digits: usize,
    gutter_w: f32,
) -> AnyElement {
    match row {
        DiffRow::HunkHeader(header) => div()
            .w_full()
            .min_w_0()
            .h(px(22.0))
            .px(px(SPACE_3))
            .bg(t.diff_hunk_bg)
            .border_b_1()
            .border_color(t.grid_minor)
            .flex()
            .items_center()
            .whitespace_nowrap()
            .font_family(FONT_MONO)
            .font_features(tabular_nums())
            .text_size(px(TYPE_META))
            .text_color(t.diff_hunk_ink)
            .child(header.clone())
            .into_any_element(),
        DiffRow::Notice(msg) => div()
            .w_full()
            .min_w_0()
            .h(px(22.0))
            .px(px(SPACE_3))
            .bg(t.surface)
            .flex()
            .items_center()
            .whitespace_nowrap()
            .font_family(FONT_MONO)
            .text_size(px(TYPE_META))
            .text_color(t.ink_muted)
            .child(msg.clone())
            .into_any_element(),
        DiffRow::Line {
            origin,
            old_no,
            new_no,
            content,
        } => {
            let (row_bg, gutter_bg, marker_color, text_color) = match origin {
                '+' => (t.diff_add_bg, t.diff_add_gutter, t.ok, t.ink_bright),
                '-' => (t.diff_rem_bg, t.diff_rem_gutter, t.err, t.ink_primary),
                _ => (t.well, t.ground, t.ink_disabled, t.ink_secondary),
            };
            let old_str = old_no
                .map(|n| format!("{n:>width$}", width = gutter_digits))
                .unwrap_or_else(|| " ".repeat(gutter_digits));
            let new_str = new_no
                .map(|n| format!("{n:>width$}", width = gutter_digits))
                .unwrap_or_else(|| " ".repeat(gutter_digits));
            div()
                .w_full()
                .h(px(20.0))
                .bg(row_bg)
                .flex()
                .items_center()
                .font_family(FONT_MONO)
                .font_features(tabular_nums())
                .text_size(px(TYPE_UI))
                .child(
                    div()
                        .w(px(gutter_w))
                        .h_full()
                        .flex_shrink_0()
                        .px(px(SPACE_2))
                        .bg(gutter_bg)
                        .border_r_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .items_center()
                        .justify_between()
                        .text_size(px(TYPE_BADGE))
                        .text_color(t.editor_gutter_ink)
                        .child(old_str)
                        .child(new_str),
                )
                .child(
                    div()
                        .w(px(18.0))
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(marker_color)
                        .child(origin.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pr(px(SPACE_3))
                        .whitespace_nowrap()
                        .text_color(text_color)
                        .child(if content.is_empty() {
                            " ".to_string()
                        } else {
                            content.clone()
                        }),
                )
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeVariant;

    #[test]
    fn parses_unified_diff_hunks_and_line_numbers() {
        let sample = "\
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,2 +10,3 @@
 fn foo() {
-    let a = 1;
+    let a = 2;
+    let b = 3;
";
        let rows = parse_unified_diff(sample);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0], DiffRow::HunkHeader("@@ -10,2 +10,3 @@".into()));
        assert_eq!(
            rows[1],
            DiffRow::Line {
                origin: ' ',
                old_no: Some(10),
                new_no: Some(10),
                content: "fn foo() {".into(),
            }
        );
        assert_eq!(diff_line_counts(&rows), (2, 1));
    }

    #[test]
    fn mineral_diff_tokens_stay_distinct_across_all_themes() {
        for variant in ThemeVariant::ALL {
            let t = variant.palette();
            assert_ne!(t.diff_add_bg, t.diff_rem_bg);
            assert_ne!(t.diff_add_gutter, t.diff_rem_gutter);
            assert_ne!(t.diff_hunk_bg, t.well);
            assert_ne!(t.editor_gutter_ink, t.editor_gutter_active);
            // Zero neon-saturated pure red/green guarantees
            assert!(t.diff_add_bg.a < 0.35);
            assert!(t.diff_rem_bg.a < 0.35);
        }
    }
}
