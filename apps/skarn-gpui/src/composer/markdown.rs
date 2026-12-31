use super::*;

/// Large-paste guard thresholds: pastes exceeding either limit attach as a compact snippet chip.
pub const LARGE_PASTE_MAX_BYTES: usize = 32 * 1024;
pub const LARGE_PASTE_MAX_LINES: usize = 400;

/// Active fenced code block context at a byte cursor offset inside the composer buffer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FenceCursorState {
    pub fence_char: char,
    pub fence_len: usize,
    pub lang: Option<String>,
    pub is_on_closing_line: bool,
}

/// Determine whether `cursor` is currently inside an open fenced code block (` ``` ` or `~~~`).
pub fn cursor_fence_state(text: &str, cursor: usize) -> Option<FenceCursorState> {
    let safe_cursor = cursor.min(text.len());
    let mut open_fence: Option<(char, usize, Option<String>)> = None;
    let mut offset = 0usize;

    for raw_line in text.split('\n') {
        let line_start = offset;
        let line_end = offset + raw_line.len();
        let trimmed = raw_line.trim_start();

        let is_closing = open_fence.as_ref().is_some_and(|(ch, flen, _)| {
            let count = trimmed.chars().take_while(|&c| c == *ch).count();
            count >= *flen && trimmed[count * ch.len_utf8()..].trim().is_empty()
        });

        let is_opening = open_fence.is_none() && {
            trimmed.chars().next().is_some_and(|ch| {
                if !matches!(ch, '`' | '~') {
                    return false;
                }
                let count = trimmed.chars().take_while(|&c| c == ch).count();
                if count < 3 {
                    return false;
                }
                let info = &trimmed[count * ch.len_utf8()..];
                ch != '`' || !info.contains('`')
            })
        };

        if safe_cursor >= line_start && safe_cursor <= line_end {
            if let Some((ch, flen, lang)) = open_fence {
                return Some(FenceCursorState {
                    fence_char: ch,
                    fence_len: flen,
                    lang,
                    is_on_closing_line: is_closing,
                });
            }
            return None;
        }

        if is_closing {
            open_fence = None;
        } else if is_opening {
            let ch = trimmed.chars().next().unwrap();
            let count = trimmed.chars().take_while(|&c| c == ch).count();
            let info = trimmed[count * ch.len_utf8()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            open_fence = Some((ch, count, (!info.is_empty()).then_some(info)));
        }

        offset = line_end + 1;
    }

    open_fence.map(|(ch, flen, lang)| FenceCursorState {
        fence_char: ch,
        fence_len: flen,
        lang,
        is_on_closing_line: false,
    })
}

/// Returns `true` if `text` already contains a fenced code block opening marker.
fn contains_code_fence(text: &str) -> bool {
    text.lines().any(|line| {
        let trimmed = line.trim_start();
        let Some(ch) = trimmed.chars().next() else {
            return false;
        };
        if !matches!(ch, '`' | '~') {
            return false;
        }
        let count = trimmed.chars().take_while(|&c| c == ch).count();
        count >= 3 && (ch != '`' || !trimmed[count * ch.len_utf8()..].contains('`'))
    })
}

/// High-confidence heuristic detecting whether a multi-line plain-text paste is source code or
/// a shell script, returning an unambiguous language tag when clear.
pub fn detect_code_or_script_language(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    let non_empty_lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty_lines.len() < 3 || contains_code_fence(trimmed) {
        return None;
    }

    // 1. Shebang detection (highest confidence).
    let first = non_empty_lines[0];
    if let Some(sb) = first.strip_prefix("#!") {
        let low = sb.to_ascii_lowercase();
        if low.contains("python") {
            return Some("python");
        }
        if low.contains("pwsh") || low.contains("powershell") {
            return Some("powershell");
        }
        if low.contains("node") || low.contains("deno") || low.contains("bun") {
            return Some("js");
        }
        if low.contains("bash") || low.contains("zsh") || low.contains("/sh") {
            return Some("bash");
        }
    }

    // 2. Valid multi-line JSON object/array.
    if ((first.starts_with('{') && trimmed.ends_with('}'))
        || (first.starts_with('[') && trimmed.ends_with(']')))
        && serde_json::from_str::<serde_json::Value>(trimmed).is_ok()
    {
        return Some("json");
    }

    let mut rust_score = 0i32;
    let mut ts_score = 0i32;
    let mut py_score = 0i32;
    let mut ps_score = 0i32;
    let mut sh_score = 0i32;
    let mut sql_score = 0i32;
    let mut go_score = 0i32;

    for line in &non_empty_lines {
        let low = line.to_ascii_lowercase();

        // Rust
        if line.starts_with("fn ")
            || line.starts_with("pub fn ")
            || line.starts_with("pub async fn ")
            || line.starts_with("async fn ")
            || line.starts_with("let mut ")
            || line.starts_with("impl ")
            || line.starts_with("pub struct ")
            || line.starts_with("struct ")
            || line.starts_with("enum ")
            || line.starts_with("#[derive")
            || line.contains("println!(")
            || line.contains("-> Result<")
            || line.starts_with("use std::")
            || line.starts_with("use crate::")
        {
            rust_score += 2;
        }
        if line.starts_with("let ") && line.ends_with(';') {
            rust_score += 1;
        }

        // TypeScript / JavaScript
        if line.starts_with("import ") && line.contains(" from ")
            || line.starts_with("export const ")
            || line.starts_with("export function ")
            || line.starts_with("export default ")
            || line.starts_with("interface ")
            || line.starts_with("async function ")
            || line.contains("console.log(")
            || line.contains("=> {")
        {
            ts_score += 2;
        }
        if (line.starts_with("const ") || line.starts_with("let ")) && line.ends_with(';') {
            ts_score += 1;
        }

        // Python
        if (line.starts_with("def ") && line.ends_with(':'))
            || (line.starts_with("async def ") && line.ends_with(':'))
            || (line.starts_with("class ") && line.ends_with(':'))
            || (line.starts_with("elif ") && line.ends_with(':'))
            || line.starts_with("if __name__ ==")
            || (line.starts_with("from ") && line.contains(" import "))
            || line.starts_with("except ")
            || line.contains("print(")
        {
            py_score += 2;
        }

        // PowerShell
        if line.starts_with("Get-")
            || line.starts_with("Set-")
            || line.starts_with("New-")
            || line.starts_with("Remove-")
            || line.starts_with("Invoke-")
            || line.starts_with("Write-Host")
            || line.starts_with("Write-Output")
            || line.starts_with("param(")
            || line.starts_with("Param(")
            || line.contains("| Select-Object")
            || line.contains("| ForEach-Object")
            || line.contains("| Where-Object")
            || (line.starts_with('$') && line.contains(" = "))
        {
            ps_score += 2;
        }

        // Bash / POSIX shell
        if line.starts_with("set -e")
            || line.starts_with("export ")
            || line.starts_with("chmod ")
            || line.starts_with("mkdir -p ")
            || line.starts_with("sudo ")
            || line.starts_with("echo ")
            || line.starts_with("curl ")
            || line.starts_with("cd ")
            || line.contains(" | grep ")
            || line.contains(" | awk ")
            || line.contains(" | sed ")
            || line.contains(" && ")
            || line.starts_with("if [")
            || *line == "fi"
            || *line == "done"
        {
            sh_score += 2;
        }

        // SQL
        if low.starts_with("select ")
            || low.starts_with("insert into ")
            || low.starts_with("update ")
            || low.starts_with("delete from ")
            || low.starts_with("create table ")
            || low.starts_with("alter table ")
            || low.starts_with("from ")
            || low.starts_with("where ")
            || low.starts_with("inner join ")
            || low.starts_with("left join ")
            || low.starts_with("order by ")
            || low.starts_with("group by ")
        {
            sql_score += 2;
        }

        // Go
        if line.starts_with("package ")
            || line.starts_with("func ")
            || line.starts_with("import (")
            || line.contains(" := ")
            || line.contains("fmt.Print")
        {
            go_score += 2;
        }
    }

    let mut ranked = [
        ("rust", rust_score),
        ("ts", ts_score),
        ("python", py_score),
        ("powershell", ps_score),
        ("bash", sh_score),
        ("sql", sql_score),
        ("go", go_score),
    ];
    ranked.sort_by_key(|a| std::cmp::Reverse(a.1));
    let (best_lang, best_score) = ranked[0];
    let second_score = ranked[1].1;

    if best_score >= 4 || (best_score >= 2 && best_score > second_score) {
        Some(best_lang)
    } else {
        None
    }
}

/// Build live Typora/T3-style GPUI `TextRun`s for a single composer line while keeping
/// the underlying buffer as exact verbatim Markdown.
///
/// Rules:
/// - Inside fenced code blocks: `CommitMono` + subtle syntax highlighting + matte code well.
/// - ATX headings: bold bright text; `#` marker dimmed unless caret is on the line.
/// - List markers (`- `, `* `, `+ `, `1. `): subtle pyrite accent.
/// - Inline code (`` `...` ``): `CommitMono`, matte well, `FontStyle::Normal`.
/// - `@file` mentions: NEVER italic-mangled (even with `__test__` / `_build`).
/// - Bold (`**...**`): `FontWeight::BOLD` (700).
/// - Italic (`*...*` ONLY): NEVER matches intraword `_` like `snake_case`, `node_modules`, `_build`.
pub fn build_composer_line_runs(
    line: &str,
    line_start: usize,
    cursor: usize,
    fence_lang: Option<Option<&str>>,
    is_fence_delim: bool,
    base_font: &Font,
    theme: StudioTheme,
) -> Vec<TextRun> {
    if line.is_empty() {
        return Vec::new();
    }
    let line_end = line_start + line.len();
    let caret_on_line = cursor >= line_start && cursor <= line_end;
    let well_bg = theme.surface;

    // Fence delimiter line (```lang or ~~~).
    if is_fence_delim {
        return vec![TextRun {
            len: line.len(),
            font: Font {
                family: FONT_MONO.into(),
                weight: FontWeight::MEDIUM,
                style: FontStyle::Normal,
                ..Default::default()
            },
            color: if caret_on_line {
                theme.pyrite
            } else {
                theme.ink_muted
            }
            .into(),
            background_color: Some(well_bg.into()),
            underline: None,
            strikethrough: None,
        }];
    }

    // Body line inside a fenced code/script block.
    if let Some(lang) = fence_lang {
        let mut runs = Vec::new();
        for (range, kind) in tokenize_code_line(lang, line) {
            let len = range.end - range.start;
            if len == 0 {
                continue;
            }
            runs.push(TextRun {
                len,
                font: Font {
                    family: FONT_MONO.into(),
                    weight: if kind == crate::markdown::SyntaxKind::Keyword {
                        FontWeight::BOLD
                    } else {
                        FontWeight::NORMAL
                    },
                    style: if kind == crate::markdown::SyntaxKind::Comment {
                        FontStyle::Italic
                    } else {
                        FontStyle::Normal
                    },
                    ..Default::default()
                },
                color: syntax_color(kind, theme).into(),
                background_color: Some(well_bg.into()),
                underline: None,
                strikethrough: None,
            });
        }
        return runs;
    }

    // Regular prose line: compute heading / list prefix first.
    let mut runs = Vec::new();
    let mut pos = 0usize;
    let mut line_base_weight = base_font.weight;
    let mut line_base_color = theme.ink_bright;

    // ATX heading (`# ` .. `###### `).
    let hash_count = line.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hash_count) && line.as_bytes().get(hash_count) == Some(&b' ') {
        let marker_end = hash_count + 1;
        runs.push(TextRun {
            len: marker_end,
            font: Font {
                family: FONT_MONO.into(),
                weight: FontWeight::SEMIBOLD,
                style: FontStyle::Normal,
                ..Default::default()
            },
            color: if caret_on_line {
                theme.pyrite
            } else {
                theme.ink_disabled
            }
            .into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
        pos = marker_end;
        line_base_weight = FontWeight::BOLD;
        line_base_color = theme.ink_bright;
    } else {
        // List marker (`- `, `* `, `+ `, `1. `, `2) `).
        let indent = line
            .bytes()
            .take_while(|b| *b == b' ' || *b == b'\t')
            .count();
        let rest = &line[indent..];
        let bullet_len =
            if rest.starts_with("- ") || rest.starts_with("* ") || rest.starts_with("+ ") {
                Some(2)
            } else {
                let digits = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
                if digits > 0
                    && (rest[digits..].starts_with(". ") || rest[digits..].starts_with(") "))
                {
                    Some(digits + 2)
                } else {
                    None
                }
            };
        if let Some(bl) = bullet_len {
            if indent > 0 {
                runs.push(TextRun {
                    len: indent,
                    font: base_font.clone(),
                    color: line_base_color.into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
            }
            runs.push(TextRun {
                len: bl,
                font: Font {
                    family: FONT_MONO.into(),
                    weight: FontWeight::SEMIBOLD,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                color: theme.pyrite.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
            pos = indent + bl;
        }
    }

    let push_plain = |runs: &mut Vec<TextRun>, len: usize, weight: FontWeight, italic: bool| {
        if len == 0 {
            return;
        }
        runs.push(TextRun {
            len,
            font: Font {
                family: FONT_UI.into(),
                weight,
                style: if italic {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            },
            color: line_base_color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    };

    let push_marker = |runs: &mut Vec<TextRun>, len: usize, active: bool| {
        if len == 0 {
            return;
        }
        runs.push(TextRun {
            len,
            font: Font {
                family: FONT_MONO.into(),
                weight: FontWeight::NORMAL,
                style: FontStyle::Normal,
                ..Default::default()
            },
            color: if active {
                theme.pyrite
            } else {
                theme.ink_disabled
            }
            .into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        });
    };

    let bytes = line.as_bytes();
    let mut plain_start = pos;

    while pos < bytes.len() {
        let b = bytes[pos];

        // 1. `@mention` token: protect completely from any inline formatting (`@src/__test__.rs`).
        if b == b'@'
            && (pos == 0 || {
                let prev = bytes[pos - 1];
                prev.is_ascii_whitespace() || matches!(prev, b'(' | b'[' | b'"')
            })
        {
            let mut end = pos + 1;
            while end < bytes.len() && !bytes[end].is_ascii_whitespace() {
                end += 1;
            }
            if end > pos + 1 {
                push_plain(&mut runs, pos - plain_start, line_base_weight, false);
                runs.push(TextRun {
                    len: end - pos,
                    font: Font {
                        family: FONT_MONO.into(),
                        weight: FontWeight::MEDIUM,
                        style: FontStyle::Normal,
                        ..Default::default()
                    },
                    color: theme.info.into(),
                    background_color: Some(theme.faint.into()),
                    underline: None,
                    strikethrough: None,
                });
                pos = end;
                plain_start = pos;
                continue;
            }
        }

        // 2. Inline code (`` `...` ``) -> CommitMono, matte well, always upright.
        if b == b'`' {
            if let Some(rel_close) = line[pos + 1..].find('`') {
                let close = pos + 1 + rel_close;
                let inner_len = close - (pos + 1);
                if inner_len > 0 {
                    let span_abs_s = line_start + pos;
                    let span_abs_e = line_start + close + 1;
                    let caret_in = cursor >= span_abs_s && cursor <= span_abs_e;
                    push_plain(&mut runs, pos - plain_start, line_base_weight, false);
                    push_marker(&mut runs, 1, caret_in);
                    runs.push(TextRun {
                        len: inner_len,
                        font: Font {
                            family: FONT_MONO.into(),
                            weight: FontWeight::NORMAL,
                            style: FontStyle::Normal,
                            ..Default::default()
                        },
                        color: theme.ink_bright.into(),
                        background_color: Some(theme.surface_3.into()),
                        underline: None,
                        strikethrough: None,
                    });
                    push_marker(&mut runs, 1, caret_in);
                    pos = close + 1;
                    plain_start = pos;
                    continue;
                }
            }
        }

        // 3. Bold (`**...**`).
        if b == b'*' && pos + 1 < bytes.len() && bytes[pos + 1] == b'*' {
            if let Some(rel_close) = line[pos + 2..].find("**") {
                let close = pos + 2 + rel_close;
                let inner_len = close - (pos + 2);
                if inner_len > 0 {
                    let span_abs_s = line_start + pos;
                    let span_abs_e = line_start + close + 2;
                    let caret_in = cursor >= span_abs_s && cursor <= span_abs_e;
                    push_plain(&mut runs, pos - plain_start, line_base_weight, false);
                    push_marker(&mut runs, 2, caret_in);
                    push_plain(&mut runs, inner_len, FontWeight::BOLD, false);
                    push_marker(&mut runs, 2, caret_in);
                    pos = close + 2;
                    plain_start = pos;
                    continue;
                }
            }
        }

        // 4. Italic (`*...*` ONLY — NEVER underscore `_`).
        if b == b'*'
            && bytes
                .get(pos + 1)
                .is_some_and(|next| !next.is_ascii_whitespace() && *next != b'*')
        {
            if let Some(rel_close) = line[pos + 1..].find('*') {
                let close = pos + 1 + rel_close;
                let inner_len = close - (pos + 1);
                if inner_len > 0
                    && bytes
                        .get(close - 1)
                        .is_some_and(|prev| !prev.is_ascii_whitespace())
                {
                    let span_abs_s = line_start + pos;
                    let span_abs_e = line_start + close + 1;
                    let caret_in = cursor >= span_abs_s && cursor <= span_abs_e;
                    push_plain(&mut runs, pos - plain_start, line_base_weight, false);
                    push_marker(&mut runs, 1, caret_in);
                    push_plain(&mut runs, inner_len, line_base_weight, true);
                    push_marker(&mut runs, 1, caret_in);
                    pos = close + 1;
                    plain_start = pos;
                    continue;
                }
            }
        }

        let ch_len = line[pos..].chars().next().map_or(1, char::len_utf8);
        pos += ch_len;
    }

    push_plain(
        &mut runs,
        bytes.len() - plain_start,
        line_base_weight,
        false,
    );
    runs
}

impl ComposerView {
    /// Handle plain-text paste with large-paste snippet guard and smart code/script auto-fencing.
    pub fn apply_smart_text_paste(
        &mut self,
        raw_text: &str,
        raw_inline: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let normalized = raw_text.replace("\r\n", "\n").replace('\r', "\n");
        if normalized.is_empty() {
            return;
        }
        if raw_inline {
            self.push_undo(self.snapshot_for_undo());
            self.replace_text_in_range(None, &normalized, window, cx);
            return;
        }

        let line_count = normalized.lines().count();
        if normalized.len() > LARGE_PASTE_MAX_BYTES || line_count > LARGE_PASTE_MAX_LINES {
            self.snippet_seq += 1;
            let filename = if self.snippet_seq == 1 {
                "pasted-snippet.txt".to_string()
            } else {
                format!("pasted-snippet-{}.txt", self.snippet_seq)
            };
            let byte_size = normalized.len();
            self.pending_snippets.push(PendingTextSnippet {
                id: format!("snip-{}", self.snippet_seq),
                filename: filename.clone(),
                content: normalized,
                byte_size,
                line_count,
            });
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Info,
                    format!("Attached {filename}"),
                    Some(format!(
                        "{} · {} lines (Ctrl+Shift+V pastes inline)",
                        format_byte_size(byte_size),
                        line_count
                    )),
                    None,
                    cx,
                );
            });
            cx.notify();
            return;
        }

        let cursor = self.cursor_offset();
        let in_fence = cursor_fence_state(self.content.as_ref(), cursor).is_some();
        let in_mention = detect_at_trigger(self.content.as_ref(), cursor).is_some();

        if !in_fence && !in_mention {
            if let Some(lang) = detect_code_or_script_language(&normalized) {
                let before = self.content.to_string();
                let range = self.selected_range.clone();
                let raw_state = format!(
                    "{}{}{}",
                    &before[..range.start],
                    normalized,
                    &before[range.end..]
                );
                let raw_cursor = range.start + normalized.len();
                // Push raw un-fenced paste as the undo target so one Ctrl+Z unwraps instantly.
                self.push_undo(ComposerUndoEntry {
                    content: raw_state,
                    selected_range: raw_cursor..raw_cursor,
                    selection_reversed: false,
                });

                let prefix_nl = if range.start > 0 && !before[..range.start].ends_with('\n') {
                    "\n"
                } else {
                    ""
                };
                let suffix_nl =
                    if range.end < before.len() && !before[range.end..].starts_with('\n') {
                        "\n"
                    } else {
                        ""
                    };
                let body = normalized.trim_end_matches('\n');
                let fenced = format!("{prefix_nl}```{lang}\n{body}\n```{suffix_nl}");
                self.replace_text_in_range(None, &fenced, window, cx);
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Info,
                        format!("Fenced as {lang}"),
                        Some("Press Ctrl+Z for raw plain text.".into()),
                        None,
                        cx,
                    );
                });
                return;
            }
        }

        self.push_undo(self.snapshot_for_undo());
        self.replace_text_in_range(None, &normalized, window, cx);
    }

    pub(super) fn insert_newline(
        &mut self,
        _: &InsertNewline,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let cursor = self.cursor_offset();
        if let Some(fence) = cursor_fence_state(self.content.as_ref(), cursor) {
            if fence.is_on_closing_line {
                // Typing closing ``` + Enter cleanly exits the block without carrying code indent.
                self.replace_text_in_range(None, "\n", window, cx);
                return;
            }
            let text = self.content.as_ref();
            let line_start = text[..cursor].rfind('\n').map_or(0, |i| i + 1);
            let indent: String = text[line_start..cursor]
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .collect();
            let insertion = format!("\n{indent}");
            self.replace_text_in_range(None, &insertion, window, cx);
            return;
        }
        self.replace_text_in_range(None, "\n", window, cx);
    }
}
