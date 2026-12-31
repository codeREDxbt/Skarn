//! Studio v3 Native GPUI Multi-line Composer & Single-Row Footer Bar.
//!
//! Features:
//! - Native GPUI multi-line text input (`EntityInputHandler`, `Enter` to send,
//!   `Shift+Enter` for newline, `Esc` / Stop button to cancel active turn)
//! - Single non-wrapping footer bar containing:
//!   - Active provider/model switcher (from `skarn-settings` / `BootstrapState`)
//!   - Genuine reasoning-depth picker (visible ONLY when `capability.kind != None`)
//!   - Compact Context Window Indicator (`tabular-nums` percentage + clickable
//!     breakdown popover with 1-click `Compact context`)

use std::cell::Cell;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    actions, anchored, deferred, div, ease_in_out, fill, img, point, prelude::*, px, relative,
    size, Anchor, Animation, AnimationExt, App, Bounds, ClipboardEntry, ClipboardItem, Context,
    CursorStyle, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    ExternalPaths, FocusHandle, Focusable, Font, FontStyle, FontWeight, GlobalElementId,
    KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit,
    PaintQuad, PathPromptOptions, Pixels, Point, Render, ScrollHandle, SharedString, Style,
    TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use skarn_protocol::{
    AgentModeDto, MentionCandidateDto, MentionEntryKindDto, PlaneCapabilities, PlaneDescriptor,
    PlaneKind, PlaneUpdateInfoDto, PlaneUpdateState, PlaneUsageSnapshotDto, PlaneUsageStatus,
    ReasoningKindDto, SessionId, SkillSourceDto, TodoDto, TodoStatusDto, UsageWindowDto,
    UsageWindowKind, WorkspaceIsolation,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::file_attachments::{PendingFileAttachment, MAX_FILES_PER_MESSAGE};
use crate::image_attachments::{
    format_byte_size, from_clipboard_image, from_file_path, is_supported_image_path,
    PendingImageAttachment, MAX_IMAGES_PER_MESSAGE,
};
use crate::image_preview_window::open_image_preview_window;
use crate::inspector_pane::render_todo_row;
use crate::markdown::{syntax_color, tokenize_code_line};
use crate::runtime_bridge::{
    format_compact_tokens, format_prompt_with_reply_and_snippets, visible_reasoning_levels,
    ComposerRecoveryState, ComposerWorkMode, ContextTone, InspectorTab, QueuedPrompt,
    QueuedTextSnippet, RuntimeBridge, SettingsTab,
};
use crate::theme::{
    concentric_radius, lh_ui, mono_label, mono_metric, tabular_nums, StudioTheme, CONTROL_H_MD,
    CONTROL_H_SM, CONTROL_H_XS, FONT_MONO, FONT_UI, RADIUS_1, RADIUS_2, RADIUS_MD, RADIUS_PILL,
    RADIUS_SM, SIDEBAR_ACCENT_PX, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_HALF, TYPE_BADGE,
    TYPE_BODY, TYPE_META, TYPE_UI,
};
use crate::toasts::ToastTone;
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{
    brand_for_model, brand_for_plane, brand_for_provider, icon, render_brand_icon, spinner_icon,
    studio_tooltip, BrandId, CalloutTone, ContextMenuEntry, ContextMenuItem, StudioCallout,
    StudioContextMenu, StudioIcon, StudioKeycap, StudioPopover, StudioTextInput, BRAND_MD,
    BRAND_SM, ICON_MD, ICON_SM, ICON_XS,
};

const COMPOSER_MIN_INPUT_HEIGHT_PX: f32 = 44.0;
const COMPOSER_MAX_INPUT_HEIGHT_PX: f32 = 180.0;
/// Vertical padding (`py(6.0)` * 2) + top/bottom `1px` border on `composer-input-area`.
const COMPOSER_INPUT_CHROME_Y_PX: f32 = 14.0;
const COMPOSER_MAX_SHAPED_PARAGRAPHS: usize = 2000;
/// Large-paste guard thresholds: pastes exceeding either limit attach as a compact snippet chip.
pub const LARGE_PASTE_MAX_BYTES: usize = 32 * 1024;
pub const LARGE_PASTE_MAX_LINES: usize = 400;
const COMPOSER_INDENT: &str = "  ";
const COMPOSER_UNDO_LIMIT: usize = 64;

/// Compact attached text snippet created when pasting large logs/scripts (`> 32 KiB` or `> 400 lines`).
pub type PendingTextSnippet = QueuedTextSnippet;

#[derive(Clone, Debug, Eq, PartialEq)]
struct ComposerUndoEntry {
    content: String,
    selected_range: Range<usize>,
    selection_reversed: bool,
}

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

actions!(
    composer,
    [
        SendPrompt,
        QueuePrompt,
        InsertNewline,
        CancelTurn,
        AcceptCompletion,
        ToggleWorkMode,
        Backspace,
        Delete,
        Left,
        Right,
        Up,
        Down,
        SelectLeft,
        SelectRight,
        SelectAll,
        Home,
        End,
        Paste,
        PasteRaw,
        Undo,
        Copy,
        Cut,
    ]
);

pub fn register_keybindings(cx: &mut App) {
    // Note: Intentionally DO NOT bind Ctrl+B, Ctrl+I, or Ctrl+E here so global app
    // keybindings (e.g. ToggleSidebar on Ctrl+B) always take precedence.
    cx.bind_keys([
        KeyBinding::new("enter", SendPrompt, Some("Composer")),
        KeyBinding::new("ctrl-enter", QueuePrompt, Some("Composer")),
        KeyBinding::new("alt-enter", QueuePrompt, Some("Composer")),
        KeyBinding::new("tab", AcceptCompletion, Some("Composer")),
        KeyBinding::new("shift-tab", ToggleWorkMode, Some("Composer")),
        KeyBinding::new("shift-enter", InsertNewline, Some("Composer")),
        KeyBinding::new("escape", CancelTurn, Some("Composer")),
        KeyBinding::new("backspace", Backspace, Some("Composer")),
        KeyBinding::new("delete", Delete, Some("Composer")),
        KeyBinding::new("left", Left, Some("Composer")),
        KeyBinding::new("right", Right, Some("Composer")),
        KeyBinding::new("up", Up, Some("Composer")),
        KeyBinding::new("down", Down, Some("Composer")),
        KeyBinding::new("shift-left", SelectLeft, Some("Composer")),
        KeyBinding::new("shift-right", SelectRight, Some("Composer")),
        KeyBinding::new("home", Home, Some("Composer")),
        KeyBinding::new("end", End, Some("Composer")),
        KeyBinding::new("ctrl-a", SelectAll, Some("Composer")),
        KeyBinding::new("ctrl-z", Undo, Some("Composer")),
        KeyBinding::new("ctrl-shift-v", PasteRaw, Some("Composer")),
        KeyBinding::new("ctrl-v", Paste, Some("Composer")),
        KeyBinding::new("ctrl-c", Copy, Some("Composer")),
        KeyBinding::new("ctrl-x", Cut, Some("Composer")),
    ]);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ActivePopover {
    Model,
    Context,
    Mention,
    Slash,
    Workspace,
    Tasks,
    PermissionMode,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ModelFlyoutTarget {
    Plane(skarn_protocol::PlaneId),
    Provider(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SwitcherModelRow {
    id: String,
    display_name: String,
    tier_tag: Option<&'static str>,
    builder_brand: BrandId,
    /// Ordered `(effort_id, exact_model_slug)` pairs when a live plane model
    /// exposes multiple effort tiers (e.g. `low` / `medium` / `high` / `xhigh`).
    effort_variants: Vec<(String, String)>,
}

const LEVEL1_WIDTH_PX: f32 = 252.0;
const LEVEL2_WIDTH_PX: f32 = 288.0;
const FLYOUT_GAP_PX: f32 = 4.0;
const QUICK_SEARCH_THRESHOLD: usize = 10;

const BYOK_CANONICAL_PROVIDERS: [(&str, &str); 6] = [
    ("anthropic", "Anthropic"),
    ("openai", "OpenAI"),
    ("google", "Google"),
    ("nvidia", "NVIDIA NIM"),
    ("openrouter", "OpenRouter"),
    ("ollama", "Ollama"),
];

fn normalize_provider_key(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "gemini" => "google".to_string(),
        "nvidia-nim" | "nvidia_nim" | "nim" => "nvidia".to_string(),
        "local" => "ollama".to_string(),
        "x-ai" => "xai".to_string(),
        "deepseek-ai" => "deepseek".to_string(),
        "meta-llama" => "meta".to_string(),
        "mistralai" => "mistral".to_string(),
        other => other.to_string(),
    }
}

fn provider_display_label(provider_id: &str) -> &'static str {
    match normalize_provider_key(provider_id).as_str() {
        "anthropic" => "Anthropic",
        "openai" => "OpenAI",
        "google" => "Google",
        "nvidia" => "NVIDIA NIM",
        "openrouter" => "OpenRouter",
        "ollama" => "Ollama",
        "deepseek" => "DeepSeek",
        "meta" => "Meta",
        "qwen" => "Qwen",
        "mistral" => "Mistral",
        "xai" => "xAI",
        "groq" => "Groq",
        "cohere" => "Cohere",
        "perplexity" => "Perplexity",
        "custom" => "Custom",
        _ => "Skarn Native",
    }
}

fn canonical_byok_providers(active_gateway_pid: &str) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = BYOK_CANONICAL_PROVIDERS
        .iter()
        .map(|(id, label)| ((*id).to_string(), (*label).to_string()))
        .collect();
    let norm = normalize_provider_key(active_gateway_pid);
    if !norm.is_empty() && norm != "skarn" && !list.iter().any(|(id, _)| id == &norm) {
        list.push((norm.clone(), provider_display_label(&norm).to_string()));
    }
    list
}

fn should_show_model_quick_search(model_count: usize) -> bool {
    model_count > QUICK_SEARCH_THRESHOLD
}

fn should_use_narrow_single_panel(viewport_width_px: f32) -> bool {
    viewport_width_px < (LEVEL1_WIDTH_PX + FLYOUT_GAP_PX + LEVEL2_WIDTH_PX + 24.0)
}

fn should_flip_flyout_left(trigger_left_px: f32, viewport_width_px: f32) -> bool {
    trigger_left_px + LEVEL1_WIDTH_PX + FLYOUT_GAP_PX + LEVEL2_WIDTH_PX + 12.0 > viewport_width_px
}

fn effort_display_label(raw: &str) -> String {
    match raw.trim().to_ascii_lowercase().as_str() {
        "xhigh" | "extra high" | "extra_high" | "extra-high" => "Extra High".to_string(),
        "low" => "Low".to_string(),
        "medium" | "med" => "Medium".to_string(),
        "high" => "High".to_string(),
        "minimal" | "min" => "Minimal".to_string(),
        "max" => "Max".to_string(),
        "ultra" => "Ultra".to_string(),
        "persistent" => "Persistent".to_string(),
        _ => raw.to_string(),
    }
}

fn infer_model_tier_tag(model_id: &str) -> Option<&'static str> {
    let lower = model_id.trim().to_ascii_lowercase();
    let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
    if leaf.contains("flash")
        || leaf.contains("mini")
        || leaf.contains("haiku")
        || leaf.contains("nano")
    {
        Some("Fast")
    } else if leaf.contains("opus") || leaf.contains("ultra") {
        Some("Deep")
    } else if leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.contains("-r1")
        || leaf.contains("reasoner")
        || leaf.contains("thinking")
        || leaf.ends_with("-pro")
    {
        Some("Reasoning")
    } else if leaf.contains("coder")
        || leaf.contains("codex")
        || leaf.contains("codestral")
        || leaf.contains("devstral")
    {
        Some("Coding")
    } else {
        None
    }
}

fn effort_sort_rank(effort: &str) -> u8 {
    match effort.to_ascii_lowercase().as_str() {
        "minimal" => 0,
        "low" => 1,
        "medium" | "med" => 2,
        "high" => 3,
        "xhigh" => 4,
        "max" => 5,
        "ultra" => 6,
        "persistent" => 7,
        _ => 10,
    }
}

fn short_effort_label(effort: &str) -> String {
    match effort.to_ascii_lowercase().as_str() {
        "minimal" => "Min".to_owned(),
        "low" => "Low".to_owned(),
        "medium" | "med" => "Med".to_owned(),
        "high" => "High".to_owned(),
        "xhigh" => "XHigh".to_owned(),
        "max" => "Max".to_owned(),
        "ultra" => "Ultra".to_owned(),
        "persistent" => "Persist".to_owned(),
        other => {
            let mut cs = other.chars();
            match cs.next() {
                Some(c) => {
                    let mut s = c.to_uppercase().to_string();
                    s.push_str(cs.as_str());
                    s
                }
                None => String::new(),
            }
        }
    }
}

fn plane_brand_fallback(kind: PlaneKind) -> Option<&'static str> {
    match kind {
        PlaneKind::AntigravityAcp => Some("antigravity"),
        PlaneKind::ClaudeAgentCli => Some("claude"),
        PlaneKind::CodexAppServer => Some("openai"),
        PlaneKind::GeminiCliAcp => Some("gemini"),
        _ => None,
    }
}

/// Group live discovered plane models sharing a `base_id` into one clean row
/// with ordered effort variants so Composer Level 2 avoids duplicate slug clutter
/// while forwarding the exact slug expected by the CLI/ACP server.
fn group_live_plane_models(
    kind: PlaneKind,
    models: &[skarn_protocol::PlaneModelOptionDto],
) -> Vec<SwitcherModelRow> {
    let fallback = plane_brand_fallback(kind);
    let mut rows: Vec<SwitcherModelRow> = Vec::new();
    let mut group_idx: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();

    for m in models {
        if let (Some(base), Some(effort)) = (m.base_id.as_deref(), m.effort.as_deref()) {
            let key = base.to_ascii_lowercase();
            if let Some(&idx) = group_idx.get(&key) {
                if !rows[idx]
                    .effort_variants
                    .iter()
                    .any(|(e, _)| e.eq_ignore_ascii_case(effort))
                {
                    rows[idx]
                        .effort_variants
                        .push((effort.to_owned(), m.id.clone()));
                }
                continue;
            }
            let display_name = skarn_runtime::humanize_model_slug(base);
            let idx = rows.len();
            group_idx.insert(key, idx);
            rows.push(SwitcherModelRow {
                id: m.id.clone(),
                display_name,
                tier_tag: infer_model_tier_tag(base),
                builder_brand: brand_for_model(&m.id, fallback),
                effort_variants: vec![(effort.to_owned(), m.id.clone())],
            });
        } else {
            rows.push(SwitcherModelRow {
                id: m.id.clone(),
                display_name: m.display_name.clone(),
                tier_tag: infer_model_tier_tag(&m.id),
                builder_brand: brand_for_model(&m.id, fallback),
                effort_variants: Vec::new(),
            });
        }
    }

    for row in &mut rows {
        if row.effort_variants.len() > 1 {
            row.effort_variants
                .sort_by_key(|(e, _)| effort_sort_rank(e));
            // Prefer `high` or `medium` as the default slug when selecting the family row.
            if let Some((_, slug)) = row
                .effort_variants
                .iter()
                .find(|(e, _)| e.eq_ignore_ascii_case("high"))
                .or_else(|| {
                    row.effort_variants
                        .iter()
                        .find(|(e, _)| e.eq_ignore_ascii_case("medium"))
                })
                .or_else(|| row.effort_variants.first())
            {
                row.id = slug.clone();
            }
        } else {
            row.effort_variants.clear();
        }
    }

    rows
}

fn plane_model_entries(desc: &PlaneDescriptor) -> Vec<SwitcherModelRow> {
    if !desc.models.is_empty() {
        return group_live_plane_models(desc.kind, &desc.models);
    }
    let aliases = skarn_runtime::evergreen_plane_model_aliases(&desc.id);
    if !aliases.is_empty() {
        return group_live_plane_models(desc.kind, &aliases);
    }
    Vec::new()
}

fn scoped_models_for_target(
    target: &ModelFlyoutTarget,
    planes: &[PlaneDescriptor],
    byok_models: &[skarn_protocol::ModelDto],
    active_gateway_pid: &str,
) -> (Vec<SwitcherModelRow>, Option<String>) {
    match target {
        ModelFlyoutTarget::Plane(pid) => {
            let Some(plane) = planes.iter().find(|p| &p.id == pid) else {
                return (
                    Vec::new(),
                    Some("Execution plane not registered.".to_string()),
                );
            };
            if !plane.available {
                return (Vec::new(), Some(plane_cli_hint(plane.kind).to_string()));
            }
            if plane.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
                return (
                    Vec::new(),
                    Some(format!(
                        "Sign in to load your {} models.",
                        plane_display_label(plane)
                    )),
                );
            }
            let models = plane_model_entries(plane);
            if models.is_empty() {
                (
                    Vec::new(),
                    Some(format!(
                        "Click refresh (↻) to load live {} models.",
                        plane_display_label(plane)
                    )),
                )
            } else {
                (models, None)
            }
        }
        ModelFlyoutTarget::Provider(pid) => {
            let norm_target = normalize_provider_key(pid);
            let norm_active = normalize_provider_key(active_gateway_pid);
            if norm_target == norm_active && !byok_models.is_empty() {
                let rows = byok_models
                    .iter()
                    .map(|m| SwitcherModelRow {
                        id: m.id.clone(),
                        display_name: model_display_name_in_group(&m.id, &m.display_name),
                        tier_tag: infer_model_tier_tag(&m.id),
                        builder_brand: brand_for_model(&m.id, Some(&norm_target)),
                        effort_variants: Vec::new(),
                    })
                    .collect();
                return (rows, None);
            }
            let matched: Vec<SwitcherModelRow> = byok_models
                .iter()
                .filter(|m| {
                    let grp = normalize_provider_key(&model_provider_group(&m.id, &m.display_name));
                    grp == norm_target
                })
                .map(|m| SwitcherModelRow {
                    id: m.id.clone(),
                    display_name: model_display_name_in_group(&m.id, &m.display_name),
                    tier_tag: infer_model_tier_tag(&m.id),
                    builder_brand: brand_for_model(&m.id, Some(&norm_target)),
                    effort_variants: Vec::new(),
                })
                .collect();
            if matched.is_empty() {
                (
                    Vec::new(),
                    Some("Not configured · add key in Settings".to_string()),
                )
            } else {
                (matched, None)
            }
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
enum WorktreeCleanupState {
    #[default]
    Idle,
    ConfirmDirty {
        session_id: SessionId,
    },
}

fn plane_display_label(desc: &PlaneDescriptor) -> &str {
    match desc.kind {
        PlaneKind::NativeSkarn => "Skarn Native",
        PlaneKind::ClaudeAgentCli => "Claude Agent",
        PlaneKind::AntigravityAcp => "Antigravity",
        PlaneKind::CodexAppServer => "Codex",
        PlaneKind::GeminiCliAcp => "Gemini CLI",
        _ => desc.display_name.as_str(),
    }
}

fn plane_cli_hint(kind: PlaneKind) -> &'static str {
    match kind {
        PlaneKind::AntigravityAcp
        | PlaneKind::ClaudeAgentCli
        | PlaneKind::CodexAppServer
        | PlaneKind::GeminiCliAcp => "Not installed",
        PlaneKind::NativeSkarn => "Built-in",
        _ => "Not installed",
    }
}

fn plane_setup_detail(kind: PlaneKind, auth_required: bool) -> String {
    if auth_required {
        let name = match kind {
            PlaneKind::AntigravityAcp => "Antigravity",
            PlaneKind::ClaudeAgentCli => "Claude Agent",
            PlaneKind::CodexAppServer => "Codex",
            PlaneKind::GeminiCliAcp => "Gemini CLI",
            _ => "this plane",
        };
        return format!("Sign in to load your {name} models.");
    }
    match kind {
        PlaneKind::AntigravityAcp => {
            "Not installed · install Antigravity CLI, then sign in.".to_owned()
        }
        PlaneKind::ClaudeAgentCli => {
            "Not installed · install Claude Agent CLI, then sign in.".to_owned()
        }
        PlaneKind::CodexAppServer => "Not installed · install Codex CLI, then sign in.".to_owned(),
        PlaneKind::GeminiCliAcp => "Not installed · install Gemini CLI, then sign in.".to_owned(),
        PlaneKind::NativeSkarn => "Built-in".to_owned(),
        _ => "Not installed · install CLI and sign in.".to_owned(),
    }
}

fn plane_capability_pills(caps: PlaneCapabilities) -> Vec<&'static str> {
    let mut pills = Vec::with_capacity(3);
    if caps.checkpoints {
        pills.push("Checkpoints");
    }
    if caps.approvals {
        pills.push("Approvals");
    }
    if caps.worktrees {
        pills.push("Worktrees");
    }
    pills
}

fn plane_switch_block_reason(
    desc: &PlaneDescriptor,
    is_active: bool,
    is_streaming: bool,
) -> Option<&'static str> {
    if is_active {
        return None;
    }
    if !desc.available {
        return Some(plane_cli_hint(desc.kind));
    }
    if desc.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
        return Some("Sign-in required");
    }
    if is_streaming {
        return Some("Wait for turn to finish");
    }
    None
}

fn format_workspace_hud_pill_label(
    plane_label: &str,
    is_worktree: bool,
    worktree_branch: Option<&str>,
    project_branch: Option<&str>,
) -> String {
    let branch = if is_worktree {
        worktree_branch
    } else {
        project_branch
    }
    .map(str::trim)
    .filter(|b| !b.is_empty());
    match branch {
        Some(b) => format!("{plane_label} · {b}"),
        None => plane_label.to_string(),
    }
}

/// Progressive disclosure low-quota token for the Composer Workspace HUD pill.
/// Returns `None` when remaining quota is > 20% or when no structured windows exist.
/// Returns `Some((token, is_limit_reached))` when lowest window is <= 20%.
fn usage_pill_low_quota_token(snapshot: &PlaneUsageSnapshotDto) -> Option<(String, bool)> {
    if snapshot.status != PlaneUsageStatus::Available {
        return None;
    }
    let lowest = snapshot.lowest_window()?;
    let pct = lowest.remaining_percent.clamp(0.0, 100.0);
    if pct > 20.0 {
        return None;
    }
    let rounded = pct.round() as i32;
    if rounded <= 0 {
        return Some(("Limit reached".to_owned(), true));
    }
    Some((format!("{} {}%", lowest.label, rounded), false))
}

/// Quiet muted Pyrite update indicator for the Composer Workspace HUD pill.
/// Returns `None` when zero installed external planes report `UpdateAvailable`.
fn plane_update_pill_token(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 update".to_owned()),
        n => Some(format!("{n} updates")),
    }
}

/// Compact `CommitMono` version delta string for a plane row inside the HUD popover.
fn format_plane_version_delta(info: &PlaneUpdateInfoDto) -> Option<String> {
    match (
        info.installed_version.as_deref(),
        info.latest_version.as_deref(),
    ) {
        (Some(cur), Some(lat)) if cur != lat => Some(format!("{cur} → {lat}")),
        (None, Some(lat))
            if matches!(
                info.state,
                PlaneUpdateState::UpdateAvailable | PlaneUpdateState::ManualRequired
            ) =>
        {
            Some(format!("→ {lat}"))
        }
        (Some(cur), _) => Some(format!("v{cur}")),
        _ => None,
    }
}

/// Convert Unix epoch seconds to `(year, month, day, weekday_0_sun, hour, minute)` in UTC.
fn civil_from_epoch_secs(epoch_secs: i64) -> (i64, u32, u32, usize, i64, i64) {
    let days = epoch_secs.div_euclid(86_400);
    let secs_of_day = epoch_secs.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let minute = (secs_of_day % 3600) / 60;
    let weekday = (days + 4).rem_euclid(7) as usize; // 1970-01-01 was Thursday (4)

    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(m <= 2);
    (y, m as u32, d as u32, weekday, hour, minute)
}

/// Format a reset timestamp compactly in UTC (`18:40 UTC` for 5h, `Thu 09:00 UTC` for weekly).
fn format_usage_reset_time(kind: UsageWindowKind, epoch_secs: i64) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let (_, _, _, weekday, hour, minute) = civil_from_epoch_secs(epoch_secs);
    match kind {
        UsageWindowKind::FiveHour => format!("{hour:02}:{minute:02} UTC"),
        UsageWindowKind::Weekly => format!("{} {hour:02}:{minute:02} UTC", WEEKDAYS[weekday]),
        UsageWindowKind::Other { duration_mins } if duration_mins > 1_440 => {
            format!("{} {hour:02}:{minute:02} UTC", WEEKDAYS[weekday])
        }
        UsageWindowKind::Other { .. } => format!("{hour:02}:{minute:02} UTC"),
    }
}

/// Return the brand icon for the composer's execution-plane pill so it matches
/// the exact brand mark rendered inside the `EXECUTION PLANE` popover.
fn workspace_pill_brand(plane: &PlaneDescriptor) -> BrandId {
    brand_for_plane(plane.kind)
}

fn current_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Format a relative quota reset countdown (`resets in 2d 5h`, `resets in 4h`,
/// `resets in 12m`, or `resets soon` when `< 1m` or already elapsed).
fn format_reset_in(reset_at_epoch_secs: i64, now_epoch_secs: i64) -> String {
    let remaining = reset_at_epoch_secs.saturating_sub(now_epoch_secs);
    if remaining < 60 {
        return "resets soon".to_owned();
    }
    let total_mins = remaining / 60;
    if total_mins >= 24 * 60 {
        let days = total_mins / (24 * 60);
        let hours = (total_mins % (24 * 60)) / 60;
        if hours == 0 {
            format!("resets in {days}d")
        } else {
            format!("resets in {days}d {hours}h")
        }
    } else if total_mins >= 60 {
        let hours = total_mins / 60;
        let mins = total_mins % 60;
        if mins == 0 {
            format!("resets in {hours}h")
        } else {
            format!("resets in {hours}h {mins}m")
        }
    } else {
        format!("resets in {total_mins}m")
    }
}

/// Format one `UsageWindowDto` row label (e.g. `5h · 82% left · resets in 4h 12m`).
fn format_usage_window_row(window: &UsageWindowDto, now_epoch_secs: i64) -> String {
    let pct = window.remaining_percent.clamp(0.0, 100.0).round() as i32;
    let status_part = if pct <= 0 {
        "Limit reached".to_owned()
    } else {
        format!("{pct}% left")
    };
    match window.resets_at_epoch_secs {
        Some(ts) => {
            let when = format_reset_in(ts, now_epoch_secs);
            format!("{} · {status_part} · {when}", window.label)
        }
        None => format!("{} · {status_part}", window.label),
    }
}

fn is_login_prompt_usage_note(note: &str) -> bool {
    let lower = note.to_ascii_lowercase();
    lower.contains("agy acp --login")
        || lower.contains("agy.exe login")
        || lower.contains("agy login")
        || lower.contains("please sign in")
        || lower.contains("sign in natively to view quota")
        || lower.contains("run 'agy")
}

/// Honest single-line fallback text when a plane does not have structured usage windows.
#[cfg(test)]
fn usage_fallback_message(snapshot: &PlaneUsageSnapshotDto) -> String {
    usage_fallback_message_for_plane(snapshot, false)
}

/// Plane-auth-aware usage fallback text. When the canonical merged plane view is
/// already authenticated, never emit stale login prompts like
/// `"Run 'agy acp --login' to view quota"`.
fn usage_fallback_message_for_plane(
    snapshot: &PlaneUsageSnapshotDto,
    plane_is_authenticated: bool,
) -> String {
    if snapshot.status == PlaneUsageStatus::Unsupported {
        if let Some(note) = snapshot
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != "API key / external quota")
        {
            return note.to_owned();
        }
        return "Managed by provider API key".to_owned();
    }
    let is_antigravity =
        snapshot.plane_id.as_str() == skarn_protocol::PlaneId::antigravity_acp().as_str();
    let raw_note = snapshot
        .note
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if plane_is_authenticated {
        if let Some(note) = raw_note.filter(|n| !is_login_prompt_usage_note(n)) {
            return note.to_owned();
        }
        if snapshot.status == PlaneUsageStatus::AuthRequired
            || raw_note.is_some_and(is_login_prompt_usage_note)
        {
            return if is_antigravity {
                "Quota meter unavailable in isolated ACP mode".to_owned()
            } else {
                "Quota meter unavailable".to_owned()
            };
        }
        if snapshot.status == PlaneUsageStatus::Error {
            return "Unable to load usage".to_owned();
        }
        return if is_antigravity {
            "Quota meter unavailable in isolated ACP mode".to_owned()
        } else {
            "No usage data yet".to_owned()
        };
    }
    if let Some(note) = raw_note {
        return note.to_owned();
    }
    match snapshot.status {
        PlaneUsageStatus::Unsupported => "Managed by provider API key".to_owned(),
        PlaneUsageStatus::AuthRequired => "Sign in natively to view quota".to_owned(),
        PlaneUsageStatus::Error => "Unable to load usage".to_owned(),
        PlaneUsageStatus::Unavailable | PlaneUsageStatus::Available => {
            "No usage data yet".to_owned()
        }
    }
}

fn workspace_root_basename(root: &str) -> String {
    let clean = skarn_fs::strip_verbatim_prefix(root);
    let trimmed = clean.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return clean.into_owned();
    }
    Path::new(trimmed)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| trimmed.to_string())
}

fn should_show_task_peak_pill(has_todos: bool, is_streaming: bool) -> bool {
    has_todos || is_streaming
}

/// Suppress the top-right streaming pill & pulse while the inline cold-start
/// launch row above the composer is already showing startup status.
fn task_peak_effective_streaming(is_streaming: bool, is_launching: bool) -> bool {
    is_streaming && !is_launching
}

fn should_animate_task_peak(
    has_todos: bool,
    has_in_progress: bool,
    is_streaming: bool,
    reduce_motion: bool,
) -> bool {
    is_streaming && !reduce_motion && (has_in_progress || !has_todos)
}

fn next_worktree_cleanup_state_after_result(
    session_id: &SessionId,
    result: &Result<(), skarn_protocol::ProtocolErrorDto>,
) -> WorktreeCleanupState {
    match result {
        Err(err) if err.code == "dirty_worktree" => WorktreeCleanupState::ConfirmDirty {
            session_id: session_id.clone(),
        },
        _ => WorktreeCleanupState::Idle,
    }
}

fn format_task_peak_count_label(summary: &ActiveTodoSummary, is_streaming: bool) -> String {
    if summary.total == 0 {
        return if is_streaming {
            "Running turn…".to_string()
        } else {
            String::new()
        };
    }
    if summary.all_completed {
        format!("Completed · {}/{}", summary.completed, summary.total)
    } else {
        format!("{}/{}", summary.completed, summary.total)
    }
}

struct ActiveTodoSummary {
    completed: usize,
    total: usize,
    has_in_progress: bool,
    all_completed: bool,
    active_title: Option<String>,
}

fn summarize_todos(todos: &[TodoDto]) -> ActiveTodoSummary {
    let total = todos.len();
    let completed = todos
        .iter()
        .filter(|td| td.status == TodoStatusDto::Completed)
        .count();
    let in_progress = todos
        .iter()
        .find(|td| td.status == TodoStatusDto::InProgress);
    let has_in_progress = in_progress.is_some();
    let all_completed = total > 0 && completed == total;
    let active_title = in_progress
        .map(|td| td.title.clone())
        .or_else(|| {
            todos
                .iter()
                .find(|td| {
                    td.status == TodoStatusDto::Pending || td.status == TodoStatusDto::Blocked
                })
                .map(|td| td.title.clone())
        })
        .or_else(|| {
            if all_completed {
                Some("All tasks completed".to_string())
            } else {
                None
            }
        });
    ActiveTodoSummary {
        completed,
        total,
        has_in_progress,
        all_completed,
        active_title,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SlashItemSection {
    Plane,
    Skarn,
}

#[derive(Clone, Debug)]
struct SlashItem {
    id: &'static str,
    command: String,
    title: String,
    description: String,
    input_hint: Option<String>,
    badge: &'static str,
    section: SlashItemSection,
}

fn builtin_slash_commands() -> Vec<SlashItem> {
    vec![
        SlashItem {
            id: "deepen",
            command: "/deepen".into(),
            title: "Deepen Reasoning".into(),
            description: "Set reasoning effort to high for deeper analysis".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "compact",
            command: "/compact".into(),
            title: "Compact Thread".into(),
            description: "Compact conversation history into the active model".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "plan",
            command: "/plan".into(),
            title: "Plan Mode".into(),
            description: "Switch permission mode to Read-only planning".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "review",
            command: "/review".into(),
            title: "Review Changes".into(),
            description: "Insert a targeted code-review prompt".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
        SlashItem {
            id: "new",
            command: "/new".into(),
            title: "New Thread".into(),
            description: "Start a fresh agent session".into(),
            input_hint: None,
            badge: "built-in",
            section: SlashItemSection::Skarn,
        },
    ]
}

#[cfg(test)]
fn build_slash_items(query: &str, skills: &[SkillSourceDto]) -> Vec<SlashItem> {
    build_slash_items_with_plane(query, skills, &[], false)
}

/// Compute the flat direct-child index inside `#composer-slash-scroll` for
/// `selected_index`, accounting for the fixed `"Slash commands"` header child
/// at index `0` and any section header children (`Plane` / `Skarn`) above it.
fn slash_scroll_child_index(items: &[SlashItem], selected_index: usize) -> usize {
    if items.is_empty() {
        return 0;
    }
    let target = selected_index.min(items.len() - 1);
    let has_plane_items = items.iter().any(|i| i.section == SlashItemSection::Plane);
    let has_skarn_items = items.iter().any(|i| i.section == SlashItemSection::Skarn);
    let has_sections = has_plane_items || has_skarn_items;
    // Direct child 0 is the "Slash commands" header row.
    let mut child_ix = 1usize;
    let mut last_section: Option<SlashItemSection> = None;
    for (ix, item) in items.iter().enumerate() {
        if has_sections && last_section != Some(item.section) {
            last_section = Some(item.section);
            child_ix += 1;
        }
        if ix == target {
            break;
        }
        child_ix += 1;
    }
    child_ix
}

fn build_slash_items_with_plane(
    query: &str,
    skills: &[SkillSourceDto],
    plane_commands: &[skarn_protocol::PlaneSlashCommand],
    is_external_plane: bool,
) -> Vec<SlashItem> {
    let mut all = Vec::new();
    let mut plane_names_lower = std::collections::HashSet::new();

    if is_external_plane {
        for cmd in plane_commands {
            let clean = cmd.name.trim().trim_start_matches('/');
            if clean.is_empty() {
                continue;
            }
            let key = clean.to_ascii_lowercase();
            if !plane_names_lower.insert(key) {
                continue;
            }
            let input_hint = cmd
                .input_hint
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            all.push(SlashItem {
                id: "plane",
                command: format!("/{clean}"),
                title: clean.to_owned(),
                description: cmd.description.trim().to_owned(),
                input_hint,
                badge: "plane",
                section: SlashItemSection::Plane,
            });
        }
    }

    for builtin in builtin_slash_commands() {
        let bare = builtin.command.trim_start_matches('/').to_ascii_lowercase();
        if is_external_plane && plane_names_lower.contains(&bare) {
            continue;
        }
        all.push(builtin);
    }
    for skill in skills {
        all.push(SlashItem {
            id: "skill",
            command: format!("/skill:{}", skill.name),
            title: skill.name.clone(),
            description: skill
                .description
                .clone()
                .unwrap_or_else(|| format!("Attach workspace skill {}", skill.path)),
            input_hint: None,
            badge: "skill",
            section: SlashItemSection::Skarn,
        });
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return all;
    }
    let term = q.strip_prefix('/').unwrap_or(&q);
    let mut ranked: Vec<(u8, SlashItem)> = all
        .into_iter()
        .filter_map(|item| {
            let cmd_lower = item.command.to_ascii_lowercase();
            let cmd_bare = cmd_lower.strip_prefix('/').unwrap_or(&cmd_lower);
            let title_lower = item.title.to_ascii_lowercase();
            let rank = if cmd_bare.starts_with(term) || title_lower.starts_with(term) {
                0
            } else if cmd_lower.contains(term) || title_lower.contains(term) {
                1
            } else if item.description.to_ascii_lowercase().contains(term)
                || item
                    .input_hint
                    .as_deref()
                    .is_some_and(|h| h.to_ascii_lowercase().contains(term))
            {
                2
            } else {
                return None;
            };
            Some((rank, item))
        })
        .collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, item)| item).collect()
}

/// Detect active `@mention` token immediately before cursor.
fn detect_at_trigger(text: &str, cursor: usize) -> Option<(usize, String)> {
    let safe_cursor = cursor.min(text.len());
    let before = &text[..safe_cursor];
    let at_pos = before.rfind('@')?;
    if at_pos > 0 {
        let prev = before[..at_pos].chars().last()?;
        if !prev.is_whitespace() && !matches!(prev, '(' | '[' | '"') {
            return None;
        }
    }
    let query = &before[at_pos + 1..];
    if query.chars().any(char::is_whitespace) {
        return None;
    }
    Some((at_pos, query.to_string()))
}

/// Detect active leading `/slash` token.
fn detect_slash_trigger(text: &str, cursor: usize) -> Option<(usize, String)> {
    let safe_cursor = cursor.min(text.len());
    let before = &text[..safe_cursor];
    let trimmed = before.trim_start();
    if !trimmed.starts_with('/') || trimmed.contains(' ') || trimmed.contains('\n') {
        return None;
    }
    let start = before.len() - trimmed.len();
    Some((start, trimmed[1..].to_string()))
}

struct ShapedParagraph {
    byte_range: Range<usize>,
    line: WrappedLine,
    top_offset: Pixels,
    height: Pixels,
}

/// Strip any `provider/` prefix so narrow composer triggers show the leaf model ID
/// while dropdown options keep the full `provider/model` identifier.
pub fn leaf_model_label(full: &str) -> &str {
    full.rsplit_once('/').map(|(_, leaf)| leaf).unwrap_or(full)
}

/// Extract a clean provider group heading from a model ID / display name.
pub fn model_provider_group(model_id: &str, display_name: &str) -> String {
    let raw = if let Some((prefix, _)) = model_id.split_once('/') {
        prefix
    } else if let Some((prefix, _)) = display_name.split_once('/') {
        prefix
    } else {
        return "Models".to_string();
    };
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai" => "OpenAI".to_string(),
        "anthropic" => "Anthropic".to_string(),
        "google" => "Google".to_string(),
        "nvidia" => "NVIDIA".to_string(),
        "moonshotai" | "moonshot" => "Moonshot".to_string(),
        "deepseek-ai" | "deepseek" => "DeepSeek".to_string(),
        "meta-llama" | "meta" => "Meta".to_string(),
        "mistralai" | "mistral" => "Mistral".to_string(),
        "x-ai" | "xai" => "xAI".to_string(),
        "qwen" => "Qwen".to_string(),
        "openrouter" => "OpenRouter".to_string(),
        "ollama" => "Ollama".to_string(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_ascii_uppercase(), chars.as_str()),
                None => "Models".to_string(),
            }
        }
    }
}

/// Format a model label inside its provider group without dropping distinguishing suffixes.
pub fn model_display_name_in_group(model_id: &str, display_name: &str) -> String {
    let preferred = if !display_name.trim().is_empty() {
        display_name.trim()
    } else {
        model_id.trim()
    };
    if let Some((_, suffix)) = preferred.split_once('/') {
        if !suffix.trim().is_empty() {
            return suffix.trim().to_string();
        }
    }
    if let Some((_, suffix)) = model_id.split_once('/') {
        if !suffix.trim().is_empty() && preferred == model_id {
            return suffix.trim().to_string();
        }
    }
    preferred.to_string()
}

/// Abbreviate reasoning effort labels cleanly for narrow docks (`compact: true`).
pub fn compact_reasoning_label(label: &str) -> String {
    match label.trim().to_ascii_lowercase().as_str() {
        "minimal" => "Min".to_string(),
        "low" => "Low".to_string(),
        "medium" => "Med".to_string(),
        "high" => "High".to_string(),
        "xhigh" => "XHigh".to_string(),
        "max" => "Max".to_string(),
        "off" | "none" | "disabled" => "Off".to_string(),
        "on" | "enabled" => "On".to_string(),
        _ => label.to_string(),
    }
}

/// Recorded footer element bounds for headless non-overlap layout regression verification.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct ComposerFooterBounds {
    pub card: Option<Bounds<Pixels>>,
    pub input_area: Option<Bounds<Pixels>>,
    pub permission_mode: Option<Bounds<Pixels>>,
    pub row: Option<Bounds<Pixels>>,
    pub model: Option<Bounds<Pixels>>,
    pub context: Option<Bounds<Pixels>>,
    pub attach: Option<Bounds<Pixels>>,
    pub send: Option<Bounds<Pixels>>,
}

/// Recorded micro-bar and floating HUD popover bounds for headless tests.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub struct ComposerHudBounds {
    pub strip: Option<Bounds<Pixels>>,
    pub workspace_pill: Option<Bounds<Pixels>>,
    pub diff_pill: Option<Bounds<Pixels>>,
    pub tasks_pill: Option<Bounds<Pixels>>,
    pub workspace_popover: Option<Bounds<Pixels>>,
    pub skarn_native_row: Option<Bounds<Pixels>>,
    pub skarn_native_label: Option<Bounds<Pixels>>,
    pub tasks_popover: Option<Bounds<Pixels>>,
    pub tasks_popover_header: Option<Bounds<Pixels>>,
    pub tasks_popover_first_row: Option<Bounds<Pixels>>,
}

/// Returns the canonical Constitution v2 permission mode label (`Read-only`,
/// Canonical 3-tier permission mode labels (`Review`, `Auto`, `Autopilot`),
/// plus `Read-only` for internal Plan-mode enforcement. Zero emojis.
pub(crate) const fn canonical_permission_label(mode: AgentModeDto) -> &'static str {
    match mode {
        AgentModeDto::ReadOnly => "Read-only",
        AgentModeDto::Review => "Review",
        AgentModeDto::Auto => "Auto",
        AgentModeDto::Autopilot => "Autopilot",
    }
}

/// Exact 3-tier user-selectable permission modes shared between composer and Settings.
pub(crate) const PERMISSION_MODE_OPTIONS: [(AgentModeDto, StudioIcon, &str, &str); 3] = [
    (
        AgentModeDto::Review,
        StudioIcon::Shield,
        canonical_permission_label(AgentModeDto::Review),
        "Ask before edits and commands",
    ),
    (
        AgentModeDto::Auto,
        StudioIcon::Spark,
        canonical_permission_label(AgentModeDto::Auto),
        "Auto-approve safe work; ask on high-risk actions",
    ),
    (
        AgentModeDto::Autopilot,
        StudioIcon::Bolt,
        canonical_permission_label(AgentModeDto::Autopilot),
        "Run everything without asking",
    ),
];

/// Returns `true` strictly when the Level 2 flyout target matches the currently
/// active execution plane/provider so the Effort bar never mutates a different model.
fn effort_bar_targets_active(
    target: &ModelFlyoutTarget,
    active_plane_id: &skarn_protocol::PlaneId,
    active_gateway_pid: &str,
) -> bool {
    match target {
        ModelFlyoutTarget::Plane(pid) => pid == active_plane_id,
        ModelFlyoutTarget::Provider(pid) => {
            active_plane_id.is_native_skarn()
                && pid.trim().eq_ignore_ascii_case(active_gateway_pid.trim())
        }
    }
}

pub struct ComposerView {
    bridge: Entity<RuntimeBridge>,
    focus_handle: FocusHandle,
    compact: bool,
    content: SharedString,
    placeholder: SharedString,
    selected_range: Range<usize>,
    selection_reversed: bool,
    marked_range: Option<Range<usize>>,
    last_paragraphs: Vec<ShapedParagraph>,
    last_line_height: Pixels,
    last_bounds: Option<Bounds<Pixels>>,
    scroll_y: Pixels,
    total_content_height: Pixels,
    last_viewport_height: Pixels,
    scroll_to_caret: bool,
    is_selecting: bool,
    context_menu: Option<Entity<StudioContextMenu>>,
    active_popover: Option<ActivePopover>,
    model_flyout_target: Option<ModelFlyoutTarget>,
    model_flyout_narrow_in_level2: bool,
    model_hover_pending: Option<ModelFlyoutTarget>,
    model_hover_task: gpui::Task<()>,
    model_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    model_level1_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    model_level2_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    perm_trigger_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    model_list_scroll: ScrollHandle,
    model_search_input: Entity<StudioTextInput>,
    model_search_query: String,
    worktree_cleanup_state: WorktreeCleanupState,
    worktree_cleanup_error: Option<String>,
    plane_switch_error: Option<String>,
    popover_spring: SpringValue,
    popover_motion_clock: FrameTickClock,
    ws_pill_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    tasks_pill_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    context_pill_bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
    task_popover_scroll: ScrollHandle,
    slash_popup_scroll: ScrollHandle,
    saved_draft_before_edit: Option<crate::runtime_bridge::ComposerDraftRestore>,
    pending_edit_input_sync: bool,
    mention_range: Option<Range<usize>>,
    mention_query: String,
    mention_items: Vec<MentionCandidateDto>,
    slash_range: Option<Range<usize>>,
    slash_query: String,
    slash_items: Vec<SlashItem>,
    completion_index: usize,
    pending_images: Vec<PendingImageAttachment>,
    pending_files: Vec<PendingFileAttachment>,
    pending_snippets: Vec<PendingTextSnippet>,
    snippet_seq: u64,
    undo_stack: Vec<ComposerUndoEntry>,
    is_drag_over: bool,
    pending_trust_prompt_mode: Option<AgentModeDto>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
    #[cfg(test)]
    pub last_footer_bounds: std::rc::Rc<std::cell::RefCell<ComposerFooterBounds>>,
    #[cfg(test)]
    pub last_hud_bounds: std::rc::Rc<std::cell::RefCell<ComposerHudBounds>>,
}

impl ComposerView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_mode(bridge, false, cx)
    }

    pub fn new_compact(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_mode(bridge, true, cx)
    }

    fn new_with_mode(bridge: Entity<RuntimeBridge>, compact: bool, cx: &mut Context<Self>) -> Self {
        let initial_observer_key = bridge.read(cx).composer_observer_key();
        let initial_theme = bridge.read(cx).theme();
        let weak_for_model_search = cx.entity().downgrade();
        let weak_for_model_cancel = cx.entity().downgrade();
        let model_search_input = cx.new(|cx| {
            StudioTextInput::new(
                "composer-model-search-input",
                "Filter models…",
                initial_theme,
                cx,
            )
            .with_compact(true)
            .with_monospace(true)
            .on_change(move |val, _, cx| {
                let next = val.to_string();
                let _ = weak_for_model_search.update(cx, |this, cx| {
                    this.model_search_query = next;
                    cx.notify();
                });
            })
            .on_cancel(move |_, cx| {
                let _ = weak_for_model_cancel.update(cx, |this, cx| {
                    if this.model_flyout_target.is_some() {
                        this.model_flyout_target = None;
                        this.model_flyout_narrow_in_level2 = false;
                        this.model_search_query.clear();
                    } else {
                        this.set_active_popover(None, cx.reduce_motion());
                    }
                    cx.notify();
                });
            })
        });
        let initial_theme_variant = bridge.read(cx).theme_variant;
        cx.observe(&bridge, |this, b, cx| {
            let (key, t, has_ctx, has_draft, has_edit_load, has_active_edit) =
                b.read_with(cx, |br, _| {
                    (
                        br.composer_observer_key(),
                        br.theme(),
                        br.has_pending_composer_context(),
                        br.has_pending_composer_draft(),
                        br.has_pending_edit_load(),
                        br.active_edit_target().is_some(),
                    )
                });
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.model_search_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            if has_edit_load {
                if let Some(target) = b.update(cx, |br, _| br.take_pending_edit_load()) {
                    if this.saved_draft_before_edit.is_none() {
                        let reply_to = b.read(cx).active_reply_target().cloned();
                        this.saved_draft_before_edit =
                            Some(crate::runtime_bridge::ComposerDraftRestore {
                                text: this.content.to_string(),
                                reply_to,
                                images: this.pending_images.clone(),
                                files: this.pending_files.clone(),
                                snippets: this.pending_snippets.clone(),
                            });
                    }
                    let len = target.original_text.len();
                    this.content = target.original_text.into();
                    this.selected_range = len..len;
                    this.selection_reversed = false;
                    this.marked_range = None;
                    this.scroll_y = px(0.0);
                    this.scroll_to_caret = true;
                    this.pending_images.clear();
                    this.pending_files.clear();
                    this.pending_snippets.clear();
                    this.undo_stack.clear();
                    this.set_active_popover(None, cx.reduce_motion());
                    this.pending_edit_input_sync = true;
                    b.update(cx, |br, _| br.reply_target = None);
                    this.last_observer_key = b.read(cx).composer_observer_key();
                    cx.notify();
                    return;
                }
            }
            if !has_active_edit && this.saved_draft_before_edit.is_some() {
                // Session switched or edit target cleared externally; discard stale snapshot.
                this.saved_draft_before_edit = None;
            }
            if has_draft {
                if let Some(draft) = b.update(cx, |br, _| br.take_pending_composer_draft()) {
                    let len = draft.text.len();
                    this.content = draft.text.into();
                    this.selected_range = len..len;
                    this.selection_reversed = false;
                    this.marked_range = None;
                    this.pending_images = draft.images;
                    this.pending_files = draft.files;
                    this.pending_snippets = draft.snippets;
                    this.undo_stack.clear();
                    if let Some(reply) = draft.reply_to {
                        b.update(cx, |br, cx| {
                            br.set_reply_target(reply.turn_id, reply.full_text, cx);
                        });
                    } else {
                        b.update(cx, |br, _| br.reply_target = None);
                    }
                    this.last_observer_key = b.read(cx).composer_observer_key();
                    cx.notify();
                    return;
                }
            }
            if has_ctx {
                if let Some(ctx_block) = b.update(cx, |br, _| br.take_composer_context()) {
                    let current = this.content.to_string();
                    let next = if current.trim().is_empty() {
                        format!("{ctx_block}\n")
                    } else {
                        format!("{current}\n\n{ctx_block}\n")
                    };
                    let len = next.len();
                    this.content = next.into();
                    this.selected_range = len..len;
                    this.selection_reversed = false;
                    this.last_observer_key = b.read(cx).composer_observer_key();
                    cx.notify();
                    return;
                }
            }
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();
        Self {
            bridge,
            focus_handle: cx.focus_handle(),
            compact,
            content: "".into(),
            placeholder: if compact {
                "Ask Skarn… (@ files, / cmds)".into()
            } else {
                "Ask Skarn… (@ for files, / for commands)".into()
            },
            selected_range: 0..0,
            selection_reversed: false,
            marked_range: None,
            last_paragraphs: Vec::new(),
            last_line_height: px(20.0),
            last_bounds: None,
            scroll_y: px(0.0),
            total_content_height: px(20.0),
            last_viewport_height: px(COMPOSER_MIN_INPUT_HEIGHT_PX - COMPOSER_INPUT_CHROME_Y_PX),
            scroll_to_caret: false,
            is_selecting: false,
            context_menu: None,
            active_popover: None,
            model_flyout_target: None,
            model_flyout_narrow_in_level2: false,
            model_hover_pending: None,
            model_hover_task: gpui::Task::ready(()),
            model_trigger_bounds: Rc::new(Cell::new(None)),
            model_level1_bounds: Rc::new(Cell::new(None)),
            model_level2_bounds: Rc::new(Cell::new(None)),
            perm_trigger_bounds: Rc::new(Cell::new(None)),
            model_list_scroll: ScrollHandle::new(),
            model_search_input,
            model_search_query: String::new(),
            worktree_cleanup_state: WorktreeCleanupState::Idle,
            worktree_cleanup_error: None,
            plane_switch_error: None,
            popover_spring: SpringValue::new(1.0, SpringConfig::SNAPPY),
            popover_motion_clock: FrameTickClock::new(),
            ws_pill_bounds: Rc::new(Cell::new(None)),
            tasks_pill_bounds: Rc::new(Cell::new(None)),
            context_pill_bounds: Rc::new(Cell::new(None)),
            task_popover_scroll: ScrollHandle::new(),
            slash_popup_scroll: ScrollHandle::new(),
            saved_draft_before_edit: None,
            pending_edit_input_sync: false,
            mention_range: None,
            mention_query: String::new(),
            mention_items: Vec::new(),
            slash_range: None,
            slash_query: String::new(),
            slash_items: Vec::new(),
            completion_index: 0,
            pending_images: Vec::new(),
            pending_files: Vec::new(),
            pending_snippets: Vec::new(),
            snippet_seq: 0,
            undo_stack: Vec::new(),
            is_drag_over: false,
            pending_trust_prompt_mode: None,
            last_observer_key: initial_observer_key,
            last_theme_variant: initial_theme_variant,
            #[cfg(test)]
            last_footer_bounds: std::rc::Rc::new(std::cell::RefCell::new(
                ComposerFooterBounds::default(),
            )),
            #[cfg(test)]
            last_hud_bounds: std::rc::Rc::new(
                std::cell::RefCell::new(ComposerHudBounds::default()),
            ),
        }
    }

    fn open_workspace_popover(&mut self, reduce_motion: bool, cx: &mut Context<Self>) {
        let _ = self.open_workspace_popover_at(reduce_motion, current_epoch_secs(), cx);
    }

    fn open_workspace_popover_at(
        &mut self,
        reduce_motion: bool,
        now_epoch_secs: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        let was_open = self.active_popover == Some(ActivePopover::Workspace);
        self.set_active_popover(Some(ActivePopover::Workspace), reduce_motion);
        if !was_open {
            let active_plane_id = self.bridge.read(cx).active_session_plane().id;
            return self.bridge.update(cx, |b, cx| {
                b.refresh_plane_usage_if_stale_with_cx(active_plane_id, now_epoch_secs, cx)
            });
        }
        false
    }

    fn set_active_popover(&mut self, next: Option<ActivePopover>, reduce_motion: bool) {
        let prev = self.active_popover;
        self.active_popover = next;
        if next != Some(ActivePopover::Model) {
            self.model_flyout_target = None;
            self.model_flyout_narrow_in_level2 = false;
            self.model_hover_pending = None;
            self.model_hover_task = gpui::Task::ready(());
            self.model_search_query.clear();
            self.model_level1_bounds.set(None);
            self.model_level2_bounds.set(None);
        }
        if next != Some(ActivePopover::Mention) {
            self.mention_range = None;
        }
        if next != Some(ActivePopover::Slash) {
            self.slash_range = None;
        }
        if next != Some(ActivePopover::Workspace) {
            self.worktree_cleanup_state = WorktreeCleanupState::Idle;
            self.worktree_cleanup_error = None;
            self.plane_switch_error = None;
        }
        if next != Some(ActivePopover::PermissionMode) {
            self.pending_trust_prompt_mode = None;
        }
        if next == Some(ActivePopover::Tasks) && prev != Some(ActivePopover::Tasks) {
            self.task_popover_scroll.set_offset(point(px(0.0), px(0.0)));
        }
        if let Some(target) = next {
            if prev != Some(target) {
                if reduce_motion {
                    self.popover_spring.snap_to(1.0);
                    self.popover_motion_clock.reset();
                } else {
                    self.popover_spring.snap_to(0.0);
                    self.popover_spring.set_target(1.0, false);
                    self.popover_motion_clock.reset();
                }
            }
        } else {
            self.popover_spring.snap_to(1.0);
            self.popover_motion_clock.reset();
        }
    }

    fn theme(&self, cx: &App) -> StudioTheme {
        self.bridge.read(cx).theme()
    }

    fn refresh_completion_triggers(&mut self, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let text = self.content.as_ref();

        if let Some((start, query)) = detect_at_trigger(text, cursor) {
            let items = self.bridge.read(cx).search_mentions(&query, Some(12));
            self.mention_range = Some(start..cursor);
            self.mention_query = query;
            self.mention_items = items;
            self.slash_range = None;
            self.slash_items.clear();
            self.completion_index = 0;
            self.active_popover = Some(ActivePopover::Mention);
            return;
        }

        if let Some((start, query)) = detect_slash_trigger(text, cursor) {
            let (skills, plane_commands, is_external_plane) = self.bridge.read_with(cx, |b, _| {
                let plane = b.active_session_plane();
                (
                    b.available_skills(),
                    b.active_plane_slash_commands(),
                    !plane.id.is_native_skarn(),
                )
            });
            let items =
                build_slash_items_with_plane(&query, &skills, &plane_commands, is_external_plane);
            self.slash_range = Some(start..cursor);
            self.slash_query = query;
            self.slash_items = items;
            self.mention_range = None;
            self.mention_items.clear();
            self.completion_index = 0;
            self.active_popover = Some(ActivePopover::Slash);
            return;
        }

        if matches!(
            self.active_popover,
            Some(ActivePopover::Mention | ActivePopover::Slash)
        ) {
            self.set_active_popover(None, cx.reduce_motion());
        }
    }

    fn apply_mention(
        &mut self,
        candidate: &MentionCandidateDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(range) = self.mention_range.clone() {
            let insert = format!("@{} ", candidate.path);
            let s = range.start.min(self.content.len());
            let e = range.end.min(self.content.len());
            let next = format!("{}{}{}", &self.content[..s], insert, &self.content[e..]);
            self.content = next.into();
            let new_cursor = s + insert.len();
            self.selected_range = new_cursor..new_cursor;
            self.selection_reversed = false;
            window.notify_text_input_changed(&self.focus_handle);
        }
        self.set_active_popover(None, cx.reduce_motion());
        self.mention_range = None;
        cx.notify();
    }

    fn apply_slash(&mut self, item: &SlashItem, window: &mut Window, cx: &mut Context<Self>) {
        self.set_active_popover(None, cx.reduce_motion());
        self.slash_range = None;
        match item.id {
            "compact" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| b.compact_active_context(cx));
            }
            "deepen" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| {
                    b.set_reasoning_effort(Some("high".to_string()), cx);
                });
            }
            "plan" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| {
                    b.set_work_mode(ComposerWorkMode::Plan, cx);
                    b.set_permission_mode(AgentModeDto::ReadOnly, cx);
                });
            }
            "new" => {
                self.clear_input(window);
                self.bridge.update(cx, |b, cx| b.new_session(cx));
            }
            "review" => {
                let text =
                    "Review my current workspace changes for bugs, edge cases, and test gaps.";
                self.content = text.into();
                let len = text.len();
                self.selected_range = len..len;
                window.notify_text_input_changed(&self.focus_handle);
            }
            _ => {
                let insert = format!("{} ", item.command);
                self.content = insert.clone().into();
                let len = insert.len();
                self.selected_range = len..len;
                window.notify_text_input_changed(&self.focus_handle);
            }
        }
        cx.notify();
    }

    fn clear_input(&mut self, window: &mut Window) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.scroll_y = px(0.0);
        self.scroll_to_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
    }

    fn push_undo(&mut self, entry: ComposerUndoEntry) {
        if self.undo_stack.last() == Some(&entry) {
            return;
        }
        if self.undo_stack.len() >= COMPOSER_UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
    }

    fn snapshot_for_undo(&self) -> ComposerUndoEntry {
        ComposerUndoEntry {
            content: self.content.to_string(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(prev) = self.undo_stack.pop() {
            self.content = prev.content.into();
            let max = self.content.len();
            self.selected_range =
                prev.selected_range.start.min(max)..prev.selected_range.end.min(max);
            self.selection_reversed = prev.selection_reversed;
            self.marked_range = None;
            self.scroll_to_caret = true;
            window.notify_text_input_changed(&self.focus_handle);
            self.refresh_completion_triggers(cx);
            cx.notify();
        }
    }

    fn indent_selection_in_fence(
        &mut self,
        outdent: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.push_undo(self.snapshot_for_undo());
        let text = self.content.to_string();
        let sel_s = self.selected_range.start.min(text.len());
        let sel_e = self.selected_range.end.min(text.len());
        let block_start = text[..sel_s].rfind('\n').map_or(0, |i| i + 1);
        let block_end = text[sel_e..].find('\n').map_or(text.len(), |i| sel_e + i);
        let slice = &text[block_start..block_end];

        let mut updated = String::with_capacity(slice.len() + 16);
        let mut first_line_delta: isize = 0;
        let mut total_delta: isize = 0;

        for (idx, line) in slice.split('\n').enumerate() {
            if idx > 0 {
                updated.push('\n');
            }
            if outdent {
                let removable = line
                    .bytes()
                    .take(COMPOSER_INDENT.len())
                    .take_while(|&b| b == b' ')
                    .count();
                let removed = if removable == 0 && line.starts_with('\t') {
                    1
                } else {
                    removable
                };
                updated.push_str(&line[removed..]);
                if idx == 0 {
                    first_line_delta = -(removed as isize);
                }
                total_delta -= removed as isize;
            } else {
                updated.push_str(COMPOSER_INDENT);
                updated.push_str(line);
                if idx == 0 {
                    first_line_delta = COMPOSER_INDENT.len() as isize;
                }
                total_delta += COMPOSER_INDENT.len() as isize;
            }
        }

        let next = format!("{}{}{}", &text[..block_start], updated, &text[block_end..]);
        self.content = next.into();
        let new_s = ((sel_s as isize) + first_line_delta).max(block_start as isize) as usize;
        let new_e = ((sel_e as isize) + total_delta).max(new_s as isize) as usize;
        self.selected_range = new_s.min(self.content.len())..new_e.min(self.content.len());
        self.scroll_to_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn accept_completion(
        &mut self,
        _: &AcceptCompletion,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.active_popover {
            Some(ActivePopover::Mention) => {
                if let Some(item) = self.mention_items.get(self.completion_index).cloned() {
                    self.apply_mention(&item, window, cx);
                }
                return;
            }
            Some(ActivePopover::Slash) => {
                if let Some(item) = self.slash_items.get(self.completion_index).cloned() {
                    self.apply_slash(&item, window, cx);
                }
                return;
            }
            _ => {}
        }
        // Inside a fenced code block, Tab indents cleanly without stealing popover accept.
        if cursor_fence_state(self.content.as_ref(), self.cursor_offset()).is_some() {
            self.indent_selection_in_fence(false, window, cx);
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    #[cfg(test)]
    pub(crate) fn task_popover_scroll_offset(&self) -> gpui::Point<Pixels> {
        self.task_popover_scroll.offset()
    }

    #[cfg(test)]
    pub(crate) fn hud_bounds_snapshot(&self) -> ComposerHudBounds {
        self.last_hud_bounds.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn is_tasks_popover_open(&self) -> bool {
        self.active_popover == Some(ActivePopover::Tasks)
    }

    #[cfg(test)]
    pub(crate) fn is_workspace_popover_open(&self) -> bool {
        self.active_popover == Some(ActivePopover::Workspace)
    }

    fn toggle_work_mode(
        &mut self,
        _: &ToggleWorkMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Inside a fenced code block, Shift+Tab outdents without stealing Plan Mode toggle outside fences.
        if cursor_fence_state(self.content.as_ref(), self.cursor_offset()).is_some() {
            self.indent_selection_in_fence(true, window, cx);
            return;
        }
        self.bridge.update(cx, |b, cx| b.toggle_work_mode(cx));
    }

    fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.scroll_to_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
        if self.selection_reversed {
            self.selected_range.start = clamped;
        } else {
            self.selected_range.end = clamped;
        }
        if self.selected_range.end < self.selected_range.start {
            self.selection_reversed = !self.selection_reversed;
            self.selected_range = self.selected_range.end..self.selected_range.start;
        }
        self.scroll_to_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    fn next_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .find_map(|(idx, _)| (idx > offset).then_some(idx))
            .unwrap_or(self.content.len())
    }

    fn offset_from_utf16(&self, offset: usize) -> usize {
        let mut utf8_offset = 0;
        let mut utf16_count = 0;
        for ch in self.content.chars() {
            if utf16_count >= offset {
                break;
            }
            utf16_count += ch.len_utf16();
            utf8_offset += ch.len_utf8();
        }
        utf8_offset
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        let mut utf16_offset = 0;
        let mut utf8_count = 0;
        for ch in self.content.chars() {
            if utf8_count >= offset {
                break;
            }
            utf8_count += ch.len_utf8();
            utf16_offset += ch.len_utf16();
        }
        utf16_offset
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.offset_to_utf16(range.start)..self.offset_to_utf16(range.end)
    }

    fn range_from_utf16(&self, range_utf16: &Range<usize>) -> Range<usize> {
        self.offset_from_utf16(range_utf16.start)..self.offset_from_utf16(range_utf16.end)
    }

    fn position_for_byte(&self, byte_index: usize) -> Option<Point<Pixels>> {
        let bounds = self.last_bounds?;
        for para in &self.last_paragraphs {
            if byte_index >= para.byte_range.start && byte_index <= para.byte_range.end {
                let local_ix = byte_index - para.byte_range.start;
                if let Some(pos) = para
                    .line
                    .position_for_index(local_ix, self.last_line_height)
                {
                    return Some(point(
                        bounds.left() + pos.x,
                        bounds.top() + para.top_offset - self.scroll_y + pos.y,
                    ));
                }
            }
        }
        Some(bounds.origin)
    }

    fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
        if self.content.is_empty() {
            return 0;
        }
        let Some(bounds) = self.last_bounds else {
            return 0;
        };
        if position.y < bounds.top() && f32::from(self.scroll_y) <= 0.5 {
            return 0;
        }
        let rel_y = (position.y - bounds.top() + self.scroll_y).max(px(0.0));
        let rel_x = (position.x - bounds.left()).max(px(0.0));
        for para in &self.last_paragraphs {
            if rel_y >= para.top_offset && rel_y <= para.top_offset + para.height {
                let local_y = rel_y - para.top_offset;
                let idx = match para
                    .line
                    .closest_index_for_position(point(rel_x, local_y), self.last_line_height)
                {
                    Ok(i) | Err(i) => i,
                };
                return (para.byte_range.start + idx).min(para.byte_range.end);
            }
        }
        self.content.len()
    }

    fn send_prompt(&mut self, _: &SendPrompt, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                if let Some(item) = self.mention_items.get(self.completion_index).cloned() {
                    self.apply_mention(&item, window, cx);
                    return;
                }
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                if let Some(item) = self.slash_items.get(self.completion_index).cloned() {
                    self.apply_slash(&item, window, cx);
                    return;
                }
            }
            _ => {}
        }
        self.submit_current_prompt(window, cx);
    }

    pub fn add_pending_image(
        &mut self,
        attachment: PendingImageAttachment,
        cx: &mut Context<Self>,
    ) {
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
            return;
        }
        self.bridge.read(cx).persist_pending_image(&attachment);
        self.pending_images.push(attachment);
        cx.notify();
    }

    pub fn remove_pending_image(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.pending_images.iter().position(|img| img.id == id) {
            let removed = self.pending_images.remove(pos);
            self.bridge.read(cx).remove_pending_image(&removed.id);
            cx.notify();
        }
    }

    pub fn remove_pending_file(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(pos) = self.pending_files.iter().position(|f| f.id == id) {
            self.pending_files.remove(pos);
            cx.notify();
        }
    }

    /// Partition and attach dropped/pasted/picked paths:
    /// raster images keep the multimodal pipeline; other regular files attach as lightweight
    /// `AttachmentKindDto::File` references (metadata-only, deduplicated, capped).
    pub fn attach_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> usize {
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

    fn open_image_picker(&mut self, cx: &mut Context<Self>) {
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

    fn render_pending_image_tray(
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

    fn render_pending_file_tray(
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

    fn render_pending_snippet_tray(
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

    fn queue_prompt(&mut self, _: &QueuePrompt, window: &mut Window, cx: &mut Context<Self>) {
        self.enqueue_current_prompt(window, cx);
    }

    fn clear_composer_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.pending_images.clear();
        self.pending_files.clear();
        self.pending_snippets.clear();
        self.set_active_popover(None, cx.reduce_motion());
        self.undo_stack.clear();
        self.bridge.update(cx, |b, _| {
            b.reply_target = None;
            b.pending_composer_focus = false;
        });
        window.notify_text_input_changed(&self.focus_handle);
    }

    fn enqueue_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_text = self.content.to_string();
        let reply_to = self.bridge.read(cx).active_reply_target().cloned();
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        if raw_text.trim().is_empty() && !has_images && !has_files && !has_snippets {
            return;
        }
        let is_running = self.bridge.read(cx).is_active_turn_running();
        if !is_running {
            self.submit_current_prompt(window, cx);
            return;
        }
        let Some(session_id) = self.bridge.read(cx).active_session_id.clone() else {
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Error,
                    "No active session",
                    Some("Draft preserved in composer.".into()),
                    None,
                    cx,
                );
            });
            return;
        };
        let images = self.pending_images.clone();
        let files = self.pending_files.clone();
        let snippets = self.pending_snippets.clone();
        let queued_id = self.bridge.update(cx, |b, cx| {
            b.enqueue_prompt(session_id, raw_text, reply_to, images, files, snippets, cx)
        });
        if queued_id.is_some() {
            // Zero-Loss Invariant: clear composer only AFTER the prompt is safely queued.
            self.clear_composer_draft(window, cx);
        }
        cx.notify();
    }

    fn cancel_edit_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let saved = self.saved_draft_before_edit.take();
        self.bridge.update(cx, |b, cx| b.clear_edit_target(cx));
        if let Some(draft) = saved {
            let len = draft.text.len();
            self.content = draft.text.into();
            self.selected_range = len..len;
            self.selection_reversed = false;
            self.marked_range = None;
            self.scroll_y = px(0.0);
            self.scroll_to_caret = true;
            self.pending_images = draft.images;
            self.pending_files = draft.files;
            self.pending_snippets = draft.snippets;
            self.undo_stack.clear();
            let reply = draft.reply_to;
            self.bridge.update(cx, |b, cx| {
                if let Some(r) = reply {
                    b.set_reply_target(r.turn_id, r.full_text, cx);
                } else {
                    b.clear_reply_target(cx);
                }
            });
            self.set_active_popover(None, cx.reduce_motion());
            window.notify_text_input_changed(&self.focus_handle);
        }
        cx.notify();
    }

    fn submit_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw_text = self.content.to_string();
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        if raw_text.trim().is_empty() && !has_images && !has_files && !has_snippets {
            return;
        }
        if has_images && !self.bridge.read(cx).active_model_supports_vision() {
            // Keep draft & attachments intact; inline StudioCallout explains why send is blocked.
            cx.notify();
            return;
        }
        let edit_target = self.bridge.read(cx).active_edit_target().cloned();
        let reply_to = self.bridge.read(cx).active_reply_target().cloned();
        let (is_running, can_steer, active_sid) = self.bridge.read_with(cx, |b, _| {
            (
                b.is_active_turn_running(),
                b.can_steer_active_turn(),
                b.active_session_id.clone(),
            )
        });
        if let Some(edit) = edit_target {
            if is_running {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Warn,
                        "Stop the current run before editing an earlier prompt",
                        None,
                        None,
                        cx,
                    );
                });
                return;
            }
            let prompt =
                format_prompt_with_reply_and_snippets(&raw_text, None, &self.pending_snippets);
            let mut attachments = self
                .pending_images
                .iter()
                .map(|img| img.to_attachment_dto())
                .collect::<Vec<_>>();
            attachments.extend(self.pending_files.iter().map(|f| f.to_attachment_dto()));
            let edit_res = self.bridge.update(cx, |b, cx| {
                b.edit_message_checked(edit.session_id, edit.message_id, prompt, attachments, cx)
            });
            match edit_res {
                Ok(()) => {
                    self.saved_draft_before_edit = None;
                    self.clear_composer_draft(window, cx);
                }
                Err(err) => {
                    self.bridge.update(cx, |b, cx| {
                        b.push_toast(
                            ToastTone::Error,
                            "Prompt could not be updated",
                            Some(err),
                            None,
                            cx,
                        );
                    });
                }
            }
            cx.notify();
            return;
        }
        if is_running {
            let images = self.pending_images.clone();
            let files = self.pending_files.clone();
            let snippets = self.pending_snippets.clone();
            if can_steer {
                let steer_res = self.bridge.update(cx, |b, cx| {
                    b.steer_turn_with_context(
                        raw_text.clone(),
                        reply_to.clone(),
                        images.clone(),
                        files.clone(),
                        snippets.clone(),
                        cx,
                    )
                });
                if steer_res.is_ok() {
                    // Zero-Loss Invariant: clear only after runtime accepted the steer.
                    self.clear_composer_draft(window, cx);
                    cx.notify();
                    return;
                }
            }
            // Active turn cannot accept live steering (or steer fell back):
            // auto-enqueue into the per-session Follow-Up Queue instead of dropping!
            if let Some(sid) = active_sid {
                let queued_id = self.bridge.update(cx, |b, cx| {
                    let id = b.enqueue_prompt(sid, raw_text, reply_to, images, files, snippets, cx);
                    if id.is_some() {
                        b.push_toast(
                            ToastTone::Info,
                            "Queued for after current turn",
                            None,
                            None,
                            cx,
                        );
                    }
                    id
                });
                if queued_id.is_some() {
                    self.clear_composer_draft(window, cx);
                }
            } else {
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Error,
                        "Could not queue prompt",
                        Some("No active session. Draft preserved.".into()),
                        None,
                        cx,
                    );
                });
            }
            cx.notify();
            return;
        }
        let prompt = format_prompt_with_reply_and_snippets(
            &raw_text,
            reply_to.as_ref(),
            &self.pending_snippets,
        );
        let mut attachments = self
            .pending_images
            .iter()
            .map(|img| img.to_attachment_dto())
            .collect::<Vec<_>>();
        attachments.extend(self.pending_files.iter().map(|f| f.to_attachment_dto()));
        let send_res = self.bridge.update(cx, |b, cx| {
            b.send_prompt_with_attachments_checked(prompt, attachments, cx)
        });
        match send_res {
            Ok(()) => {
                // Zero-Loss Invariant: clear only after dispatch succeeded.
                self.clear_composer_draft(window, cx);
            }
            Err(err) => {
                // Preserve draft, reply_to, images, and snippets intact on failure.
                self.bridge.update(cx, |b, cx| {
                    b.push_toast(
                        ToastTone::Error,
                        "Message could not be sent",
                        Some(err),
                        None,
                        cx,
                    );
                });
            }
        }
        cx.notify();
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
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

    fn cancel_turn(&mut self, _: &CancelTurn, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_popover == Some(ActivePopover::Model) && self.model_flyout_target.is_some() {
            self.model_flyout_target = None;
            self.model_flyout_narrow_in_level2 = false;
            self.model_search_query.clear();
            cx.notify();
            return;
        }
        if self.active_popover.is_some() {
            self.set_active_popover(None, cx.reduce_motion());
            cx.notify();
            return;
        }
        if self.pending_trust_prompt_mode.is_none()
            && self.bridge.read(cx).active_edit_target().is_some()
        {
            self.cancel_edit_mode(window, cx);
            return;
        }
        if self.pending_trust_prompt_mode.is_none()
            && self.bridge.read(cx).active_reply_target().is_some()
        {
            self.bridge.update(cx, |b, cx| b.clear_reply_target(cx));
            return;
        }
        self.bridge.update(cx, |b, cx| b.stop_active_turn(cx));
    }

    fn left(&mut self, _: &Left, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.previous_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.start, window, cx);
        }
    }

    fn right(&mut self, _: &Right, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            self.move_to(self.next_boundary(self.cursor_offset()), window, cx);
        } else {
            self.move_to(self.selected_range.end, window, cx);
        }
    }

    fn up(&mut self, _: &Up, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                self.completion_index = self.completion_index.saturating_sub(1);
                cx.notify();
                return;
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                self.completion_index = self.completion_index.saturating_sub(1);
                let child_ix = slash_scroll_child_index(&self.slash_items, self.completion_index);
                self.slash_popup_scroll.scroll_to_item(child_ix);
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Some(pos) = self.position_for_byte(self.cursor_offset()) {
            let target = point(pos.x, pos.y - self.last_line_height * 0.5);
            let idx = self.index_for_mouse_position(target);
            self.move_to(idx, window, cx);
        }
    }

    fn down(&mut self, _: &Down, window: &mut Window, cx: &mut Context<Self>) {
        match self.active_popover {
            Some(ActivePopover::Mention) if !self.mention_items.is_empty() => {
                self.completion_index =
                    (self.completion_index + 1).min(self.mention_items.len() - 1);
                cx.notify();
                return;
            }
            Some(ActivePopover::Slash) if !self.slash_items.is_empty() => {
                self.completion_index = (self.completion_index + 1).min(self.slash_items.len() - 1);
                let child_ix = slash_scroll_child_index(&self.slash_items, self.completion_index);
                self.slash_popup_scroll.scroll_to_item(child_ix);
                cx.notify();
                return;
            }
            _ => {}
        }
        if let Some(pos) = self.position_for_byte(self.cursor_offset()) {
            let target = point(pos.x, pos.y + self.last_line_height * 1.5);
            let idx = self.index_for_mouse_position(target);
            self.move_to(idx, window, cx);
        }
    }

    fn select_left(&mut self, _: &SelectLeft, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.previous_boundary(self.cursor_offset()), window, cx);
    }

    fn select_right(&mut self, _: &SelectRight, window: &mut Window, cx: &mut Context<Self>) {
        self.select_to(self.next_boundary(self.cursor_offset()), window, cx);
    }

    fn select_all(&mut self, _: &SelectAll, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_range = 0..self.content.len();
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn home(&mut self, _: &Home, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let line_start = self.content[..cursor].rfind('\n').map_or(0, |i| i + 1);
        self.move_to(line_start, window, cx);
    }

    fn end(&mut self, _: &End, window: &mut Window, cx: &mut Context<Self>) {
        let cursor = self.cursor_offset();
        let line_end = self.content[cursor..]
            .find('\n')
            .map_or(self.content.len(), |i| cursor + i);
        self.move_to(line_end, window, cx);
    }

    fn backspace(&mut self, _: &Backspace, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let prev = self.previous_boundary(self.cursor_offset());
            if prev == self.cursor_offset() {
                return;
            }
            self.select_to(prev, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn delete(&mut self, _: &Delete, window: &mut Window, cx: &mut Context<Self>) {
        if self.selected_range.is_empty() {
            let next = self.next_boundary(self.cursor_offset());
            if next == self.cursor_offset() {
                return;
            }
            self.select_to(next, window, cx);
        }
        self.replace_text_in_range(None, "", window, cx);
    }

    fn paste(&mut self, _: &Paste, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        // 1. Prefer clipboard image captures (Windows Snipping Tool / CF_DIB / BMP / PNG).
        for entry in item.entries() {
            if let ClipboardEntry::Image(clip_img) = entry {
                match from_clipboard_image(clip_img) {
                    Ok(att) => {
                        self.add_pending_image(att, cx);
                    }
                    Err(err) => {
                        self.bridge.update(cx, |b, cx| {
                            b.push_toast(
                                ToastTone::Error,
                                "Could not paste image",
                                Some(err),
                                None,
                                cx,
                            );
                        });
                    }
                }
                return;
            }
        }
        // 2. Check Explorer-copied file/image paths before falling back to text paste.
        let mut pasted_paths = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry {
                pasted_paths.extend(ext_paths.0.iter().cloned());
            }
        }
        if !pasted_paths.is_empty() {
            self.attach_paths(pasted_paths, cx);
            return;
        }
        // 3. Fallback to smart plain-text paste (large-paste guard + script auto-fencing).
        if let Some(text) = item.text() {
            self.apply_smart_text_paste(&text, false, window, cx);
        }
    }

    fn paste_raw(&mut self, _: &PasteRaw, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        if let Some(text) = item.text() {
            self.apply_smart_text_paste(&text, true, window, cx);
        }
    }

    fn copy(&mut self, _: &Copy, _: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
        }
    }

    fn cut(&mut self, _: &Cut, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected_range.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(
                self.content[self.selected_range.clone()].to_string(),
            ));
            self.replace_text_in_range(None, "", window, cx);
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.is_selecting = true;
        window.focus(&self.focus_handle, cx);
        window.request_virtual_keyboard();
        if event.modifiers.shift {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        } else {
            self.move_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_mouse_up(&mut self, _: &MouseUpEvent, _window: &mut Window, _: &mut Context<Self>) {
        self.is_selecting = false;
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_selecting {
            self.select_to(self.index_for_mouse_position(event.position), window, cx);
        }
    }

    fn on_scroll_wheel(
        &mut self,
        event: &gpui::ScrollEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let max_scroll = (self.total_content_height - self.last_viewport_height).max(px(0.0));
        if f32::from(max_scroll) <= 0.5 {
            return;
        }
        let delta_y = event.delta.pixel_delta(self.last_line_height).y;
        let next = (self.scroll_y - delta_y).clamp(px(0.0), max_scroll);
        if (next - self.scroll_y).abs() > px(0.25) {
            self.scroll_y = next;
            self.scroll_to_caret = false;
            cx.notify();
        }
    }

    fn paste_clipboard_image_only(&mut self, cx: &mut Context<Self>) {
        let Some(item) = cx.read_from_clipboard() else {
            return;
        };
        for entry in item.entries() {
            if let ClipboardEntry::Image(clip_img) = entry {
                match from_clipboard_image(clip_img) {
                    Ok(att) => self.add_pending_image(att, cx),
                    Err(err) => {
                        self.bridge.update(cx, |b, cx| {
                            b.push_toast(
                                ToastTone::Error,
                                "Could not paste image",
                                Some(err),
                                None,
                                cx,
                            );
                        });
                    }
                }
                return;
            }
        }
        let mut pasted_paths = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry {
                pasted_paths.extend(ext_paths.0.iter().cloned());
            }
        }
        if !pasted_paths.is_empty() {
            self.attach_paths(pasted_paths, cx);
        }
    }

    fn open_context_menu(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.stop_propagation();
        let has_sel = !self.selected_range.is_empty();
        let has_text = !self.content.is_empty();
        let (has_clip_text, has_clip_image) = cx
            .read_from_clipboard()
            .map(|item| {
                let text = item.text().is_some_and(|t| !t.is_empty());
                let img = item.entries().iter().any(|entry| match entry {
                    ClipboardEntry::Image(_) => true,
                    ClipboardEntry::ExternalPaths(p) => !p.0.is_empty(),
                    _ => false,
                });
                (text, img)
            })
            .unwrap_or((false, false));

        let this_cut = cx.entity().clone();
        let this_copy = this_cut.clone();
        let this_paste = this_cut.clone();
        let this_paste_img = this_cut.clone();
        let this_select_all = this_cut.clone();
        let this_clear = this_cut.clone();
        let this_dismiss = this_cut.clone();

        let mut entries = vec![
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-cut", "Cut", move |w, cx| {
                    this_cut.update(cx, |s, cx| s.cut(&Cut, w, cx));
                })
                .with_shortcut("Ctrl+X")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-copy", "Copy", move |w, cx| {
                    this_copy.update(cx, |s, cx| s.copy(&Copy, w, cx));
                })
                .with_icon(StudioIcon::Copy)
                .with_shortcut("Ctrl+C")
                .disabled(!has_sel),
            ),
            ContextMenuEntry::Action(
                ContextMenuItem::new("composer-paste", "Paste", move |w, cx| {
                    this_paste.update(cx, |s, cx| s.paste(&Paste, w, cx));
                })
                .with_shortcut("Ctrl+V")
                .disabled(!has_clip_text && !has_clip_image),
            ),
        ];

        if has_clip_image {
            entries.push(ContextMenuEntry::Action(
                ContextMenuItem::new("composer-paste-image", "Paste Image", move |_, cx| {
                    this_paste_img.update(cx, |s, cx| s.paste_clipboard_image_only(cx));
                })
                .with_icon(StudioIcon::Image),
            ));
        }

        entries.push(ContextMenuEntry::Separator);
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("composer-select-all", "Select All", move |w, cx| {
                this_select_all.update(cx, |s, cx| s.select_all(&SelectAll, w, cx));
            })
            .with_shortcut("Ctrl+A")
            .disabled(!has_text),
        ));
        entries.push(ContextMenuEntry::Action(
            ContextMenuItem::new("composer-clear", "Clear", move |w, cx| {
                this_clear.update(cx, |s, cx| {
                    s.clear_input(w);
                    cx.notify();
                });
            })
            .with_icon(StudioIcon::Trash)
            .disabled(!has_text),
        ));

        let theme = self.theme(cx);
        let return_focus = Some(self.focus_handle.clone());
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                event.position,
                entries,
                return_focus,
                move |_, cx| {
                    this_dismiss.update(cx, |s, cx| {
                        s.context_menu = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        self.context_menu = Some(menu);
        cx.notify();
    }
}

impl Focusable for ComposerView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl EntityInputHandler for ComposerView {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.range_from_utf16(&range_utf16);
        actual_range.replace(self.range_to_utf16(&range));
        Some(self.content[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.range_to_utf16(&self.selected_range),
            reversed: self.selection_reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected_range = self.range_from_utf16(&range_utf16);
        self.selection_reversed = false;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    fn text_length_utf16(
        &mut self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        Some(self.content.encode_utf16().count())
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked_range
            .as_ref()
            .map(|range| self.range_to_utf16(range))
    }

    fn unmark_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked_range = None;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let next = self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        self.content = next.into();
        let new_cursor = range.start + new_text.len();
        self.selected_range = new_cursor..new_cursor;
        self.selection_reversed = false;
        self.marked_range.take();
        self.scroll_to_caret = true;
        window.notify_text_input_changed(&self.focus_handle);
        self.refresh_completion_triggers(cx);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.range_from_utf16(r))
            .or(self.marked_range.clone())
            .unwrap_or(self.selected_range.clone());
        let next = self.content[0..range.start].to_owned() + new_text + &self.content[range.end..];
        self.content = next.into();
        if !new_text.is_empty() {
            self.marked_range = Some(range.start..range.start + new_text.len());
        } else {
            self.marked_range = None;
        }
        let insertion_start_utf16 = self.offset_to_utf16(range.start);
        let inserted_len_utf16 = new_text.encode_utf16().count();
        self.selected_range = new_selected_range_utf16
            .map(|sel| {
                self.range_from_utf16(
                    &(insertion_start_utf16 + sel.start.min(inserted_len_utf16)
                        ..insertion_start_utf16 + sel.end.min(inserted_len_utf16)),
                )
            })
            .unwrap_or_else(|| range.start + new_text.len()..range.start + new_text.len());
        self.selection_reversed = false;
        window.notify_text_input_changed(&self.focus_handle);
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.range_from_utf16(&range_utf16);
        let start_pos = self.position_for_byte(range.start)?;
        let end_pos = self.position_for_byte(range.end)?;
        Some(
            Bounds::from_corners(
                start_pos,
                point(
                    end_pos.x.max(start_pos.x + px(2.0)),
                    end_pos.y + self.last_line_height,
                ),
            )
            .intersect(&bounds),
        )
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        let idx = self.index_for_mouse_position(point);
        Some(self.offset_to_utf16(idx))
    }
}

struct ComposerTextElement {
    composer: Entity<ComposerView>,
    placeholder: SharedString,
}

struct ComposerPrepaint {
    paragraphs: Vec<ShapedParagraph>,
    cursor: Option<PaintQuad>,
    selection: Vec<PaintQuad>,
    scrollbar_thumb: Option<PaintQuad>,
    line_height: Pixels,
    scroll_y: Pixels,
    total_content_height: Pixels,
    viewport_height: Pixels,
    show_placeholder: bool,
}

impl Element for ComposerTextElement {
    type RequestLayoutState = ();
    type PrepaintState = ComposerPrepaint;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let line_height = window.line_height();
        let (content, last_width) = {
            let state = self.composer.read(cx);
            (
                state.content.clone(),
                state.last_bounds.map(|b| f32::from(b.size.width)),
            )
        };
        let min_inner_h = COMPOSER_MIN_INPUT_HEIGHT_PX - COMPOSER_INPUT_CHROME_Y_PX;
        let max_inner_h = COMPOSER_MAX_INPUT_HEIGHT_PX - COMPOSER_INPUT_CHROME_Y_PX;
        // Estimate wrapped visual lines safely using known box width (or conservative fallback)
        // so the composer auto-grows cleanly from 44px up to 180px without ever clipping footer.
        let approx_chars_per_line = (last_width.unwrap_or(280.0) / 7.2).max(16.0);
        let estimated_lines = content
            .split('\n')
            .take(COMPOSER_MAX_SHAPED_PARAGRAPHS)
            .map(|raw| {
                let chars = raw.chars().count().max(1) as f32;
                (chars / approx_chars_per_line).ceil().max(1.0) as usize
            })
            .sum::<usize>()
            .max(1);
        let desired_h =
            (estimated_lines as f32 * f32::from(line_height)).clamp(min_inner_h, max_inner_h);
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.min_size.width = px(0.0).into();
        style.size.height = px(desired_h).into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let state = self.composer.read(cx);
        let theme = state.theme(cx);
        let content = state.content.clone();
        let placeholder = self.placeholder.clone();
        let selected_range = state.selected_range.clone();
        let marked_range = state.marked_range.clone();
        let cursor_offset = state.cursor_offset();
        let show_cursor = state.focus_handle.is_focused(window);
        let prev_scroll_y = state.scroll_y;
        let should_scroll_to_caret = state.scroll_to_caret;
        let text_style = window.text_style();
        let line_height = window.line_height();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let wrap_width = (bounds.size.width - px(6.0)).max(px(64.0));
        let viewport_height = bounds.size.height.max(line_height);
        let show_placeholder = content.is_empty();

        let (source_text, base_color, rich_enabled) = if show_placeholder {
            (placeholder, theme.ink_disabled, false)
        } else {
            (
                content.clone(),
                theme.ink_bright,
                state.bridge.read(cx).rich_composer_enabled,
            )
        };
        let base_font = text_style.font();

        let mut paragraphs = Vec::new();
        let mut y_offset = px(0.0);
        let mut byte_cursor = 0usize;
        let mut open_fence: Option<(char, usize, Option<String>)> = None;

        for (para_idx, raw_line) in source_text.as_ref().split('\n').enumerate() {
            if para_idx >= COMPOSER_MAX_SHAPED_PARAGRAPHS {
                break;
            }
            let line_len = raw_line.len();
            let byte_range = byte_cursor..byte_cursor + line_len;

            let (fence_for_line, is_fence_delim) = if rich_enabled {
                let trimmed = raw_line.trim_start();
                if let Some((fch, flen, ref lang)) = open_fence {
                    let count = trimmed.chars().take_while(|&c| c == fch).count();
                    let closes =
                        count >= flen && trimmed[count * fch.len_utf8()..].trim().is_empty();
                    if closes {
                        open_fence = None;
                        (None, true)
                    } else {
                        (Some(lang.as_deref()), false)
                    }
                } else if let Some(ch) = trimmed.chars().next().filter(|c| matches!(c, '`' | '~')) {
                    let count = trimmed.chars().take_while(|&c| c == ch).count();
                    let info = &trimmed[count * ch.len_utf8()..];
                    if count >= 3 && (ch != '`' || !info.contains('`')) {
                        let lang_tag = info
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim()
                            .to_string();
                        open_fence = Some((ch, count, (!lang_tag.is_empty()).then_some(lang_tag)));
                        (None, true)
                    } else {
                        (None, false)
                    }
                } else {
                    (None, false)
                }
            } else {
                (None, false)
            };

            let has_ime_mark = marked_range
                .as_ref()
                .is_some_and(|mr| mr.start < byte_range.end && mr.end > byte_range.start);
            let runs = if line_len == 0 {
                Vec::new()
            } else if rich_enabled && !has_ime_mark {
                build_composer_line_runs(
                    raw_line,
                    byte_cursor,
                    cursor_offset,
                    fence_for_line,
                    is_fence_delim,
                    &base_font,
                    theme,
                )
            } else {
                vec![TextRun {
                    len: line_len,
                    font: base_font.clone(),
                    color: base_color.into(),
                    background_color: None,
                    underline: has_ime_mark.then_some(UnderlineStyle {
                        color: Some(theme.pyrite.into()),
                        thickness: px(1.0),
                        wavy: false,
                    }),
                    strikethrough: None,
                }]
            };
            let shaped_lines = window
                .text_system()
                .shape_text(
                    raw_line.to_string().into(),
                    font_size,
                    &runs,
                    Some(wrap_width),
                    None,
                )
                .unwrap_or_default();
            for wrapped in shaped_lines {
                let para_height = wrapped.size(line_height).height.max(line_height);
                paragraphs.push(ShapedParagraph {
                    byte_range: byte_range.clone(),
                    line: wrapped,
                    top_offset: y_offset,
                    height: para_height,
                });
                y_offset += para_height;
            }
            byte_cursor += line_len + 1;
        }

        let total_content_height = y_offset.max(line_height);
        let max_scroll_y = (total_content_height - viewport_height).max(px(0.0));
        let mut scroll_y = if show_placeholder {
            px(0.0)
        } else {
            prev_scroll_y.clamp(px(0.0), max_scroll_y)
        };

        // Locate caret relative to content top so we can auto-scroll-to-caret cleanly.
        let mut caret_pos: Option<Point<Pixels>> = None;
        if !show_placeholder {
            for para in &paragraphs {
                if cursor_offset >= para.byte_range.start && cursor_offset <= para.byte_range.end {
                    let local_ix = cursor_offset - para.byte_range.start;
                    if let Some(pos) = para.line.position_for_index(local_ix, line_height) {
                        caret_pos = Some(point(pos.x, para.top_offset + pos.y));
                    }
                    break;
                }
            }
        }
        if should_scroll_to_caret {
            if let Some(cp) = caret_pos {
                let caret_top = cp.y;
                let caret_bottom = cp.y + line_height;
                if caret_top < scroll_y {
                    scroll_y = caret_top.clamp(px(0.0), max_scroll_y);
                } else if caret_bottom > scroll_y + viewport_height {
                    scroll_y = (caret_bottom - viewport_height).clamp(px(0.0), max_scroll_y);
                }
            }
        }

        let mut selection_quads = Vec::new();
        let mut cursor_quad = None;

        if !show_placeholder {
            if selected_range.is_empty() && show_cursor {
                if let Some(cp) = caret_pos {
                    let cy = bounds.top() + cp.y - scroll_y;
                    if cy + line_height >= bounds.top() && cy <= bounds.bottom() {
                        let cx_pos = (bounds.left() + cp.x)
                            .clamp(bounds.left(), (bounds.right() - px(1.5)).max(bounds.left()));
                        cursor_quad = Some(fill(
                            Bounds::new(point(cx_pos, cy), size(px(1.5), line_height)),
                            theme.pyrite,
                        ));
                    }
                }
            } else if !selected_range.is_empty() {
                for para in &paragraphs {
                    let para_top = para.top_offset - scroll_y;
                    if para_top + para.height < px(0.0) || para_top > viewport_height {
                        continue;
                    }
                    let overlap_start = selected_range.start.max(para.byte_range.start);
                    let overlap_end = selected_range.end.min(para.byte_range.end);
                    if overlap_start < overlap_end {
                        let local_s = overlap_start - para.byte_range.start;
                        let local_e = overlap_end - para.byte_range.start;
                        if let (Some(p1), Some(p2)) = (
                            para.line.position_for_index(local_s, line_height),
                            para.line.position_for_index(local_e, line_height),
                        ) {
                            let end_x = if (p1.y - p2.y).abs() < px(1.0) {
                                p2.x
                            } else {
                                wrap_width
                            };
                            let sy1 = (bounds.top() + para_top + p1.y)
                                .clamp(bounds.top(), bounds.bottom());
                            let sy2 = (bounds.top() + para_top + p1.y + line_height)
                                .clamp(bounds.top(), bounds.bottom());
                            if sy2 > sy1 {
                                selection_quads.push(fill(
                                    Bounds::from_corners(
                                        point(
                                            (bounds.left() + p1.x)
                                                .clamp(bounds.left(), bounds.right()),
                                            sy1,
                                        ),
                                        point(
                                            (bounds.left() + end_x)
                                                .clamp(bounds.left(), bounds.right()),
                                            sy2,
                                        ),
                                    ),
                                    theme.tint_accent_strong,
                                ));
                            }
                        }
                    }
                }
            }
        } else if show_cursor {
            cursor_quad = Some(fill(
                Bounds::new(bounds.origin, size(px(1.5), line_height)),
                theme.pyrite,
            ));
        }

        // Subtle matte vertical scrollbar thumb when content overflows max_h.
        let scrollbar_thumb = if total_content_height > viewport_height + px(1.0) {
            let ratio =
                (f32::from(viewport_height) / f32::from(total_content_height)).clamp(0.12, 1.0);
            let thumb_h = (f32::from(viewport_height) * ratio).max(16.0);
            let track_travel = (f32::from(viewport_height) - thumb_h).max(0.0);
            let frac = if f32::from(max_scroll_y) > 0.0 {
                (f32::from(scroll_y) / f32::from(max_scroll_y)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            Some(fill(
                Bounds::new(
                    point(
                        bounds.right() - px(3.0),
                        bounds.top() + px(track_travel * frac),
                    ),
                    size(px(3.0), px(thumb_h)),
                ),
                theme.grid_intersect,
            ))
        } else {
            None
        };

        ComposerPrepaint {
            paragraphs,
            cursor: cursor_quad,
            selection: selection_quads,
            scrollbar_thumb,
            line_height,
            scroll_y,
            total_content_height,
            viewport_height,
            show_placeholder,
        }
    }

    fn paint(
        &mut self,
        _id: Option<&GlobalElementId>,
        _inspector_id: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _request_layout: &mut Self::RequestLayoutState,
        prepaint: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus_handle = self.composer.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.composer.clone()),
            cx,
        );
        for quad in prepaint.selection.drain(..) {
            window.paint_quad(quad);
        }
        let line_height = prepaint.line_height;
        let scroll_y = prepaint.scroll_y;
        let visible_bottom = bounds.bottom() + line_height;
        for para in &prepaint.paragraphs {
            let y = bounds.top() + para.top_offset - scroll_y;
            if y + para.height < bounds.top() - line_height || y > visible_bottom {
                continue;
            }
            let _ = para.line.paint(
                point(bounds.left(), y),
                line_height,
                TextAlign::Left,
                Some(bounds),
                window,
                cx,
            );
        }
        if let Some(cursor) = prepaint.cursor.take() {
            window.paint_quad(cursor);
        }
        if let Some(thumb) = prepaint.scrollbar_thumb.take() {
            window.paint_quad(thumb);
        }
        let paragraphs = std::mem::take(&mut prepaint.paragraphs);
        let is_placeholder = prepaint.show_placeholder;
        let total_content_height = prepaint.total_content_height;
        let viewport_height = prepaint.viewport_height;
        self.composer.update(cx, |composer, _| {
            composer.last_bounds = Some(bounds);
            composer.last_line_height = line_height;
            composer.scroll_y = scroll_y;
            composer.total_content_height = total_content_height;
            composer.last_viewport_height = viewport_height;
            composer.scroll_to_caret = false;
            composer.last_paragraphs = if is_placeholder {
                Vec::new()
            } else {
                paragraphs
            };
        });
    }
}

impl ComposerView {
    fn render_workspace_grounding_strip(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let reduce_motion = cx.reduce_motion();
        let ws_open = self.active_popover == Some(ActivePopover::Workspace);
        let tasks_open = self.active_popover == Some(ActivePopover::Tasks);
        let (
            active_session_id,
            active_project,
            diff_stats,
            todos,
            has_todos,
            todo_summary,
            is_streaming,
            is_launching,
            inspector_open,
            inspector_tab,
            available_planes,
            active_plane,
            active_plane_usage,
            active_usage_refreshing,
            plane_updates,
            plane_installs,
            plane_updates_checking,
            plane_updates_available,
            streaming_planes,
            auth_required_planes,
            ws_local_only,
            is_worktree,
            worktree_branch,
            effective_root,
        ) = self.bridge.read_with(cx, |b, _| {
            let session_todos = b
                .active_session()
                .map(|s| s.todos.as_slice())
                .unwrap_or(&[]);
            let has_todos = !session_todos.is_empty();
            let todo_summary = summarize_todos(session_todos);
            let todos = if tasks_open {
                session_todos.to_vec()
            } else {
                Vec::new()
            };
            let active_plane = b.active_session_plane();
            let active_plane_usage = b.plane_usage(&active_plane.id);
            let active_usage_refreshing = b.is_plane_usage_refreshing(&active_plane.id);
            let (
                available_planes,
                plane_updates,
                plane_installs,
                streaming_planes,
                auth_required_planes,
                effective_root,
            ) = if ws_open {
                let merged = b.merged_planes();
                let planes: Vec<PlaneDescriptor> =
                    merged.iter().map(|m| m.descriptor.clone()).collect();
                let streaming: std::collections::BTreeSet<skarn_protocol::PlaneId> = merged
                    .iter()
                    .filter(|m| b.is_plane_streaming(&m.descriptor.id))
                    .map(|m| m.descriptor.id.clone())
                    .collect();
                let auth_req: std::collections::BTreeSet<skarn_protocol::PlaneId> = merged
                    .iter()
                    .filter(|m| m.is_auth_required())
                    .map(|m| m.descriptor.id.clone())
                    .collect();
                let updates: std::collections::BTreeMap<
                    skarn_protocol::PlaneId,
                    PlaneUpdateInfoDto,
                > = merged
                    .iter()
                    .filter_map(|m| m.update_info.clone().map(|u| (m.descriptor.id.clone(), u)))
                    .collect();
                let installs: std::collections::BTreeMap<
                    skarn_protocol::PlaneId,
                    skarn_protocol::PlaneInstallState,
                > = merged
                    .iter()
                    .filter_map(|m| {
                        m.install_state
                            .clone()
                            .map(|s| (m.descriptor.id.clone(), s))
                    })
                    .collect();
                (
                    planes,
                    updates,
                    installs,
                    streaming,
                    auth_req,
                    b.active_effective_workspace_root().map(str::to_owned),
                )
            } else {
                (
                    Vec::new(),
                    std::collections::BTreeMap::new(),
                    std::collections::BTreeMap::new(),
                    std::collections::BTreeSet::new(),
                    std::collections::BTreeSet::new(),
                    None,
                )
            };
            (
                b.active_session_id.clone(),
                b.active_project(),
                b.git_diff_stats,
                todos,
                has_todos,
                todo_summary,
                b.is_active_turn_running(),
                b.active_session_launch_state().is_some(),
                b.inspector_open,
                b.inspector_tab,
                available_planes,
                active_plane,
                active_plane_usage,
                active_usage_refreshing,
                plane_updates,
                plane_installs,
                b.is_plane_updates_checking(),
                b.plane_updates_available_count(),
                streaming_planes,
                auth_required_planes,
                b.local_only,
                b.active_session_is_worktree(),
                b.active_session_worktree_branch().map(str::to_owned),
                effective_root,
            )
        });
        let is_dark = !t.variant.is_light();

        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let tasks_inspector_open = inspector_open && inspector_tab == InspectorTab::Tasks;
        let effective_streaming_for_peak =
            task_peak_effective_streaming(is_streaming, is_launching);
        let show_task_peak = should_show_task_peak_pill(has_todos, effective_streaming_for_peak);
        let animate_task_peak = should_animate_task_peak(
            has_todos,
            todo_summary.has_in_progress,
            effective_streaming_for_peak,
            reduce_motion,
        );
        let anim_progress = self.popover_spring.value.clamp(0.0, 1.0);
        let anim_offset_y = (1.0 - anim_progress) * 6.0;
        let anim_opacity = 0.25 + 0.75 * anim_progress;

        let active_plane_label = plane_display_label(&active_plane);
        let ws_pill_label = format_workspace_hud_pill_label(
            active_plane_label,
            is_worktree,
            worktree_branch.as_deref(),
            active_project.as_ref().and_then(|p| p.branch.as_deref()),
        );
        let low_quota_token = usage_pill_low_quota_token(&active_plane_usage);
        let plane_update_token = plane_update_pill_token(plane_updates_available);

        let ws_pill_sink = self.ws_pill_bounds.clone();
        let ws_pill_out_check = self.ws_pill_bounds.clone();
        let tasks_pill_sink = self.tasks_pill_bounds.clone();
        let tasks_pill_out_check = self.tasks_pill_bounds.clone();

        #[cfg(test)]
        {
            let mut hb = self.last_hud_bounds.borrow_mut();
            hb.workspace_popover = None;
            hb.skarn_native_row = None;
            hb.skarn_native_label = None;
            hb.tasks_popover = None;
            hb.tasks_popover_header = None;
            hb.tasks_popover_first_row = None;
            hb.diff_pill = None;
            hb.tasks_pill = None;
        }
        #[cfg(test)]
        let hud_strip_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_ws_pill_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_diff_pill_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_tasks_pill_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_ws_pop_sink = self.last_hud_bounds.clone();
        #[cfg(test)]
        let hud_tasks_pop_sink = self.last_hud_bounds.clone();

        let show_diff_pill = !is_scratch && diff_stats.is_dirty();

        // Compact pill status dot/icon for Active Task Peak Pill.
        // Strictly static unless `is_streaming && !reduce_motion && (has_in_progress || !has_todos)`.
        let task_pill_indicator = if todo_summary.all_completed {
            icon(StudioIcon::Check, ICON_XS, t.ok).into_any_element()
        } else if animate_task_peak {
            let dot_id = SharedString::from("composer-task-pill-pulse");
            div()
                .w(px(8.0))
                .h(px(8.0))
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .id(dot_id.clone())
                        .w(px(6.0))
                        .h(px(6.0))
                        .rounded(px(RADIUS_PILL))
                        .bg(t.pyrite)
                        .with_animation(
                            dot_id,
                            Animation::new(Duration::from_millis(1200))
                                .repeat_synced()
                                .with_easing(ease_in_out),
                            |el, delta| {
                                // Opacity-only pulse: zero layout geometry (`w`/`h`) churn.
                                let wave = 0.5 - 0.5 * (delta * std::f32::consts::TAU).cos();
                                el.opacity(0.35 + 0.65 * wave)
                            },
                        ),
                )
                .into_any_element()
        } else if todo_summary.has_in_progress {
            div()
                .w(px(6.0))
                .h(px(6.0))
                .flex_shrink_0()
                .rounded(px(RADIUS_PILL))
                .bg(t.warn.alpha(0.85))
                .into_any_element()
        } else {
            div()
                .w(px(5.5))
                .h(px(5.5))
                .flex_shrink_0()
                .rounded(px(RADIUS_PILL))
                .bg(t.ink_muted.alpha(0.75))
                .into_any_element()
        };

        div()
            .id("composer-grounding-strip")
            .relative()
            .w_full()
            .min_w_0()
            .h(px(26.0))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .when(cfg!(test), |el| {
                #[cfg(test)]
                {
                    el.child(
                        gpui::canvas(
                            move |b, _, _| {
                                hud_strip_sink.borrow_mut().strip = Some(b);
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                }
                #[cfg(not(test))]
                {
                    el
                }
            })
            // Left cluster: Workspace HUD pill (active plane + mode) + Live Working-Tree Diff pill
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .min_w_0()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("composer-workspace-badge")
                            .relative()
                            .max_w(px(280.0))
                            .min_w_0()
                            .overflow_hidden()
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if ws_open { t.elevated } else { t.surface })
                            .border_1()
                            .border_color(if ws_open { t.pyrite } else { t.grid_minor })
                            .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let reduce = cx.reduce_motion();
                                if this.active_popover == Some(ActivePopover::Workspace) {
                                    this.set_active_popover(None, reduce);
                                } else {
                                    this.open_workspace_popover(reduce, cx);
                                    window.focus(&this.focus_handle, cx);
                                }
                                cx.notify();
                            }))
                            .child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        ws_pill_sink.set(Some(b));
                                        #[cfg(test)]
                                        {
                                            hud_ws_pill_sink.borrow_mut().workspace_pill = Some(b);
                                        }
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                            .when(is_worktree, |pill| {
                                pill.child(
                                    div()
                                        .w(px(5.5))
                                        .h(px(5.5))
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_PILL))
                                        .bg(t.pyrite),
                                )
                            })
                            .child({
                                let pill_brand = workspace_pill_brand(&active_plane);
                                let brand_slug = pill_brand.display_name().to_ascii_lowercase();
                                div()
                                    .debug_selector(move || {
                                        format!("composer-workspace-plane-icon-{brand_slug}")
                                    })
                                    .w(px(BRAND_SM))
                                    .h(px(BRAND_SM))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(render_brand_icon(pill_brand, BRAND_SM, is_dark))
                            })
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if is_scratch && !is_worktree {
                                        t.ink_muted
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(ws_pill_label),
                            )
                            .when_some(low_quota_token, |pill, (tok, is_limit)| {
                                pill.child(
                                    mono_metric(TYPE_BADGE, if is_limit { t.err } else { t.warn })
                                        .flex_shrink_0()
                                        .child(format!("· {tok}")),
                                )
                            })
                            .when_some(plane_update_token, |pill, tok| {
                                pill.child(
                                    mono_metric(TYPE_BADGE, t.pyrite.alpha(0.85))
                                        .flex_shrink_0()
                                        .child(format!("· ↑ {tok}")),
                                )
                            })
                            .child(icon(
                                if ws_open {
                                    StudioIcon::ChevronUp
                                } else {
                                    StudioIcon::ChevronDown
                                },
                                ICON_XS,
                                t.ink_muted,
                            )),
                    )
                    // Live Working-Tree Diff Pill (+A -D)
                    .when(show_diff_pill, |left| {
                        left.child(
                            div()
                                .id("composer-diff-pill")
                                .relative()
                                .h(px(22.0))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .bg(t.surface)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                .cursor_pointer()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_active_popover(None, cx.reduce_motion());
                                    this.bridge.update(cx, |b, cx| {
                                        b.set_inspector_tab(InspectorTab::Changes, cx);
                                    });
                                    cx.notify();
                                }))
                                .when(cfg!(test), |el| {
                                    #[cfg(test)]
                                    {
                                        el.child(
                                            gpui::canvas(
                                                move |b, _, _| {
                                                    hud_diff_pill_sink.borrow_mut().diff_pill =
                                                        Some(b);
                                                },
                                                |_, _, _, _| {},
                                            )
                                            .absolute()
                                            .inset_0()
                                            .size_full(),
                                        )
                                    }
                                    #[cfg(not(test))]
                                    {
                                        el
                                    }
                                })
                                .child(
                                    div()
                                        .text_color(t.ok)
                                        .child(format!("+{}", diff_stats.additions)),
                                )
                                .child(
                                    div()
                                        .text_color(t.err)
                                        .child(format!("-{}", diff_stats.deletions)),
                                ),
                        )
                    }),
            )
            // Right cluster: Active Task Peak Pill (visible ONLY when session has todos or active turn)
            .when(show_task_peak, |strip| {
                let count_label = if tasks_inspector_open && has_todos {
                    format!("{}/{}", todo_summary.completed, todo_summary.total)
                } else {
                    format_task_peak_count_label(&todo_summary, is_streaming)
                };
                let step_label =
                    (!tasks_inspector_open && !todo_summary.all_completed && has_todos)
                        .then(|| todo_summary.active_title.clone())
                        .flatten();
                strip.child(
                    div()
                        .id("composer-task-peek-pill")
                        .debug_selector(|| "composer-task-peek-pill".into())
                        .relative()
                        .min_w_0()
                        .overflow_hidden()
                        .max_w(if tasks_inspector_open {
                            px(96.0)
                        } else {
                            px(280.0)
                        })
                        .h(px(22.0))
                        .px(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(if tasks_open { t.elevated } else { t.surface })
                        .border_1()
                        .border_color(if tasks_open { t.pyrite } else { t.grid_minor })
                        .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let reduce = cx.reduce_motion();
                            if this.active_popover == Some(ActivePopover::Tasks) {
                                this.set_active_popover(None, reduce);
                            } else {
                                this.set_active_popover(Some(ActivePopover::Tasks), reduce);
                                window.focus(&this.focus_handle, cx);
                            }
                            cx.notify();
                        }))
                        .child(
                            gpui::canvas(
                                move |b, _, _| {
                                    tasks_pill_sink.set(Some(b));
                                    #[cfg(test)]
                                    {
                                        hud_tasks_pill_sink.borrow_mut().tasks_pill = Some(b);
                                    }
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                        .child(task_pill_indicator)
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(if todo_summary.all_completed {
                                    t.ok
                                } else {
                                    t.ink_secondary
                                })
                                .child(count_label),
                        )
                        .when_some(step_label, |pill, title| {
                            pill.child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if todo_summary.has_in_progress && is_streaming {
                                        t.ink_bright
                                    } else {
                                        t.ink_muted
                                    })
                                    .child(format!("· {title}")),
                            )
                        })
                        .child(icon(
                            if tasks_open {
                                StudioIcon::ChevronUp
                            } else {
                                StudioIcon::ChevronDown
                            },
                            ICON_XS,
                            t.ink_muted,
                        )),
                )
            })
            // Workspace HUD Popover (Execution Plane + Workspace Isolation, 320px, viewport-clamped)
            .when(ws_open, |strip| {
                let effective_basename = effective_root
                    .as_deref()
                    .map(workspace_root_basename)
                    .filter(|s| !s.is_empty());
                let isolation_mode_label = if is_worktree {
                    let br = worktree_branch.as_deref().unwrap_or("isolated");
                    format!("Worktree: {br}")
                } else {
                    "Direct".to_string()
                };
                let confirm_dirty_for_active = matches!(
                    (&self.worktree_cleanup_state, &active_session_id),
                    (WorktreeCleanupState::ConfirmDirty { session_id }, Some(active_sid))
                        if session_id == active_sid
                );
                let plane_err = self.plane_switch_error.clone();
                let cleanup_err = self.worktree_cleanup_error.clone();
                let active_sid_for_cleanup = active_session_id.clone();
                let active_sid_for_force = active_session_id.clone();

                let body = div()
                    .id("composer-workspace-popover")
                    .relative()
                    .w(px(336.0))
                    .max_w_full()
                    .min_w_0()
                    .p(px(SPACE_1))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .opacity(anim_opacity)
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_HALF))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if let Some(b) = ws_pill_out_check.get() {
                            if b.contains(&ev.position) {
                                return;
                            }
                        }
                        if this.active_popover == Some(ActivePopover::Workspace) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            let pop_sink = hud_ws_pop_sink.clone();
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        pop_sink.borrow_mut().workspace_popover = Some(b);
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                        }
                        #[cfg(not(test))]
                        {
                            el
                        }
                    })
                    // Section 1: Execution Plane
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pt(px(SPACE_1))
                            .pb(px(SPACE_1))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("EXECUTION PLANE"),
                            )
                            .child(
                                div()
                                    .id("composer-plane-check-updates")
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .flex_shrink_0()
                                    .when(!plane_updates_checking, |btn| {
                                        btn.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                                    })
                                    .when(plane_updates_checking, |btn| btn.opacity(0.6))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        if plane_updates_checking {
                                            return;
                                        }
                                        let _ = this.bridge.update(cx, |b, cx| {
                                            b.check_plane_updates_with_cx(cx)
                                        });
                                        cx.notify();
                                    }))
                                    .child(icon(StudioIcon::Refresh, ICON_XS, t.ink_muted))
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(t.ink_muted)
                                            .child(if plane_updates_checking {
                                                "Checking…"
                                            } else {
                                                "Check updates"
                                            }),
                                    ),
                            ),
                    )
                    .when(is_streaming, |col| {
                        col.child(
                            div()
                                .px(px(SPACE_2))
                                .pb(px(SPACE_HALF))
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.warn)
                                .child("Wait for turn to finish"),
                        )
                    })
                    .children(
                        available_planes
                            .into_iter()
                            .enumerate()
                            .map(|(idx, plane)| {
                                let is_active = plane.id == active_plane.id;
                                let is_auth_req =
                                    plane.available && auth_required_planes.contains(&plane.id);
                                let block_reason =
                                    plane_switch_block_reason(&plane, is_active, is_streaming);
                                let is_disabled = !is_active && block_reason.is_some();
                                let cap_pills = plane_capability_pills(plane.capabilities);
                                let plane_label = plane_display_label(&plane).to_string();
                                let is_skarn_native = plane.kind == PlaneKind::NativeSkarn;
                                let target_id = plane.id.clone();
                                let setup_id = plane.id.clone();
                                let install_id = plane.id.clone();
                                let login_id = plane.id.clone();
                                let update_id = plane.id.clone();
                                let update_info = plane_updates.get(&plane.id).cloned();
                                let is_installing = matches!(
                                    plane_installs.get(&plane.id),
                                    Some(skarn_protocol::PlaneInstallState::Installing { .. })
                                );
                                let plane_busy_streaming = streaming_planes.contains(&plane.id);
                                let inline_installed_tag = update_info.as_ref().and_then(|u| {
                                    u.installed_version.as_ref().map(|v| format!("v{v}"))
                                });
                                let caps_tooltip = (!cap_pills.is_empty()).then(|| {
                                    format!("Capabilities: {}", cap_pills.join(" · "))
                                });
                                #[cfg(test)]
                                let native_row_sink = hud_ws_pop_sink.clone();
                                #[cfg(test)]
                                let native_label_sink = hud_ws_pop_sink.clone();

                                let row_sel_id = plane.id.clone();
                                let install_sel_id = plane.id.clone();
                                let login_sel_id = plane.id.clone();
                                let setup_sel_id = plane.id.clone();
                                let auth_badge_sel_id = plane.id.clone();
                                let row = div()
                                    .id(("composer-plane-row", idx))
                                    .debug_selector(move || {
                                        format!("composer-plane-row-{}", row_sel_id.as_str())
                                    })
                                    .relative()
                                    .w_full()
                                    .min_w_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_active {
                                        t.surface_active
                                    } else {
                                        t.elevated
                                    })
                                    .when_some(caps_tooltip, |row, tip| {
                                        row.tooltip(studio_tooltip(t, tip))
                                    })
                                    .when(!is_disabled && !is_active, |row| {
                                        row.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                                    })
                                    .when(
                                        is_disabled && !is_active && plane.available && !is_auth_req,
                                        |row| row.opacity(0.62),
                                    )
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_1))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if is_active || is_disabled {
                                            return;
                                        }
                                        let res = this.bridge.update(cx, |b, cx| {
                                            b.set_session_plane_with_cx(target_id.clone(), cx)
                                        });
                                        match res {
                                            Ok(()) => {
                                                this.plane_switch_error = None;
                                                this.set_active_popover(None, cx.reduce_motion());
                                            }
                                            Err(err) => {
                                                this.plane_switch_error = Some(err.message);
                                            }
                                        }
                                        cx.notify();
                                    }))
                                    .when(cfg!(test) && is_skarn_native, |el| {
                                        #[cfg(test)]
                                        {
                                            el.child(
                                                gpui::canvas(
                                                    move |b, _, _| {
                                                        native_row_sink
                                                            .borrow_mut()
                                                            .skarn_native_row = Some(b);
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .inset_0()
                                                .size_full(),
                                            )
                                        }
                                        #[cfg(not(test))]
                                        {
                                            el
                                        }
                                    })
                                    .child(
                                        div()
                                            .w_full()
                                            .min_w_0()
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
                                                            .w(px(BRAND_MD))
                                                            .h(px(BRAND_MD))
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(render_brand_icon(
                                                                brand_for_plane(plane.kind),
                                                                BRAND_SM,
                                                                is_dark,
                                                            )),
                                                    )
                                                    .child({
                                                        let lbl_el = div()
                                                            .relative()
                                                            .flex_shrink_0()
                                                            .text_size(px(TYPE_META))
                                                            .font_weight(if is_active {
                                                                FontWeight::SEMIBOLD
                                                            } else {
                                                                FontWeight::MEDIUM
                                                            })
                                                            .text_color(if is_active {
                                                                t.ink_bright
                                                            } else if plane.available {
                                                                t.ink_primary
                                                            } else {
                                                                t.ink_muted
                                                            })
                                                            .child(plane_label);
                                                        #[cfg(test)]
                                                        let lbl_el = if is_skarn_native {
                                                            lbl_el.child(
                                                                gpui::canvas(
                                                                    move |b, _, _| {
                                                                        native_label_sink
                                                                            .borrow_mut()
                                                                            .skarn_native_label =
                                                                            Some(b);
                                                                    },
                                                                    |_, _, _, _| {},
                                                                )
                                                                .absolute()
                                                                .inset_0()
                                                                .size_full(),
                                                            )
                                                        } else {
                                                            lbl_el
                                                        };
                                                        lbl_el
                                                    })
                                                    .when_some(
                                                        inline_installed_tag,
                                                        |name_row, ver| {
                                                            name_row.child(
                                                                mono_metric(TYPE_BADGE, t.ink_muted)
                                                                    .flex_shrink_0()
                                                                    .child(ver),
                                                            )
                                                        },
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .flex_shrink_0()
                                                    .when(is_active, |r| {
                                                        r.child(icon(
                                                            StudioIcon::Check,
                                                            ICON_SM,
                                                            t.pyrite,
                                                        ))
                                                    })
                                                    .when(!plane.available && !is_installing, |r| {
                                                        let target = install_id.clone();
                                                        r.child(
                                                            div()
                                                                .id((
                                                                    "composer-plane-install-btn",
                                                                    idx,
                                                                ))
                                                                .debug_selector(move || {
                                                                    format!(
                                                                        "composer-plane-install-btn-{}",
                                                                        install_sel_id.as_str()
                                                                    )
                                                                })
                                                                .px(px(SPACE_2))
                                                                .py(px(SPACE_HALF))
                                                                .rounded(px(RADIUS_2))
                                                                .bg(if ws_local_only {
                                                                    t.surface
                                                                } else {
                                                                    t.pyrite
                                                                })
                                                                .text_size(px(TYPE_BADGE))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(if ws_local_only {
                                                                    t.ink_disabled
                                                                } else {
                                                                    t.pyrite_ink
                                                                })
                                                                .when(!ws_local_only, |b| {
                                                                    b.cursor_pointer()
                                                                        .hover(|s| s.opacity(0.9))
                                                                })
                                                                .when(ws_local_only, |b| {
                                                                    b.opacity(0.6)
                                                                })
                                                                .tooltip(studio_tooltip(
                                                                    t,
                                                                    if ws_local_only {
                                                                        "Disabled in Local-only privacy mode"
                                                                    } else {
                                                                        "One-click install into your configured folder"
                                                                    },
                                                                ))
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        if ws_local_only {
                                                                            return;
                                                                        }
                                                                        let pid = target.clone();
                                                                        this.bridge.update(
                                                                            cx,
                                                                            |b, cx| {
                                                                                let dir = b
                                                                                    .plane_install_root()
                                                                                    .map(str::to_owned);
                                                                                let _ = b.install_plane_cli_with_cx(
                                                                                    pid, dir, cx,
                                                                                );
                                                                            },
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                                .child("Install"),
                                                        )
                                                    })
                                                    .when(is_installing, |r| {
                                                        r.child(
                                                            div()
                                                                .px(px(SPACE_2))
                                                                .py(px(SPACE_HALF))
                                                                .flex()
                                                                .items_center()
                                                                .gap(px(SPACE_1))
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(TYPE_BADGE))
                                                                .text_color(t.pyrite)
                                                                .child(spinner_icon(
                                                                    SharedString::from(format!(
                                                                        "composer-plane-install-spin-{idx}"
                                                                    )),
                                                                    ICON_XS,
                                                                    t.pyrite,
                                                                    true,
                                                                    cx.reduce_motion(),
                                                                ))
                                                                .child("Installing…"),
                                                        )
                                                    })
                                                    .when(plane.available && is_auth_req, |r| {
                                                        let target = login_id.clone();
                                                        r.child(
                                                            div()
                                                                .id((
                                                                    "composer-plane-login-btn",
                                                                    idx,
                                                                ))
                                                                .debug_selector(move || {
                                                                    format!(
                                                                        "composer-plane-login-btn-{}",
                                                                        login_sel_id.as_str()
                                                                    )
                                                                })
                                                                .px(px(SPACE_2))
                                                                .py(px(SPACE_HALF))
                                                                .rounded(px(RADIUS_2))
                                                                .bg(if ws_local_only {
                                                                    t.surface
                                                                } else {
                                                                    t.pyrite
                                                                })
                                                                .text_size(px(TYPE_BADGE))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(if ws_local_only {
                                                                    t.ink_disabled
                                                                } else {
                                                                    t.pyrite_ink
                                                                })
                                                                .when(!ws_local_only, |b| {
                                                                    b.cursor_pointer()
                                                                        .hover(|s| s.opacity(0.9))
                                                                })
                                                                .when(ws_local_only, |b| {
                                                                    b.opacity(0.6)
                                                                })
                                                                .tooltip(studio_tooltip(
                                                                    t,
                                                                    if ws_local_only {
                                                                        "Disabled in Local-only privacy mode"
                                                                    } else if plane.kind
                                                                        == PlaneKind::AntigravityAcp
                                                                    {
                                                                        "Start sign-in flow in Settings"
                                                                    } else {
                                                                        "Open browser sign-in flow in Terminal"
                                                                    },
                                                                ))
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        if ws_local_only {
                                                                            return;
                                                                        }
                                                                        let pid = target.clone();
                                                                        this.set_active_popover(
                                                                            None,
                                                                            cx.reduce_motion(),
                                                                        );
                                                                        this.bridge.update(
                                                                            cx,
                                                                            |b, cx| {
                                                                                let _ = b.login_plane_cli_with_cx(
                                                                                    pid, cx,
                                                                                );
                                                                            },
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                                .child("Sign in"),
                                                        )
                                                    })
                                                    .when(!plane.available || is_auth_req, |r| {
                                                        let setup_target = setup_id.clone();
                                                        r.child(
                                                            div()
                                                                .id((
                                                                    "composer-plane-setup-btn",
                                                                    idx,
                                                                ))
                                                                .debug_selector(move || {
                                                                    format!(
                                                                        "composer-plane-setup-btn-{}",
                                                                        setup_sel_id.as_str()
                                                                    )
                                                                })
                                                                .px(px(SPACE_2))
                                                                .py(px(SPACE_HALF))
                                                                .rounded(px(RADIUS_2))
                                                                .text_size(px(TYPE_BADGE))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(t.pyrite)
                                                                .cursor_pointer()
                                                                .hover(|s| {
                                                                    s.bg(t.surface_hover)
                                                                })
                                                                .on_click(cx.listener(
                                                                    move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        this.set_active_popover(
                                                                            None,
                                                                            cx.reduce_motion(),
                                                                        );
                                                                        let pid =
                                                                            setup_target.clone();
                                                                        this.bridge.update(
                                                                            cx,
                                                                            |b, cx| {
                                                                                b.open_settings_for_plane(
                                                                                    pid, cx,
                                                                                );
                                                                            },
                                                                        );
                                                                        cx.notify();
                                                                    },
                                                                ))
                                                                .child("Set up →"),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .when(is_auth_req, |r| {
                                        r.child(
                                            div()
                                                .debug_selector(move || {
                                                    format!(
                                                        "composer-plane-auth-required-{}",
                                                        auth_badge_sel_id.as_str()
                                                    )
                                                })
                                                .pl(px(BRAND_MD + SPACE_2))
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.warn)
                                                .child("Sign-in required"),
                                        )
                                    })
                                    .when(plane.available && !is_active && is_streaming, |r| {
                                        r.child(
                                            div()
                                                .pl(px(BRAND_MD + SPACE_2))
                                                .min_w_0()
                                                .truncate()
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.warn)
                                                .child("Wait for turn to finish"),
                                        )
                                    });
                                row
                                    .when_some(update_info, |row, info| {
                                        let delta = format_plane_version_delta(&info);
                                        match info.state {
                                            PlaneUpdateState::UpdateAvailable => {
                                                let note = info.message.clone();
                                                let show_btn = info.can_self_update;
                                                let btn_disabled =
                                                    plane_busy_streaming || ws_local_only;
                                                let pid_for_btn = update_id.clone();
                                                row.child(
                                                    div()
                                                        .pl(px(SPACE_4))
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap(px(SPACE_2))
                                                        .child(
                                                            mono_label(TYPE_BADGE, t.pyrite.alpha(0.9))
                                                                .min_w_0()
                                                                .truncate()
                                                                .child(match (delta, btn_disabled) {
                                                                    (Some(d), true) => format!(
                                                                        "{d} · Wait for turn to finish"
                                                                    ),
                                                                    (Some(d), false) => d,
                                                                    (None, true) => {
                                                                        "Wait for turn to finish"
                                                                            .to_owned()
                                                                    }
                                                                    (None, false) => {
                                                                        "Update available".to_owned()
                                                                    }
                                                                }),
                                                        )
                                                        .when(show_btn, |line| {
                                                            line.child(
                                                                div()
                                                                    .id((
                                                                        "composer-plane-update-btn",
                                                                        idx,
                                                                    ))
                                                                    .px(px(SPACE_2))
                                                                    .py(px(SPACE_HALF))
                                                                    .rounded(px(RADIUS_2))
                                                                    .bg(t.surface)
                                                                    .border_1()
                                                                    .border_color(if btn_disabled {
                                                                        t.grid_minor
                                                                    } else {
                                                                        t.pyrite.alpha(0.65)
                                                                    })
                                                                    .flex_shrink_0()
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(TYPE_BADGE))
                                                                    .font_weight(FontWeight::MEDIUM)
                                                                    .text_color(if btn_disabled {
                                                                        t.ink_disabled
                                                                    } else {
                                                                        t.pyrite
                                                                    })
                                                                    .when(!btn_disabled, |btn| {
                                                                        btn.cursor_pointer().hover(
                                                                            |s| {
                                                                                s.bg(
                                                                                    t.surface_hover,
                                                                                )
                                                                                .border_color(
                                                                                    t.pyrite,
                                                                                )
                                                                            },
                                                                        )
                                                                    })
                                                                    .when(btn_disabled, |btn| {
                                                                        btn.opacity(0.55)
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            if btn_disabled {
                                                                                return;
                                                                            }
                                                                            let res = this
                                                                                .bridge
                                                                                .update(
                                                                                    cx,
                                                                                    |b, cx| {
                                                                                        b.update_plane_cli_with_cx(
                                                                                            pid_for_btn.clone(),
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                );
                                                                            if let Err(err) = res {
                                                                                this.plane_switch_error =
                                                                                    Some(
                                                                                        err.message,
                                                                                    );
                                                                            } else {
                                                                                this.plane_switch_error =
                                                                                    None;
                                                                            }
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child("Update"),
                                                            )
                                                        }),
                                                )
                                                .when_some(note, |r, msg| {
                                                    r.child(
                                                        div()
                                                            .pl(px(SPACE_4))
                                                            .min_w_0()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .child(msg),
                                                    )
                                                })
                                            }
                                            PlaneUpdateState::Updating => row.child(
                                                mono_label(TYPE_BADGE, t.pyrite.alpha(0.9))
                                                    .w_full()
                                                    .min_w_0()
                                                    .pl(px(SPACE_4))
                                                    .flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(px(SPACE_2))
                                                    .child(
                                                        div()
                                                            .min_w_0()
                                                            .truncate()
                                                            .child(delta.unwrap_or_default()),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .flex()
                                                            .items_center()
                                                            .gap(px(SPACE_1))
                                                            .child(spinner_icon(
                                                                "composer-plane-updating-spin",
                                                                ICON_XS,
                                                                t.pyrite,
                                                                true,
                                                                cx.reduce_motion(),
                                                            ))
                                                            .child("Updating…"),
                                                    ),
                                            ),
                                            PlaneUpdateState::Updated => row.child(
                                                mono_label(TYPE_BADGE, t.ok)
                                                    .pl(px(SPACE_4))
                                                    .child(
                                                        info.message
                                                            .clone()
                                                            .unwrap_or_else(|| "Updated".to_owned()),
                                                    ),
                                            ),
                                            PlaneUpdateState::ManualRequired => {
                                                let hint = info.message.clone();
                                                let cmd = info.manual_command.clone();
                                                row.when_some(delta, |r, d| {
                                                    r.child(
                                                        mono_label(TYPE_BADGE, t.pyrite.alpha(0.85))
                                                            .pl(px(SPACE_4))
                                                            .child(d),
                                                    )
                                                })
                                                .when_some(hint, |r, msg| {
                                                    r.child(
                                                        div()
                                                            .pl(px(SPACE_4))
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .child(msg),
                                                    )
                                                })
                                                .when_some(cmd, |r, c| {
                                                    r.child(
                                                        div()
                                                            .pl(px(SPACE_4))
                                                            .min_w_0()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_secondary)
                                                            .child(c),
                                                    )
                                                })
                                            }
                                            PlaneUpdateState::Failed => {
                                                let msg = info.message.clone().unwrap_or_else(|| {
                                                    "Update failed".to_owned()
                                                });
                                                let can_retry = info.can_self_update;
                                                let btn_disabled = plane_busy_streaming;
                                                let pid_for_btn = update_id.clone();
                                                row.child(
                                                    div()
                                                        .pl(px(SPACE_4))
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .gap(px(SPACE_2))
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .flex_1()
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(TYPE_BADGE))
                                                                .text_color(t.err)
                                                                .child(msg),
                                                        )
                                                        .when(can_retry, |line| {
                                                            line.child(
                                                                div()
                                                                    .id((
                                                                        "composer-plane-retry-update-btn",
                                                                        idx,
                                                                    ))
                                                                    .px(px(SPACE_2))
                                                                    .py(px(SPACE_HALF))
                                                                    .rounded(px(RADIUS_2))
                                                                    .bg(t.surface)
                                                                    .border_1()
                                                                    .border_color(t.grid_minor)
                                                                    .flex_shrink_0()
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(TYPE_BADGE))
                                                                    .text_color(if btn_disabled {
                                                                        t.ink_disabled
                                                                    } else {
                                                                        t.ink_secondary
                                                                    })
                                                                    .when(!btn_disabled, |btn| {
                                                                        btn.cursor_pointer().hover(
                                                                            |s| {
                                                                                s.bg(
                                                                                    t.surface_hover,
                                                                                )
                                                                                .border_color(
                                                                                    t.grid_major,
                                                                                )
                                                                            },
                                                                        )
                                                                    })
                                                                    .when(btn_disabled, |btn| {
                                                                        btn.opacity(0.55)
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            if btn_disabled {
                                                                                return;
                                                                            }
                                                                            let res = this
                                                                                .bridge
                                                                                .update(
                                                                                    cx,
                                                                                    |b, cx| {
                                                                                        b.update_plane_cli_with_cx(
                                                                                            pid_for_btn.clone(),
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                );
                                                                            if let Err(err) = res {
                                                                                this.plane_switch_error =
                                                                                    Some(
                                                                                        err.message,
                                                                                    );
                                                                            } else {
                                                                                this.plane_switch_error =
                                                                                    None;
                                                                            }
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child("Retry"),
                                                            )
                                                        }),
                                                )
                                            }
                                            PlaneUpdateState::Unknown
                                            | PlaneUpdateState::Checking
                                            | PlaneUpdateState::UpToDate => row,
                                        }
                                    })
                            }),
                    )
                    .when_some(plane_err, |col, msg| {
                        col.child(
                            div()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.err)
                                .child(msg),
                        )
                    })
                    // 1px architectural hairline between Execution Plane & Usage
                    .child(div().h(px(1.0)).mx(px(SPACE_1)).my(px(SPACE_1)).bg(t.grid_minor))
                    // Sub-block: Active plane structured usage windows
                    .child({
                        let usage_plane_id = active_plane.id.clone();
                        let usage_plane_authenticated = active_plane.available
                            && active_plane.auth_state
                                == skarn_protocol::PlaneAuthState::Authenticated;
                        let usage_has_windows = active_plane_usage.status
                            == PlaneUsageStatus::Available
                            && !active_plane_usage.groups.is_empty();
                        let fallback_tier_label = active_plane
                            .account_label
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| {
                                !s.is_empty()
                                    && !s.contains('@')
                                    && active_plane.kind == PlaneKind::AntigravityAcp
                                    && usage_plane_authenticated
                            });
                        let usage_meta_suffix = match (
                            active_plane_usage.plan_label.as_deref().or(fallback_tier_label),
                            active_plane_usage.credits_label.as_deref(),
                        ) {
                            (Some(plan), Some(cred)) => Some(format!("{plan} · {cred}")),
                            (Some(plan), None) => Some(plan.to_owned()),
                            (None, Some(cred)) => Some(format!("Credits: {cred}")),
                            (None, None) => None,
                        };
                        let usage_note = active_plane_usage
                            .note
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| {
                                !s.is_empty()
                                    && !(usage_plane_authenticated && is_login_prompt_usage_note(s))
                            })
                            .map(str::to_owned);
                        let usage_updated_str = active_plane_usage
                            .updated_at_epoch_secs
                            .map(|ts| format_usage_reset_time(UsageWindowKind::FiveHour, ts));
                        let now_epoch_secs = current_epoch_secs();

                        div()
                            .id("composer-plane-usage-section")
                            .debug_selector(|| "composer-plane-usage-section".to_string())
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.ink_muted)
                                                    .child("USAGE"),
                                            )
                                            .when_some(usage_meta_suffix, |hdr, meta| {
                                                hdr.child(
                                                    mono_label(TYPE_BADGE, t.ink_muted)
                                                        .debug_selector(|| {
                                                            "composer-plane-usage-meta".to_string()
                                                        })
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(meta),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .id("composer-plane-usage-refresh")
                                        .debug_selector(|| {
                                            "composer-plane-usage-refresh".to_string()
                                        })
                                            .px(px(SPACE_1))
                                            .py(px(SPACE_HALF))
                                            .rounded(px(RADIUS_2))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .flex_shrink_0()
                                            .when(!active_usage_refreshing, |btn| {
                                                btn.cursor_pointer()
                                                    .hover(|s| s.bg(t.surface_hover))
                                            })
                                            .when(active_usage_refreshing, |btn| btn.opacity(0.6))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if active_usage_refreshing {
                                                    return;
                                                }
                                                let pid = usage_plane_id.clone();
                                                let _ = this.bridge.update(cx, |b, cx| {
                                                    b.refresh_plane_usage_with_cx(pid, cx)
                                                });
                                                cx.notify();
                                            }))
                                            .child(icon(StudioIcon::Refresh, ICON_XS, t.ink_muted))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(if active_usage_refreshing {
                                                        "Refreshing…"
                                                    } else {
                                                        "Refresh"
                                                    }),
                                            ),
                                    ),
                            )
                            .when(usage_has_windows, |sec| {
                                sec.children(active_plane_usage.groups.iter().enumerate().map(
                                    |(group_idx, group)| {
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_1))
                                            .when_some(group.name.clone(), |g, name| {
                                                g.child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.ink_secondary)
                                                        .child(name),
                                                )
                                            })
                                            .children(group.windows.iter().enumerate().map(
                                                |(win_idx, win)| {
                                                    let pct =
                                                        win.remaining_percent.clamp(0.0, 100.0);
                                                    let bar_color = if pct.round() <= 0.0 {
                                                        t.err
                                                    } else if pct <= 20.0 {
                                                        t.warn
                                                    } else {
                                                        t.ink_secondary
                                                    };
                                                    let row_id = group_idx
                                                        .saturating_mul(64)
                                                        .saturating_add(win_idx);
                                                    div()
                                                        .id(("composer-usage-win", row_id))
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(SPACE_HALF))
                                                        .when_some(
                                                            win.resets_at_epoch_secs,
                                                            |row, ts| {
                                                                row.tooltip(studio_tooltip(
                                                                    t,
                                                                    format!(
                                                                        "Resets {}",
                                                                        format_usage_reset_time(
                                                                            win.kind, ts
                                                                        )
                                                                    ),
                                                                ))
                                                            },
                                                        )
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .truncate()
                                                                .font_family(FONT_MONO)
                                                                .text_size(px(TYPE_BADGE))
                                                                .text_color(if pct <= 20.0 {
                                                                    bar_color
                                                                } else {
                                                                    t.ink_secondary
                                                                })
                                                                .font_features(tabular_nums())
                                                                .child(format_usage_window_row(
                                                                    win,
                                                                    now_epoch_secs,
                                                                )),
                                                        )
                                                        .child(
                                                            div()
                                                                .w_full()
                                                                .h(px(2.5))
                                                                .rounded(px(RADIUS_1))
                                                                .bg(t.surface)
                                                                .overflow_hidden()
                                                                .child(
                                                                    div()
                                                                        .w(relative(pct / 100.0))
                                                                        .h_full()
                                                                        .bg(bar_color),
                                                                ),
                                                        )
                                                },
                                            ))
                                    },
                                ))
                                .when_some(
                                    usage_note,
                                    |s, note| {
                                        let line = match usage_updated_str {
                                            Some(ref ts) => format!("{note} · last {ts}"),
                                            None => note,
                                        };
                                        s.child(
                                            mono_label(TYPE_BADGE, t.ink_muted)
                                                .min_w_0()
                                                .truncate()
                                                .child(line),
                                        )
                                    },
                                )
                            })
                            .when(!usage_has_windows, |sec| {
                                sec.child(
                                    div()
                                        .debug_selector(|| {
                                            "composer-plane-usage-fallback".to_string()
                                        })
                                        .w_full()
                                        .min_w_0()
                                        .font_family(FONT_UI)
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child(usage_fallback_message_for_plane(
                                            &active_plane_usage,
                                            usage_plane_authenticated,
                                        )),
                                )
                            })
                    })
                    // 1px architectural hairline between Usage & Workspace
                    .child(div().h(px(1.0)).mx(px(SPACE_1)).my(px(SPACE_1)).bg(t.grid_minor))
                    // Section 2: Workspace
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .pt(px(SPACE_HALF))
                            .pb(px(SPACE_1))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("WORKSPACE"),
                            )
                            .when_some(effective_basename, |hdr, base| {
                                hdr.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_secondary)
                                        .child(base),
                                )
                            }),
                    )
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .w(px(BRAND_MD))
                                    .h(px(BRAND_MD))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(icon(
                                        if is_worktree {
                                            StudioIcon::GitBranch
                                        } else {
                                            StudioIcon::Folder
                                        },
                                        ICON_SM,
                                        if is_worktree { t.pyrite } else { t.ink_muted },
                                    )),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(TYPE_META))
                                    .text_color(if is_worktree {
                                        t.ink_bright
                                    } else {
                                        t.ink_primary
                                    })
                                    .child(isolation_mode_label),
                            ),
                    )
                    .child(
                        div()
                            .id("composer-ws-new-worktree")
                            .h(px(26.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .when(is_git_repo, |row| {
                                row.cursor_pointer().hover(|s| s.bg(t.surface_hover))
                            })
                            .when(!is_git_repo, |row| row.opacity(0.6))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !is_git_repo {
                                    return;
                                }
                                this.set_active_popover(None, cx.reduce_motion());
                                this.bridge.update(cx, |b, cx| {
                                    b.create_session_with_isolation(
                                        WorkspaceIsolation::Worktree,
                                        None,
                                        cx,
                                    );
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .min_w_0()
                                    .text_size(px(TYPE_META))
                                    .text_color(if is_git_repo {
                                        t.ink_primary
                                    } else {
                                        t.ink_muted
                                    })
                                    .child(
                                        div()
                                            .w(px(BRAND_MD))
                                            .h(px(BRAND_MD))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon(
                                                StudioIcon::GitBranch,
                                                ICON_SM,
                                                if is_git_repo {
                                                    t.pyrite
                                                } else {
                                                    t.ink_disabled
                                                },
                                            )),
                                    )
                                    .child(div().truncate().child("New Worktree Session")),
                            )
                            .when(!is_git_repo, |row| {
                                row.child(
                                    div()
                                        .flex_shrink_0()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child("Not a Git repo"),
                                )
                            }),
                    )
                    // Active worktree cleanup action with inline two-step dirty confirmation
                    .when(is_worktree && !confirm_dirty_for_active, |col| {
                        let sid = active_sid_for_cleanup.clone();
                        col.child(
                            div()
                                .id("composer-ws-cleanup-worktree")
                                .h(px(26.0))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .text_size(px(TYPE_META))
                                .text_color(t.ink_secondary)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(sid) = sid.clone() else {
                                        return;
                                    };
                                    let res = this.bridge.update(cx, |b, cx| {
                                        b.cleanup_session_worktree(sid.clone(), false, cx)
                                    });
                                    this.worktree_cleanup_state =
                                        next_worktree_cleanup_state_after_result(&sid, &res);
                                    this.worktree_cleanup_error = match res {
                                        Err(err) if err.code != "dirty_worktree" => {
                                            Some(err.message)
                                        }
                                        _ => None,
                                    };
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .w(px(BRAND_MD))
                                        .h(px(BRAND_MD))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(icon(StudioIcon::Trash, ICON_SM, t.ink_muted)),
                                )
                                .child(div().min_w_0().truncate().child("Clean up worktree")),
                        )
                    })
                    .when(is_worktree && confirm_dirty_for_active, |col| {
                        let sid_force = active_sid_for_force.clone();
                        col.child(
                            div()
                                .id("composer-ws-cleanup-dirty-confirm")
                                .mx(px(SPACE_1))
                                .my(px(SPACE_HALF))
                                .p(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .bg(t.warn_well)
                                .border_1()
                                .border_color(t.warn.alpha(0.45))
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_2))
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_start()
                                        .gap(px(SPACE_1))
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.warn)
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .pt(px(1.0))
                                                .child(icon(StudioIcon::Warning, ICON_SM, t.warn)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child("Uncommitted changes — Force remove?"),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(SPACE_1))
                                        .child(
                                            div()
                                                .id("composer-ws-cleanup-cancel")
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .bg(t.surface)
                                                .border_1()
                                                .border_color(t.grid_minor)
                                                .hover(|s| s.bg(t.surface_hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_secondary)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.worktree_cleanup_state =
                                                        WorktreeCleanupState::Idle;
                                                    this.worktree_cleanup_error = None;
                                                    cx.notify();
                                                }))
                                                .child("Cancel"),
                                        )
                                        .child(
                                            div()
                                                .id("composer-ws-cleanup-force")
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err.alpha(0.55))
                                                .hover(|s| s.bg(t.tint_err))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.err)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let Some(sid) = sid_force.clone() else {
                                                        return;
                                                    };
                                                    let res = this.bridge.update(cx, |b, cx| {
                                                        b.cleanup_session_worktree(sid, true, cx)
                                                    });
                                                    this.worktree_cleanup_state =
                                                        WorktreeCleanupState::Idle;
                                                    this.worktree_cleanup_error =
                                                        res.err().map(|e| e.message);
                                                    cx.notify();
                                                }))
                                                .child("Force remove"),
                                        ),
                                ),
                        )
                    })
                    .when_some(cleanup_err, |col, msg| {
                        col.child(
                            div()
                                .px(px(SPACE_2))
                                .py(px(SPACE_1))
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.err)
                                .child(msg),
                        )
                    })
                    // Subtle live workspace quick-actions footer (Changes + Open/Switch Folder)
                    .child(div().h(px(1.0)).mx(px(SPACE_1)).my(px(SPACE_1)).bg(t.grid_minor))
                    .when(!is_scratch, |col| {
                        col.child(
                            div()
                                .id("composer-ws-changes-row")
                                .debug_selector(|| "composer-ws-changes-row".into())
                                .h(px(CONTROL_H_SM))
                                .px(px(SPACE_2))
                                .rounded(px(RADIUS_SM))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(SPACE_2))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.set_active_popover(None, cx.reduce_motion());
                                    this.bridge.update(cx, |b, cx| {
                                        b.set_inspector_tab(InspectorTab::Changes, cx);
                                    });
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_primary)
                                        .child(
                                            div()
                                                .w(px(BRAND_MD))
                                                .h(px(BRAND_MD))
                                                .flex_shrink_0()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(icon(
                                                    StudioIcon::Diff,
                                                    ICON_SM,
                                                    t.ink_secondary,
                                                )),
                                        )
                                        .child("Changes"),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .font_family(FONT_MONO)
                                        .font_features(tabular_nums())
                                        .text_size(px(TYPE_BADGE))
                                        .when(diff_stats.files > 0, |r| {
                                            r.child(
                                                div()
                                                    .text_color(t.ink_muted)
                                                    .child(format!("{}f", diff_stats.files)),
                                            )
                                        })
                                        .child(
                                            div()
                                                .text_color(if diff_stats.additions > 0 {
                                                    t.ok
                                                } else {
                                                    t.ink_disabled
                                                })
                                                .child(format!("+{}", diff_stats.additions)),
                                        )
                                        .child(
                                            div()
                                                .text_color(if diff_stats.deletions > 0 {
                                                    t.err
                                                } else {
                                                    t.ink_disabled
                                                })
                                                .child(format!("-{}", diff_stats.deletions)),
                                        ),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("composer-ws-no-project")
                            .debug_selector(|| "composer-ws-no-project".to_string())
                            .h(px(CONTROL_H_SM))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_active_popover(None, cx.reduce_motion());
                                if !this.bridge.read(cx).is_scratch_mode() {
                                    this.bridge.update(cx, |b, cx| b.close_folder(cx));
                                }
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_META))
                                    .text_color(if is_scratch {
                                        t.ink_bright
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(
                                        div()
                                            .w(px(BRAND_MD))
                                            .h(px(BRAND_MD))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon(StudioIcon::Spark, ICON_SM, t.ink_muted)),
                                    )
                                    .child("No project"),
                            )
                            .when(is_scratch, |r| {
                                r.child(icon(StudioIcon::Check, ICON_SM, t.pyrite))
                            }),
                    )
                    .child(
                        div()
                            .id("composer-ws-open-folder")
                            .h(px(CONTROL_H_SM))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.set_active_popover(None, cx.reduce_motion());
                                this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .child(
                                        div()
                                            .w(px(BRAND_MD))
                                            .h(px(BRAND_MD))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(icon(StudioIcon::Folder, ICON_SM, t.ink_muted)),
                                    )
                                    .child(if is_scratch {
                                        "Open Folder…"
                                    } else {
                                        "Switch Folder…"
                                    }),
                            )
                            .child(StudioKeycap::render(t, "Ctrl+Shift+O")),
                    );

                strip.child(
                    div()
                        .absolute()
                        .bottom(px(28.0 - anim_offset_y))
                        .left_0()
                        .child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::BottomLeft)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(body),
                            )
                            .priority(30),
                        ),
                )
            })
            // Active Task Peak Popover (max_w 340px, max_h 320px, scrollable, direct Stop when running)
            .when(tasks_open && show_task_peak, |strip| {
                let count_label = if has_todos {
                    format!("{}/{}", todo_summary.completed, todo_summary.total)
                } else {
                    "LIVE".to_string()
                };
                let body = div()
                    .id("composer-tasks-popover")
                    .relative()
                    .w(px(340.0))
                    .max_w_full()
                    .max_h(px(320.0))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .opacity(anim_opacity)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if let Some(b) = tasks_pill_out_check.get() {
                            if b.contains(&ev.position) {
                                return;
                            }
                        }
                        if this.active_popover == Some(ActivePopover::Tasks) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            let pop_sink = hud_tasks_pop_sink.clone();
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        pop_sink.borrow_mut().tasks_popover = Some(b);
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                        }
                        #[cfg(not(test))]
                        {
                            el
                        }
                    })
                    // Header: TASKS · N/M + optional Stop button + Open in Inspector button
                    .child(
                        div()
                            .relative()
                            .h(px(34.0))
                            .px(px(SPACE_3))
                            .flex_shrink_0()
                            .border_b_1()
                            .border_color(t.grid_minor)
                            .bg(t.surface)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    let header_sink = hud_tasks_pop_sink.clone();
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                header_sink.borrow_mut().tasks_popover_header =
                                                    Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                                }
                                #[cfg(not(test))]
                                {
                                    el
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_BADGE))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_muted)
                                            .child(if has_todos { "TASKS" } else { "ACTIVE TURN" }),
                                    )
                                    .child(
                                        div()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_BADGE))
                                            .text_color(if todo_summary.all_completed {
                                                t.ok
                                            } else if !has_todos && is_streaming {
                                                t.pyrite
                                            } else {
                                                t.ink_secondary
                                            })
                                            .child(count_label),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .flex_shrink_0()
                                    .when(is_streaming, |hdr| {
                                        hdr.child(
                                            div()
                                                .id("composer-tasks-stop-turn")
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err.alpha(0.45))
                                                .hover(|s| s.bg(t.tint_err))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.err)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.stop_active_turn(cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Stop, ICON_XS, t.err))
                                                .child("Stop"),
                                        )
                                    })
                                    .when(has_todos, |hdr| {
                                        hdr.child(
                                            div()
                                                .id("composer-tasks-open-inspector")
                                                .debug_selector(|| {
                                                    "composer-tasks-open-inspector".into()
                                                })
                                                .h(px(22.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.elevated)
                                                .border_1()
                                                .border_color(t.grid_minor)
                                                .hover(|s| {
                                                    s.bg(t.surface_hover).border_color(t.grid_major)
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(t.ink_primary)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.set_active_popover(
                                                        None,
                                                        cx.reduce_motion(),
                                                    );
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.set_inspector_tab(
                                                            InspectorTab::Tasks,
                                                            cx,
                                                        );
                                                    });
                                                    cx.notify();
                                                }))
                                                .child("Open in Inspector")
                                                .child(icon(
                                                    StudioIcon::ArrowRight,
                                                    ICON_XS,
                                                    t.ink_muted,
                                                )),
                                        )
                                    }),
                            ),
                    )
                    // Scrollable checklist reusing InspectorPaneView's exact row language
                    .child(
                        div()
                            .id("composer-tasks-popover-scroll")
                            .w_full()
                            .max_h(px(272.0))
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.task_popover_scroll)
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .flex()
                            .flex_col()
                            .justify_start()
                            .items_stretch()
                            .gap(px(SPACE_2))
                            .when(!has_todos && is_streaming, |list| {
                                list.child(
                                    div()
                                        .px(px(SPACE_1))
                                        .py(px(SPACE_2))
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child("Turn in progress — no plan steps reported yet."),
                                )
                            })
                            .children(todos.iter().enumerate().map(|(idx, todo)| {
                                let row = render_todo_row(
                                    "peek-task",
                                    idx,
                                    todo,
                                    is_streaming,
                                    cx.reduce_motion(),
                                    t,
                                );
                                if idx == 0 {
                                    #[cfg(test)]
                                    let row_sink = hud_tasks_pop_sink.clone();
                                    div()
                                        .relative()
                                        .w_full()
                                        .flex_shrink_0()
                                        .child(row)
                                        .when(cfg!(test), |el| {
                                            #[cfg(test)]
                                            {
                                                el.child(
                                                    gpui::canvas(
                                                        move |b, _, _| {
                                                            row_sink
                                                                .borrow_mut()
                                                                .tasks_popover_first_row = Some(b);
                                                        },
                                                        |_, _, _, _| {},
                                                    )
                                                    .absolute()
                                                    .inset_0()
                                                    .size_full(),
                                                )
                                            }
                                            #[cfg(not(test))]
                                            {
                                                el
                                            }
                                        })
                                        .into_any_element()
                                } else {
                                    row
                                }
                            })),
                    );

                strip.child(
                    div()
                        .absolute()
                        .bottom(px(28.0 - anim_offset_y))
                        .right_0()
                        .child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::BottomRight)
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(body),
                            )
                            .priority(30),
                        ),
                )
            })
    }

    fn render_permission_mode_picker(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (mode, work_mode, is_scratch, is_trusted) = self.bridge.read_with(cx, |b, _| {
            (
                b.permission_mode,
                b.work_mode,
                b.is_scratch_mode(),
                b.is_active_workspace_trusted(),
            )
        });
        let in_plan_override =
            work_mode == ComposerWorkMode::Plan && mode != AgentModeDto::ReadOnly;
        let open = self.active_popover == Some(ActivePopover::PermissionMode);
        let (pill_icon, pill_label, is_autopilot) = if in_plan_override {
            (StudioIcon::Lock, "Read-only (Plan)", false)
        } else {
            match mode {
                AgentModeDto::ReadOnly => {
                    (StudioIcon::Lock, canonical_permission_label(mode), false)
                }
                AgentModeDto::Review => {
                    (StudioIcon::Shield, canonical_permission_label(mode), false)
                }
                AgentModeDto::Auto => (StudioIcon::Spark, canonical_permission_label(mode), false),
                AgentModeDto::Autopilot => {
                    (StudioIcon::Bolt, canonical_permission_label(mode), true)
                }
            }
        };
        let fg = if in_plan_override {
            t.ink_muted
        } else if is_autopilot {
            t.warn
        } else if mode == AgentModeDto::Auto {
            t.pyrite
        } else if open {
            t.ink_bright
        } else {
            t.ink_secondary
        };
        let bg = if in_plan_override {
            t.faint
        } else if is_autopilot {
            t.warn_well
        } else if open {
            t.surface_active
        } else if mode == AgentModeDto::Auto {
            t.tint_accent
        } else {
            t.surface
        };
        let border = if in_plan_override {
            t.grid_minor
        } else if is_autopilot {
            t.warn.alpha(0.7)
        } else if open || mode == AgentModeDto::Auto {
            t.pyrite
        } else {
            t.grid_minor
        };

        let pending_trust_mode = self.pending_trust_prompt_mode;
        let options = PERMISSION_MODE_OPTIONS;

        let perm_probe_sink = self.perm_trigger_bounds.clone();
        let perm_out_check = self.perm_trigger_bounds.clone();
        #[cfg(test)]
        let perm_bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-permission-mode-root")
            .relative()
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-permission-mode-trigger")
                    .relative()
                    .h(px(20.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_2))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .hover(|s| s.border_color(if is_autopilot { t.warn } else { t.grid_major }))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                perm_probe_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    perm_bounds_sink.borrow_mut().permission_mode = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .on_click(cx.listener(|this, _, window, cx| {
                        let reduce = cx.reduce_motion();
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.set_active_popover(None, reduce);
                        } else {
                            this.set_active_popover(Some(ActivePopover::PermissionMode), reduce);
                            window.focus(&this.focus_handle, cx);
                        }
                        cx.notify();
                    }))
                    .child(icon(pill_icon, ICON_XS, fg))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .child(pill_label),
                    )
                    .child(icon(
                        if open {
                            StudioIcon::ChevronDown
                        } else {
                            StudioIcon::ChevronUp
                        },
                        ICON_XS,
                        if is_autopilot { t.warn } else { t.ink_muted },
                    )),
            )
            .when(open, |el| {
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_1))
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if perm_out_check
                            .get()
                            .is_some_and(|b| b.contains(&ev.position))
                        {
                            return;
                        }
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .px(px(SPACE_2))
                            .py(px(SPACE_1))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("WORKSPACE PERMISSIONS"),
                    )
                    .children(options.into_iter().enumerate().map(|(idx, (opt_mode, ic, title, desc))| {
                        let is_selected = mode == opt_mode;
                        let opt_is_autopilot = opt_mode == AgentModeDto::Autopilot;
                        let needs_trust = matches!(
                            opt_mode,
                            AgentModeDto::Auto | AgentModeDto::Autopilot
                        ) && !is_scratch && !is_trusted;
                        div()
                            .id(("composer-perm-opt", idx))
                            .w_full()
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_selected && opt_is_autopilot {
                                t.warn_well
                            } else if is_selected {
                                t.surface_active
                            } else {
                                t.surface_floating
                            })
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if needs_trust {
                                    this.pending_trust_prompt_mode = Some(opt_mode);
                                    cx.notify();
                                    return;
                                }
                                this.pending_trust_prompt_mode = None;
                                this.set_active_popover(None, cx.reduce_motion());
                                this.bridge.update(cx, |b, cx| {
                                    b.set_permission_mode(opt_mode, cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(SPACE_2))
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .h(px(16.0))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .child(icon(
                                                ic,
                                                ICON_SM,
                                                if opt_is_autopilot {
                                                    t.warn
                                                } else if is_selected {
                                                    t.pyrite
                                                } else {
                                                    t.ink_secondary
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_HALF))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if opt_is_autopilot {
                                                        t.warn
                                                    } else if is_selected {
                                                        t.ink_bright
                                                    } else {
                                                        t.ink_primary
                                                    })
                                                    .child(title),
                                            )
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_BADGE))
                                                    .line_height(lh_ui(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child(desc),
                                            ),
                                    ),
                            )
                            .when(is_selected, |row| {
                                row.child(icon(
                                    StudioIcon::Check,
                                    ICON_SM,
                                    if opt_is_autopilot { t.warn } else { t.pyrite },
                                ))
                            })
                    }))
                    .when_some(pending_trust_mode, |col, requested_mode| {
                        let prompt_label = if is_scratch {
                            "Open and trust a project folder first to enable Auto or Autopilot."
                        } else {
                            "This workspace is untrusted. Trust it first to enable Auto or Autopilot."
                        };
                        col.child(div().h(px(1.0)).mx(px(SPACE_2)).my(px(SPACE_HALF)).bg(t.grid_minor))
                            .child(
                                div()
                                    .id("composer-perm-trust-prompt")
                                    .p(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.warn_well)
                                    .border_1()
                                    .border_color(t.warn.alpha(0.55))
                                    .flex()
                                    .flex_col()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .text_size(px(TYPE_BADGE))
                                            .line_height(lh_ui(TYPE_BADGE))
                                            .text_color(t.ink_primary)
                                            .child(prompt_label),
                                    )
                                    .when(!is_scratch, |box_el| {
                                        box_el.child(
                                            div()
                                                .id("composer-perm-trust-and-switch")
                                                .h(px(24.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.pyrite)
                                                .hover(|s| s.opacity(0.92))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_META))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.pyrite_ink)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.pending_trust_prompt_mode = None;
                                                    this.set_active_popover(
                                                        None,
                                                        cx.reduce_motion(),
                                                    );
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.trust_active_workspace(cx);
                                                        b.set_permission_mode(requested_mode, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Shield, ICON_SM, t.pyrite_ink))
                                                .child("Trust folder"),
                                        )
                                    }),
                            )
                    })
                    .into_any_element();

                el.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::BottomLeft)
                                .offset(point(px(0.0), px(-6.0)))
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .id("composer-permission-popover")
                                        .w(px(292.0))
                                        .max_w_full()
                                        .p(px(SPACE_1))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.surface_floating)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .flex()
                                        .flex_col()
                                        .occlude()
                                        .on_scroll(|_, _, cx| cx.stop_propagation())
                                        .child(body),
                                ),
                        )
                        .priority(25),
                    ),
                )
            })
    }

    fn render_mention_popover(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.active_popover != Some(ActivePopover::Mention) {
            return None;
        }
        let items = self.mention_items.clone();
        let active_ix = self.completion_index;
        let query = self.mention_query.clone();

        let body = div()
            .id("composer-mention-scroll")
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.set_active_popover(None, cx.reduce_motion());
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().child("Mentions"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .child(format!("@{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_muted)
                        .child("No matching files, folders, or skills"),
                )
            })
            .children(items.into_iter().enumerate().map(|(ix, item)| {
                let selected = ix == active_ix;
                let ic = match item.kind {
                    MentionEntryKindDto::Folder => StudioIcon::Folder,
                    MentionEntryKindDto::Skill => StudioIcon::Spark,
                    MentionEntryKindDto::Rule => StudioIcon::Shield,
                    _ => StudioIcon::File,
                };
                div()
                    .id(SharedString::from(format!("mention-opt-{ix}")))
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_SM))
                    .bg(if selected {
                        t.surface_active
                    } else {
                        t.surface_floating
                    })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener({
                        let chosen = item.clone();
                        move |this, _, window, cx| {
                            this.apply_mention(&chosen, window, cx);
                        }
                    }))
                    .child(icon(
                        ic,
                        ICON_SM,
                        if selected { t.pyrite } else { t.ink_muted },
                    ))
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().child(
                            div()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_META))
                                .text_color(if selected {
                                    t.ink_bright
                                } else {
                                    t.ink_primary
                                })
                                .child(item.path.clone()),
                        ),
                    )
            }))
            .into_any_element();

        Some(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::BottomLeft)
                        .offset(point(px(0.0), px(-6.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .id("composer-mention-popover")
                                .w(px(340.0))
                                .max_w_full()
                                .p(px(SPACE_1))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(body),
                        ),
                )
                .priority(20),
            ),
        )
    }

    fn render_slash_popover(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        if self.active_popover != Some(ActivePopover::Slash) {
            return None;
        }
        let items = self.slash_items.clone();
        let active_ix = self.completion_index;
        let query = self.slash_query.clone();
        let plane_section_label = self.bridge.read_with(cx, |b, _| {
            let plane = b.active_session_plane();
            plane_display_label(&plane).to_string()
        });
        let has_plane_items = items.iter().any(|i| i.section == SlashItemSection::Plane);
        let has_skarn_items = items.iter().any(|i| i.section == SlashItemSection::Skarn);
        let mut rendered_rows = Vec::with_capacity(items.len() + 2);
        let mut last_section: Option<SlashItemSection> = None;
        for (ix, item) in items.iter().enumerate() {
            if last_section != Some(item.section) && (has_plane_items || has_skarn_items) {
                last_section = Some(item.section);
                let (sec_id, sec_label, sec_debug) = match item.section {
                    SlashItemSection::Plane => (
                        "composer-slash-section-plane",
                        plane_section_label.clone(),
                        "composer-slash-section-plane",
                    ),
                    SlashItemSection::Skarn => (
                        "composer-slash-section-skarn",
                        "Skarn".to_string(),
                        "composer-slash-section-skarn",
                    ),
                };
                rendered_rows.push(
                    div()
                        .id(SharedString::from(format!("{sec_id}-{ix}")))
                        .debug_selector(move || sec_debug.to_string())
                        .w_full()
                        .min_w_0()
                        .px(px(SPACE_2))
                        .pt(px(if ix == 0 { SPACE_HALF } else { SPACE_1 }))
                        .pb(px(SPACE_HALF))
                        .font_family(FONT_MONO)
                        .text_size(px(TYPE_BADGE))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(t.ink_muted)
                        .child(sec_label)
                        .into_any_element(),
                );
            }
            let selected = ix == active_ix;
            let ic = match item.id {
                "plane" => StudioIcon::Spark,
                "new" => StudioIcon::Plus,
                "plan" => StudioIcon::Shield,
                "review" => StudioIcon::GitBranch,
                "skill" => StudioIcon::Spark,
                _ => StudioIcon::Terminal,
            };
            let cmd_sel = item.title.clone();
            let hint = item.input_hint.clone();
            rendered_rows.push(
                div()
                    .id(SharedString::from(format!("slash-opt-{ix}")))
                    .debug_selector(move || format!("slash-opt-command-{cmd_sel}"))
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_SM))
                    .bg(if selected {
                        t.surface_active
                    } else {
                        t.surface_floating
                    })
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .on_mouse_down(MouseButton::Left, {
                        let chosen = item.clone();
                        cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.apply_slash(&chosen, window, cx);
                        })
                    })
                    .child(icon(
                        ic,
                        ICON_SM,
                        if selected { t.pyrite } else { t.ink_muted },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .text_size(px(TYPE_META))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(if selected {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(item.command.clone()),
                                    )
                                    .when_some(hint, |r, h| {
                                        r.child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(h),
                                        )
                                    }),
                            )
                            .when(!item.description.is_empty(), |col| {
                                col.child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.ink_muted)
                                        .child(item.description.clone()),
                                )
                            }),
                    )
                    .when(item.badge != "plane", |row| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .px(px(SPACE_1))
                                .py(px(SPACE_HALF))
                                .rounded(px(RADIUS_2))
                                .bg(t.surface)
                                .font_family(FONT_MONO)
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(item.badge),
                        )
                    })
                    .into_any_element(),
            );
        }

        let body = div()
            .id("composer-slash-scroll")
            .track_scroll(&self.slash_popup_scroll)
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.set_active_popover(None, cx.reduce_motion());
                cx.notify();
            }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .px(px(SPACE_2))
                    .py(px(SPACE_1))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().child("Slash commands"))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .child(format!("/{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(SPACE_2))
                        .py(px(SPACE_2))
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_muted)
                        .child("No matching commands or skills"),
                )
            })
            .children(rendered_rows)
            .into_any_element();

        Some(
            div().absolute().top_0().left_0().child(
                deferred(
                    anchored()
                        .anchor(Anchor::BottomLeft)
                        .offset(point(px(0.0), px(-6.0)))
                        .snap_to_window_with_margin(px(8.0))
                        .child(
                            div()
                                .id("composer-slash-popover")
                                .w(px(340.0))
                                .max_w_full()
                                .p(px(SPACE_1))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(body),
                        ),
                )
                .priority(20),
            ),
        )
    }

    fn open_model_switcher_default(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (active_plane, active_gateway_pid, planes, byok_models) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.active_session_plane(),
                    b.inferred_gateway_provider_id(),
                    b.available_planes(),
                    b.available_models(),
                )
            });
        let target = if !active_plane.id.is_native_skarn() {
            ModelFlyoutTarget::Plane(active_plane.id)
        } else {
            ModelFlyoutTarget::Provider(normalize_provider_key(&active_gateway_pid))
        };
        let (scoped, _) =
            scoped_models_for_target(&target, &planes, &byok_models, &active_gateway_pid);
        self.model_search_query.clear();
        self.model_flyout_target = Some(target);
        self.model_flyout_narrow_in_level2 = false;
        let show_search = should_show_model_quick_search(scoped.len());
        self.model_search_input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            if show_search {
                inp.focus(window, cx);
            }
        });
        if !show_search {
            window.focus(&self.focus_handle, cx);
        }
        self.model_list_scroll.set_offset(point(px(0.0), px(0.0)));
        self.set_active_popover(Some(ActivePopover::Model), cx.reduce_motion());
    }

    fn render_model_picker(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        let is_dark = !self.bridge.read(cx).theme_variant.is_light();
        let open = self.active_popover == Some(ActivePopover::Model);
        let (
            models,
            active_display_name,
            active_id,
            planes,
            active_plane,
            active_gateway_pid,
            reasoning_cap,
            active_effort,
            plane_updates_checking,
        ) = self.bridge.read_with(cx, |b, _| {
            let active_name = b.active_model_ref().map(|m| m.display_name.clone());
            let (models, planes) = if open {
                (b.available_models(), b.available_planes())
            } else {
                (Vec::new(), Vec::new())
            };
            (
                models,
                active_name,
                b.effective_model_id(),
                planes,
                b.active_session_plane(),
                b.inferred_gateway_provider_id(),
                b.active_reasoning_capability(),
                b.active_reasoning_effort(),
                b.is_plane_updates_checking(),
            )
        });
        let active_plane_is_external = !active_plane.id.is_native_skarn();
        let active_plane_fallback = match active_plane.kind {
            PlaneKind::AntigravityAcp => Some("antigravity"),
            PlaneKind::ClaudeAgentCli => Some("claude"),
            PlaneKind::CodexAppServer => Some("openai"),
            PlaneKind::GeminiCliAcp => Some("gemini"),
            _ => Some(active_gateway_pid.as_str()),
        };
        let trigger_brand = active_id
            .as_deref()
            .map(|id| brand_for_model(id, active_plane_fallback))
            .unwrap_or_else(|| {
                if active_plane_is_external {
                    brand_for_plane(active_plane.kind)
                } else {
                    brand_for_provider(&active_gateway_pid)
                }
            });

        let full_label = active_display_name
            .or_else(|| {
                active_id.as_deref().and_then(|id| {
                    if active_plane_is_external {
                        active_plane
                            .models
                            .iter()
                            .find(|m| m.id == id)
                            .map(|m| m.display_name.clone())
                            .or_else(|| {
                                plane_model_entries(&active_plane)
                                    .into_iter()
                                    .find(|m| {
                                        m.id == id || m.effort_variants.iter().any(|(_, s)| s == id)
                                    })
                                    .map(|m| m.display_name)
                            })
                    } else {
                        None
                    }
                })
            })
            .or_else(|| active_id.clone())
            .unwrap_or_else(|| "Select model".to_string());
        let trigger_label = leaf_model_label(&full_label).to_string();

        let reasoning_options = if reasoning_cap.kind != ReasoningKindDto::None {
            visible_reasoning_levels(&reasoning_cap)
        } else {
            Vec::new()
        };
        let secondary_label: Option<String> = if !reasoning_options.is_empty() {
            active_effort
                .as_deref()
                .and_then(|id| {
                    reasoning_options
                        .iter()
                        .find(|o| o.id.eq_ignore_ascii_case(id))
                        .map(|o| {
                            if self.compact {
                                compact_reasoning_label(&o.label)
                            } else {
                                effort_display_label(&o.label)
                            }
                        })
                })
                .or_else(|| {
                    if active_plane_is_external {
                        Some(plane_display_label(&active_plane).to_string())
                    } else {
                        None
                    }
                })
        } else if active_plane_is_external {
            Some(plane_display_label(&active_plane).to_string())
        } else {
            None
        };

        let trigger_bounds_sink = self.model_trigger_bounds.clone();
        let model_level1_sink = self.model_level1_bounds.clone();
        let model_level2_sink = self.model_level2_bounds.clone();
        let model_trigger_out_check_l1 = self.model_trigger_bounds.clone();
        let model_level1_out_check_l1 = self.model_level1_bounds.clone();
        let model_level2_out_check_l1 = self.model_level2_bounds.clone();
        let model_trigger_out_check_l2 = self.model_trigger_bounds.clone();
        let model_level1_out_check_l2 = self.model_level1_bounds.clone();
        let model_level2_out_check_l2 = self.model_level2_bounds.clone();
        if !open {
            self.model_level1_bounds.set(None);
            self.model_level2_bounds.set(None);
        }
        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-model-picker-root")
            .relative()
            .min_w_0()
            .flex_shrink(1.0)
            .child(
                div()
                    .id("composer-model-trigger")
                    .debug_selector(|| "composer-model-trigger".to_string())
                    .relative()
                    .h(px(CONTROL_H_MD))
                    .px(px(if self.compact { 4.0 } else { 8.0 }))
                    .min_w_0()
                    .max_w(px(if self.compact { 176.0 } else { 300.0 }))
                    .overflow_hidden()
                    .rounded(px(RADIUS_SM))
                    .when(open, |el| el.bg(t.surface_hover))
                    .hover(|s| s.bg(t.surface_hover))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_1))
                    .text_size(px(TYPE_META))
                    .text_color(t.ink_primary)
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        if this.active_popover != Some(ActivePopover::Model) {
                            this.open_model_switcher_default(window, cx);
                        } else {
                            this.set_active_popover(None, cx.reduce_motion());
                        }
                        cx.notify();
                    }))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                trigger_bounds_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    bounds_sink.borrow_mut().model = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    .child(render_brand_icon(trigger_brand, BRAND_SM, is_dark))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_primary)
                            .child(trigger_label),
                    )
                    .when_some(secondary_label, |el, sec| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(sec),
                        )
                    })
                    .child(div().flex_shrink_0().flex().items_center().child(icon(
                        if open {
                            StudioIcon::ChevronUp
                        } else {
                            StudioIcon::ChevronDown
                        },
                        ICON_SM,
                        t.ink_muted,
                    ))),
            )
            .when(open, |el| {
                let viewport_w = f32::from(window.viewport_size().width);
                let narrow = should_use_narrow_single_panel(viewport_w);
                let trigger_left = self
                    .model_trigger_bounds
                    .get()
                    .map(|b| f32::from(b.left()))
                    .unwrap_or(0.0);
                let flip_left = !narrow && should_flip_flyout_left(trigger_left, viewport_w);

                let coding_planes: Vec<PlaneDescriptor> = planes
                    .iter()
                    .filter(|p| !p.id.is_native_skarn())
                    .cloned()
                    .collect();
                let byok_providers = canonical_byok_providers(&active_gateway_pid);
                let norm_active_gateway = normalize_provider_key(&active_gateway_pid);
                let focused_target = self.model_flyout_target.clone();
                let show_level1 = !narrow || !self.model_flyout_narrow_in_level2;
                let show_level2 =
                    focused_target.is_some() && (!narrow || self.model_flyout_narrow_in_level2);
                if !show_level1 {
                    self.model_level1_bounds.set(None);
                }
                if !show_level2 {
                    self.model_level2_bounds.set(None);
                }

                let active_plane_id_for_refresh = active_plane.id.clone();

                let level1_panel = div()
                    .id("composer-model-level1")
                    .debug_selector(|| "composer-model-level1".to_string())
                    .relative()
                    .w(px(LEVEL1_WIDTH_PX))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .flex_shrink_0()
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let inside_model_ui = model_trigger_out_check_l1
                            .get()
                            .is_some_and(|b| b.contains(&ev.position))
                            || model_level1_out_check_l1
                                .get()
                                .is_some_and(|b| b.contains(&ev.position))
                            || model_level2_out_check_l1
                                .get()
                                .is_some_and(|b| b.contains(&ev.position));
                        if inside_model_ui {
                            return;
                        }
                        if this.active_popover == Some(ActivePopover::Model) {
                            this.set_active_popover(None, cx.reduce_motion());
                            cx.notify();
                        }
                    }))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                model_level1_sink.set(Some(b));
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    // Header: Plane & Provider + Refresh
                    .child(
                        div()
                            .h(px(30.0))
                            .px(px(SPACE_3))
                            .border_b_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_secondary)
                                    .child("Plane & Provider"),
                            )
                            .child(
                                div()
                                    .id("composer-model-refresh-btn")
                                    .w(px(22.0))
                                    .h(px(22.0))
                                    .rounded(px(RADIUS_SM))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .tooltip(studio_tooltip(t, "Refresh plane status & usage"))
                                    .when(!plane_updates_checking, |b| {
                                        b.cursor_pointer()
                                            .hover(|s| s.bg(t.surface_hover))
                                            .active(|s| s.bg(t.surface_active))
                                    })
                                    .when(plane_updates_checking, |b| b.opacity(0.5))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let pid = active_plane_id_for_refresh.clone();
                                        this.bridge.update(cx, |b, cx| {
                                            let _ = b.refresh_plane_usage_with_cx(pid, cx);
                                            let _ = b.check_plane_updates_with_cx(cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(icon(StudioIcon::Refresh, ICON_SM, t.ink_muted)),
                            ),
                    )
                    // Group 1: Coding Planes
                    .child(
                        div()
                            .p(px(SPACE_1))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .children(coding_planes.into_iter().enumerate().map(|(idx, plane)| {
                                let is_active_plane = plane.id == active_plane.id;
                                let is_focused = focused_target.as_ref()
                                    == Some(&ModelFlyoutTarget::Plane(plane.id.clone()));
                                let label = plane_display_label(&plane).to_string();
                                let brand = brand_for_plane(plane.kind);
                                let pid_hover = plane.id.clone();
                                let pid_click = plane.id.clone();
                                let available = plane.available;
                                div()
                                    .id(("switcher-plane-row", idx))
                                    .debug_selector(move || {
                                        format!("switcher-plane-{}", plane.id.as_str())
                                    })
                                    .h(px(30.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if is_focused {
                                        t.surface_active
                                    } else {
                                        gpui::rgba(0x0000_0000)
                                    })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .when(!narrow, |row| {
                                        row.on_hover(cx.listener(
                                            move |this, hovered: &bool, _, cx| {
                                                let next =
                                                    ModelFlyoutTarget::Plane(pid_hover.clone());
                                                if *hovered {
                                                    if this.model_flyout_target.as_ref()
                                                        == Some(&next)
                                                    {
                                                        this.model_hover_pending = None;
                                                        return;
                                                    }
                                                    this.model_hover_pending = Some(next.clone());
                                                    this.model_hover_task =
                                                        cx.spawn(async move |weak, cx| {
                                                            cx.background_executor()
                                                                .timer(Duration::from_millis(120))
                                                                .await;
                                                            let _ = weak.update(cx, |v, cx| {
                                                                if v.model_hover_pending.as_ref()
                                                                    == Some(&next)
                                                                {
                                                                    v.model_hover_pending = None;
                                                                    v.model_flyout_target =
                                                                        Some(next);
                                                                    v.model_search_query.clear();
                                                                    v.model_search_input.update(
                                                                        cx,
                                                                        |inp, cx| {
                                                                            inp.set_value("", cx)
                                                                        },
                                                                    );
                                                                    v.model_list_scroll.set_offset(
                                                                        point(px(0.0), px(0.0)),
                                                                    );
                                                                    cx.notify();
                                                                }
                                                            });
                                                        });
                                                } else if this.model_hover_pending.as_ref()
                                                    == Some(&next)
                                                {
                                                    this.model_hover_pending = None;
                                                    this.model_hover_task = gpui::Task::ready(());
                                                }
                                            },
                                        ))
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        let next = ModelFlyoutTarget::Plane(pid_click.clone());
                                        this.model_flyout_target = Some(next);
                                        this.model_flyout_narrow_in_level2 = true;
                                        this.model_search_query.clear();
                                        this.model_search_input
                                            .update(cx, |inp, cx| inp.set_value("", cx));
                                        this.model_list_scroll.set_offset(point(px(0.0), px(0.0)));
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_2))
                                            .min_w_0()
                                            .flex_1()
                                            .child(render_brand_icon(brand, BRAND_MD, is_dark))
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(TYPE_UI))
                                                    .font_weight(if is_active_plane {
                                                        FontWeight::SEMIBOLD
                                                    } else {
                                                        FontWeight::NORMAL
                                                    })
                                                    .text_color(if is_active_plane {
                                                        t.ink_bright
                                                    } else if available {
                                                        t.ink_primary
                                                    } else {
                                                        t.ink_muted
                                                    })
                                                    .child(label),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .flex_shrink_0()
                                            .when(is_active_plane, |r| {
                                                r.child(
                                                    div()
                                                        .w(px(5.0))
                                                        .h(px(5.0))
                                                        .rounded(px(RADIUS_PILL))
                                                        .bg(t.pyrite),
                                                )
                                            })
                                            .when(!is_active_plane && !available, |r| {
                                                r.child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.ink_muted)
                                                        .child("Setup"),
                                                )
                                            })
                                            .child(icon(
                                                StudioIcon::ChevronRight,
                                                ICON_SM,
                                                t.ink_muted,
                                            )),
                                    )
                            })),
                    )
                    // Hairline + Section label
                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                    .child(
                        div()
                            .px(px(SPACE_3))
                            .pt(px(SPACE_2))
                            .pb(px(SPACE_HALF))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_muted)
                            .child("BYOK · Skarn Native"),
                    )
                    // Group 2: BYOK Providers
                    .child(
                        div()
                            .px(px(SPACE_1))
                            .pb(px(SPACE_1))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .children(byok_providers.into_iter().enumerate().map(
                                |(idx, (pid, label))| {
                                    let is_active_provider = active_plane.id.is_native_skarn()
                                        && pid == norm_active_gateway;
                                    let is_focused = focused_target.as_ref()
                                        == Some(&ModelFlyoutTarget::Provider(pid.clone()));
                                    let brand = brand_for_provider(&pid);
                                    let (prov_models, _) = scoped_models_for_target(
                                        &ModelFlyoutTarget::Provider(pid.clone()),
                                        &planes,
                                        &models,
                                        &active_gateway_pid,
                                    );
                                    let count = prov_models.len();
                                    let pid_hover = pid.clone();
                                    let pid_click = pid.clone();
                                    div()
                                        .id(("switcher-provider-row", idx))
                                        .debug_selector(move || format!("switcher-provider-{pid}"))
                                        .h(px(29.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_focused {
                                            t.surface_active
                                        } else {
                                            gpui::rgba(0x0000_0000)
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .when(!narrow, |row| {
                                            row.on_hover(cx.listener(
                                                move |this, hovered: &bool, _, cx| {
                                                    let next = ModelFlyoutTarget::Provider(
                                                        pid_hover.clone(),
                                                    );
                                                    if *hovered {
                                                        if this.model_flyout_target.as_ref()
                                                            == Some(&next)
                                                        {
                                                            this.model_hover_pending = None;
                                                            return;
                                                        }
                                                        this.model_hover_pending =
                                                            Some(next.clone());
                                                        this.model_hover_task =
                                                            cx.spawn(async move |weak, cx| {
                                                                cx.background_executor()
                                                                    .timer(Duration::from_millis(
                                                                        120,
                                                                    ))
                                                                    .await;
                                                                let _ = weak.update(cx, |v, cx| {
                                                                    if v.model_hover_pending
                                                                        .as_ref()
                                                                        == Some(&next)
                                                                    {
                                                                        v.model_hover_pending =
                                                                            None;
                                                                        v.model_flyout_target =
                                                                            Some(next);
                                                                        v.model_search_query
                                                                            .clear();
                                                                        v.model_search_input
                                                                            .update(
                                                                                cx,
                                                                                |inp, cx| {
                                                                                    inp.set_value(
                                                                                        "", cx,
                                                                                    )
                                                                                },
                                                                            );
                                                                        v.model_list_scroll
                                                                            .set_offset(point(
                                                                                px(0.0),
                                                                                px(0.0),
                                                                            ));
                                                                        cx.notify();
                                                                    }
                                                                });
                                                            });
                                                    } else if this.model_hover_pending.as_ref()
                                                        == Some(&next)
                                                    {
                                                        this.model_hover_pending = None;
                                                        this.model_hover_task =
                                                            gpui::Task::ready(());
                                                    }
                                                },
                                            ))
                                        })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let next =
                                                ModelFlyoutTarget::Provider(pid_click.clone());
                                            this.model_flyout_target = Some(next);
                                            this.model_flyout_narrow_in_level2 = true;
                                            this.model_search_query.clear();
                                            this.model_search_input
                                                .update(cx, |inp, cx| inp.set_value("", cx));
                                            this.model_list_scroll
                                                .set_offset(point(px(0.0), px(0.0)));
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .min_w_0()
                                                .flex_1()
                                                .child(render_brand_icon(brand, BRAND_MD, is_dark))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(TYPE_UI))
                                                        .font_weight(if is_active_provider {
                                                            FontWeight::SEMIBOLD
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_active_provider {
                                                            t.ink_bright
                                                        } else if count > 0 {
                                                            t.ink_primary
                                                        } else {
                                                            t.ink_muted
                                                        })
                                                        .child(label),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .flex_shrink_0()
                                                .when(count > 0, |r| {
                                                    r.child(
                                                        div()
                                                            .font_family(FONT_MONO)
                                                            .font_features(tabular_nums())
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(if is_active_provider {
                                                                t.pyrite
                                                            } else {
                                                                t.ink_muted
                                                            })
                                                            .child(format!("{count}")),
                                                    )
                                                })
                                                .child(icon(
                                                    StudioIcon::ChevronRight,
                                                    ICON_SM,
                                                    t.ink_muted,
                                                )),
                                        )
                                },
                            )),
                    )
                    // Hairline footer: View Usage & Configure Providers
                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                    .child(
                        div()
                            .p(px(SPACE_1))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .child(
                                div()
                                    .id("composer-model-view-usage")
                                    .h(px(27.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.open_workspace_popover(cx.reduce_motion(), cx);
                                        cx.notify();
                                    }))
                                    .child("View Usage")
                                    .child(icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted)),
                            )
                            .child(
                                div()
                                    .id("composer-model-configure-providers")
                                    .h(px(27.0))
                                    .px(px(SPACE_2))
                                    .rounded(px(RADIUS_SM))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.set_active_popover(None, cx.reduce_motion());
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_settings(SettingsTab::Providers, cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child("Configure Providers…"),
                            ),
                    );

                let level2_panel = focused_target.as_ref().map(|target| {
                    let (target_brand, target_title, target_plane_id, target_account_label, is_plane_target) =
                        match target {
                            ModelFlyoutTarget::Plane(pid) => {
                                let desc = planes.iter().find(|p| &p.id == pid);
                                let brand = desc
                                    .map(|p| brand_for_plane(p.kind))
                                    .unwrap_or(BrandId::Skarn);
                                let title = desc
                                    .map(plane_display_label)
                                    .unwrap_or(pid.as_str())
                                    .to_string();
                                let acct = desc.and_then(|p| p.account_label.clone());
                                (brand, title, pid.clone(), acct, true)
                            }
                            ModelFlyoutTarget::Provider(pid) => (
                                brand_for_provider(pid),
                                provider_display_label(pid).to_string(),
                                skarn_protocol::PlaneId::native_skarn(),
                                None,
                                false,
                            ),
                        };
                    let (is_models_refreshing, refresh_status_msg) = if is_plane_target {
                        self.bridge.read_with(cx, |b, _| {
                            b.merged_plane(&target_plane_id)
                                .map(|m| (m.models_refreshing, m.refresh_status))
                                .unwrap_or((false, None))
                        })
                    } else {
                        (false, None)
                    };

                    let (all_scoped, empty_note) =
                        scoped_models_for_target(target, &planes, &models, &active_gateway_pid);
                    let show_search = should_show_model_quick_search(all_scoped.len());
                    let query = if show_search {
                        self.model_search_query.trim().to_ascii_lowercase()
                    } else {
                        String::new()
                    };
                    let filtered: Vec<SwitcherModelRow> = all_scoped
                        .into_iter()
                        .filter(|m| {
                            if query.is_empty() {
                                true
                            } else {
                                m.id.to_ascii_lowercase().contains(&query)
                                    || m.display_name.to_ascii_lowercase().contains(&query)
                            }
                        })
                        .collect();
                    let has_rows = !filtered.is_empty();
                    let active_plane_effort_variants: Vec<(String, String)> = if is_plane_target {
                        filtered
                            .iter()
                            .find(|m| {
                                active_plane.id == target_plane_id
                                    && active_id.as_deref().is_some_and(|aid| {
                                        m.id == aid
                                            || m.effort_variants.iter().any(|(_, slug)| slug == aid)
                                    })
                            })
                            .map(|m| m.effort_variants.clone())
                            .unwrap_or_default()
                    } else {
                        Vec::new()
                    };
                    let target_matches_active =
                        effort_bar_targets_active(target, &active_plane.id, &active_gateway_pid);
                    let target_plane_for_refresh = target_plane_id.clone();

                    let l2_sink = model_level2_sink.clone();
                    let l2_trig_check = model_trigger_out_check_l2.clone();
                    let l2_l1_check = model_level1_out_check_l2.clone();
                    let l2_l2_check = model_level2_out_check_l2.clone();
                    div()
                        .id("composer-model-level2")
                        .debug_selector(|| "composer-model-level2".to_string())
                        .relative()
                        .w(px(if narrow { 268.0 } else { LEVEL2_WIDTH_PX }))
                        .rounded(px(RADIUS_MD))
                        .bg(t.surface_floating)
                        .border_1()
                        .border_color(t.grid_major)
                        .flex()
                        .flex_col()
                        .overflow_hidden()
                        .flex_shrink_0()
                        .occlude()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_mouse_down_out(cx.listener(
                            move |this, ev: &MouseDownEvent, _, cx| {
                                let inside_model_ui = l2_trig_check
                                    .get()
                                    .is_some_and(|b| b.contains(&ev.position))
                                    || l2_l1_check
                                        .get()
                                        .is_some_and(|b| b.contains(&ev.position))
                                    || l2_l2_check
                                        .get()
                                        .is_some_and(|b| b.contains(&ev.position));
                                if inside_model_ui {
                                    return;
                                }
                                if this.active_popover == Some(ActivePopover::Model) {
                                    this.set_active_popover(None, cx.reduce_motion());
                                    cx.notify();
                                }
                            },
                        ))
                        .child(
                            gpui::canvas(
                                move |b, _, _| {
                                    l2_sink.set(Some(b));
                                },
                                |_, _, _, _| {},
                            )
                            .absolute()
                            .inset_0()
                            .size_full(),
                        )
                        // Header: optional Back + logo + title + optional refresh
                        .child(
                            div()
                                .h(px(30.0))
                                .px(px(SPACE_2))
                                .border_b_1()
                                .border_color(t.grid_minor)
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
                                        .when(narrow, |hdr| {
                                            hdr.child(
                                                div()
                                                    .id("composer-model-level2-back")
                                                    .h(px(22.0))
                                                    .px(px(SPACE_1))
                                                    .rounded(px(RADIUS_SM))
                                                    .hover(|s| s.bg(t.surface_hover))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_secondary)
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        cx.stop_propagation();
                                                        this.model_flyout_narrow_in_level2 = false;
                                                        this.model_search_query.clear();
                                                        cx.notify();
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::ChevronLeft,
                                                        ICON_SM,
                                                        t.ink_secondary,
                                                    ))
                                                    .child("Back"),
                                            )
                                        })
                                        .child(render_brand_icon(target_brand, BRAND_SM, is_dark))
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .text_size(px(TYPE_META))
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(t.ink_primary)
                                                        .child(target_title),
                                                )
                                                .when_some(
                                                    target_account_label.clone(),
                                                    |title_row, acct| {
                                                        title_row.child(
                                                            mono_label(TYPE_BADGE, t.ink_muted)
                                                                .min_w_0()
                                                                .truncate()
                                                                .child(acct),
                                                        )
                                                    },
                                                ),
                                        ),
                                )
                                .when(is_plane_target, |hdr| {
                                    hdr.child(
                                        div()
                                            .id("composer-model-level2-refresh")
                                            .w(px(22.0))
                                            .h(px(22.0))
                                            .rounded(px(RADIUS_SM))
                                            .tooltip(studio_tooltip(
                                                t,
                                                if is_models_refreshing {
                                                    "Refreshing models…"
                                                } else {
                                                    "Refresh plane models & usage"
                                                },
                                            ))
                                            .when(!is_models_refreshing, |btn| {
                                                btn.hover(|s| s.bg(t.surface_hover))
                                                    .active(|s| s.bg(t.surface_active))
                                                    .cursor_pointer()
                                            })
                                            .when(is_models_refreshing, |btn| btn.opacity(0.75))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                if is_models_refreshing {
                                                    return;
                                                }
                                                let pid = target_plane_for_refresh.clone();
                                                let bridge = this.bridge.clone();
                                                cx.defer(move |cx| {
                                                    bridge.update(cx, |b, cx| {
                                                        let _ = b.refresh_plane_models_with_cx(
                                                            Some(pid.clone()),
                                                            cx,
                                                        );
                                                        let _ =
                                                            b.refresh_plane_usage_with_cx(pid, cx);
                                                        let _ = b.check_plane_updates_with_cx(cx);
                                                    });
                                                });
                                            }))
                                            .child(if is_models_refreshing {
                                                spinner_icon(
                                                    "composer-model-level2-refresh-spin",
                                                    ICON_SM,
                                                    t.pyrite,
                                                    true,
                                                    cx.reduce_motion(),
                                                )
                                                .into_any_element()
                                            } else {
                                                icon(StudioIcon::Refresh, ICON_SM, t.ink_muted)
                                                    .into_any_element()
                                            }),
                                    )
                                }),
                        )
                        // Inline refresh status strip when refreshing or reporting an outcome
                        .when_some(
                            refresh_status_msg.filter(|_| is_plane_target),
                            |panel, status_msg| {
                                let lower = status_msg.to_ascii_lowercase();
                                let status_color = if is_models_refreshing {
                                    t.pyrite
                                } else if lower.contains("timed out")
                                    || lower.contains("failed")
                                    || lower.contains("error")
                                    || lower.contains("no models")
                                {
                                    t.err
                                } else if lower.contains("sign-in") {
                                    t.warn
                                } else if lower.starts_with("loaded") {
                                    t.ok
                                } else {
                                    t.ink_secondary
                                };
                                panel.child(
                                    div()
                                        .id("composer-model-level2-refresh-status")
                                        .debug_selector(|| {
                                            "composer-model-level2-refresh-status".to_string()
                                        })
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .border_b_1()
                                        .border_color(t.grid_minor)
                                        .bg(t.well)
                                        .text_size(px(TYPE_BADGE))
                                        .font_family(FONT_MONO)
                                        .text_color(status_color)
                                        .min_w_0()
                                        .truncate()
                                        .child(status_msg),
                                )
                            },
                        )
                        // Quick search ONLY when scoped target has > 10 models
                        .when(show_search, |panel| {
                            panel.child(
                                div()
                                    .id("composer-model-quick-search")
                                    .debug_selector(|| "composer-model-quick-search".to_string())
                                    .p(px(SPACE_2))
                                    .border_b_1()
                                    .border_color(t.grid_minor)
                                    .flex_shrink_0()
                                    .child(self.model_search_input.clone()),
                            )
                        })
                        // Scrollable model list
                        .child(
                            div()
                                .id("composer-model-popover-list")
                                .flex_1()
                                .min_h_0()
                                .max_h(px(264.0))
                                .overflow_y_scroll()
                                .track_scroll(&self.model_list_scroll)
                                .p(px(SPACE_1))
                                .flex()
                                .flex_col()
                                .gap(px(SPACE_HALF))
                                .when(!has_rows, |list| {
                                    let plane_desc = if is_plane_target {
                                        planes.iter().find(|p| p.id == target_plane_id)
                                    } else {
                                        None
                                    };
                                    let plane_needs_setup = plane_desc.is_some_and(|p| !p.available);
                                    let (plane_auth_req, model_local_only, model_installing) =
                                        self.bridge.read_with(cx, |b, _| {
                                            (
                                                plane_desc.is_some_and(|p| {
                                                    p.available && b.is_plane_auth_required(&p.id)
                                                }),
                                                b.local_only,
                                                plane_desc.is_some_and(|p| {
                                                    b.is_plane_installing(&p.id)
                                                }),
                                            )
                                        });
                                    let setup_cmds = plane_desc
                                        .and_then(|p| skarn_runtime::plane_setup_commands(p.kind));
                                    let copy_cmd = if plane_needs_setup {
                                        setup_cmds.map(|c| (c.install_cmd, "Copy install command", "Install command copied"))
                                    } else if plane_auth_req {
                                        setup_cmds.map(|c| (c.login_cmd, "Copy login command", "Login command copied"))
                                    } else {
                                        None
                                    };
                                    let setup_plane_id = target_plane_id.clone();
                                    let action_plane_id = target_plane_id.clone();

                                    list.child(
                                        div()
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_3))
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_2))
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_META))
                                                    .text_color(if plane_auth_req {
                                                        t.warn
                                                    } else {
                                                        t.ink_muted
                                                    })
                                                    .child(if !query.is_empty() {
                                                        "No matching models.".to_string()
                                                    } else if let Some(desc) = plane_desc {
                                                        if !desc.available || plane_auth_req {
                                                            plane_setup_detail(desc.kind, plane_auth_req)
                                                        } else {
                                                            empty_note.unwrap_or_else(|| {
                                                                "No models available.".to_string()
                                                            })
                                                        }
                                                    } else {
                                                        empty_note.unwrap_or_else(|| {
                                                            "No models available.".to_string()
                                                        })
                                                    }),
                                            )
                                            .when(is_plane_target && query.is_empty() && (plane_needs_setup || plane_auth_req), |col| {
                                                col.child(
                                                    div()
                                                        .w_full()
                                                        .min_w_0()
                                                        .flex()
                                                        .flex_wrap()
                                                        .items_center()
                                                        .gap(px(SPACE_1))
                                                        .when(!model_installing, |row| {
                                                            let is_install = plane_needs_setup;
                                                            let pid = action_plane_id.clone();
                                                            row.child(
                                                                div()
                                                                    .id("composer-model-primary-action-btn")
                                                                    .h(px(crate::theme::CONTROL_H_XS))
                                                                    .px(px(SPACE_2))
                                                                    .rounded(px(RADIUS_SM))
                                                                    .bg(if model_local_only {
                                                                        t.surface
                                                                    } else {
                                                                        t.pyrite
                                                                    })
                                                                    .text_size(px(TYPE_META))
                                                                    .font_weight(FontWeight::SEMIBOLD)
                                                                    .text_color(if model_local_only {
                                                                        t.ink_disabled
                                                                    } else {
                                                                        t.pyrite_ink
                                                                    })
                                                                    .when(!model_local_only, |b| {
                                                                        b.cursor_pointer()
                                                                            .hover(|s| s.opacity(0.9))
                                                                    })
                                                                    .when(model_local_only, |b| {
                                                                        b.opacity(0.6)
                                                                    })
                                                                    .tooltip(studio_tooltip(
                                                                        t,
                                                                        if model_local_only {
                                                                            "Disabled in Local-only privacy mode"
                                                                        } else if is_install {
                                                                            "One-click install into your configured folder"
                                                                        } else if plane_desc.is_some_and(|p| {
                                                                            p.kind == PlaneKind::AntigravityAcp
                                                                        }) {
                                                                            "Start sign-in flow in Settings"
                                                                        } else {
                                                                            "Open browser sign-in flow in Terminal"
                                                                        },
                                                                    ))
                                                                    .flex()
                                                                    .items_center()
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            if model_local_only {
                                                                                return;
                                                                            }
                                                                            let target = pid.clone();
                                                                            if is_install {
                                                                                this.bridge.update(
                                                                                    cx,
                                                                                    |b, cx| {
                                                                                        let dir = b
                                                                                            .plane_install_root()
                                                                                            .map(str::to_owned);
                                                                                        let _ = b.install_plane_cli_with_cx(
                                                                                            target, dir, cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                            } else {
                                                                                this.set_active_popover(
                                                                                    None,
                                                                                    cx.reduce_motion(),
                                                                                );
                                                                                this.bridge.update(
                                                                                    cx,
                                                                                    |b, cx| {
                                                                                        let _ = b.login_plane_cli_with_cx(
                                                                                            target, cx,
                                                                                        );
                                                                                    },
                                                                                );
                                                                            }
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child(if is_install {
                                                                        "Install"
                                                                    } else {
                                                                        "Sign in"
                                                                    }),
                                                            )
                                                        })
                                                        .when(model_installing, |row| {
                                                            row.child(
                                                                div()
                                                                    .h(px(crate::theme::CONTROL_H_XS))
                                                                    .px(px(SPACE_2))
                                                                    .flex()
                                                                    .items_center()
                                                                    .gap(px(SPACE_1))
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(TYPE_BADGE))
                                                                    .text_color(t.pyrite)
                                                                    .child(spinner_icon(
                                                                        "composer-model-install-spin",
                                                                        ICON_XS,
                                                                        t.pyrite,
                                                                        true,
                                                                        cx.reduce_motion(),
                                                                    ))
                                                                    .child("Installing…"),
                                                            )
                                                        })
                                                        .child(
                                                            div()
                                                                .id("composer-model-setup-plane-btn")
                                                                .debug_selector(|| {
                                                                    "composer-model-setup-plane-btn".to_string()
                                                                })
                                                                .h(px(crate::theme::CONTROL_H_XS))
                                                                .px(px(SPACE_2))
                                                                .rounded(px(RADIUS_SM))
                                                                .bg(t.surface)
                                                                .border_1()
                                                                .border_color(t.grid_minor)
                                                                .hover(|s| {
                                                                    s.bg(t.surface_hover)
                                                                        .border_color(t.grid_major)
                                                                })
                                                                .cursor_pointer()
                                                                .flex()
                                                                .items_center()
                                                                .text_size(px(TYPE_META))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(t.ink_primary)
                                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                                    cx.stop_propagation();
                                                                    this.set_active_popover(
                                                                        None,
                                                                        cx.reduce_motion(),
                                                                    );
                                                                    let pid = setup_plane_id.clone();
                                                                    this.bridge.update(cx, |b, cx| {
                                                                        b.open_settings_for_plane(pid, cx);
                                                                    });
                                                                    cx.notify();
                                                                }))
                                                                .child("Set up in Settings"),
                                                        )
                                                        .when_some(copy_cmd, |row, (cmd, btn_label, toast_msg)| {
                                                            let cmd_str = cmd.to_string();
                                                            row.child(
                                                                div()
                                                                    .id("composer-model-copy-cmd-btn")
                                                                    .h(px(crate::theme::CONTROL_H_XS))
                                                                    .px(px(SPACE_2))
                                                                    .rounded(px(RADIUS_SM))
                                                                    .bg(t.surface)
                                                                    .border_1()
                                                                    .border_color(t.grid_minor)
                                                                    .hover(|s| {
                                                                        s.bg(t.surface_hover)
                                                                            .border_color(t.grid_major)
                                                                    })
                                                                    .cursor_pointer()
                                                                    .flex()
                                                                    .items_center()
                                                                    .text_size(px(TYPE_META))
                                                                    .text_color(t.ink_secondary)
                                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                                        cx.stop_propagation();
                                                                        cx.write_to_clipboard(
                                                                            ClipboardItem::new_string(
                                                                                cmd_str.clone(),
                                                                            ),
                                                                        );
                                                                        this.bridge.update(cx, |b, cx| {
                                                                            b.push_toast(
                                                                                ToastTone::Ok,
                                                                                toast_msg,
                                                                                None,
                                                                                None,
                                                                                cx,
                                                                            );
                                                                        });
                                                                    }))
                                                                    .child(btn_label),
                                                            )
                                                        }),
                                                )
                                            })
                                            .when(!is_plane_target && query.is_empty(), |col| {
                                                col.child(
                                                    div()
                                                        .id("composer-model-open-settings-link")
                                                        .text_size(px(TYPE_META))
                                                        .text_color(t.pyrite)
                                                        .cursor_pointer()
                                                        .hover(|s| s.opacity(0.85))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            cx.stop_propagation();
                                                            this.set_active_popover(
                                                                None,
                                                                cx.reduce_motion(),
                                                            );
                                                            this.bridge.update(cx, |b, cx| {
                                                                b.open_settings(
                                                                    SettingsTab::Providers,
                                                                    cx,
                                                                );
                                                            });
                                                            cx.notify();
                                                        }))
                                                        .child("Open Settings →"),
                                                )
                                            }),
                                    )
                                })
                                .children(filtered.into_iter().map(|model| {
                                    let is_selected = active_plane.id == target_plane_id
                                        && active_id.as_deref().is_some_and(|aid| {
                                            model.id == aid
                                                || model
                                                    .effort_variants
                                                    .iter()
                                                    .any(|(_, slug)| slug == aid)
                                        });
                                    let effort_count_tag: Option<String> =
                                        if model.effort_variants.len() > 1 {
                                            Some(
                                                model
                                                    .effort_variants
                                                    .iter()
                                                    .map(|(e, _)| short_effort_label(e))
                                                    .collect::<Vec<_>>()
                                                    .join("/"),
                                            )
                                        } else {
                                            None
                                        };
                                    let model_id = model.id.clone();
                                    let plane_id = target_plane_id.clone();
                                    div()
                                        .id(SharedString::from(format!(
                                            "model-option-{}-{}",
                                            plane_id.as_str(),
                                            model.id
                                        )))
                                        .w_full()
                                        .min_h(px(29.0))
                                        .px(px(SPACE_2))
                                        .py(px(SPACE_1))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            gpui::rgba(0x0000_0000)
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .text_size(px(TYPE_UI))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let chosen_plane = plane_id.clone();
                                            let chosen_model = model_id.clone();
                                            let _ = this.bridge.update(cx, |b, cx| {
                                                b.select_plane_and_model(
                                                    chosen_plane,
                                                    chosen_model,
                                                    cx,
                                                )
                                            });
                                            this.model_search_query.clear();
                                            this.model_search_input
                                                .update(cx, |inp, cx| inp.set_value("", cx));
                                            this.set_active_popover(None, cx.reduce_motion());
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .min_w_0()
                                                .flex_1()
                                                .child(render_brand_icon(
                                                    model.builder_brand,
                                                    15.0,
                                                    is_dark,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(if is_selected {
                                                            t.ink_bright
                                                        } else {
                                                            t.ink_primary
                                                        })
                                                        .child(model.display_name),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .flex_shrink_0()
                                                .when_some(effort_count_tag.or_else(|| model.tier_tag.map(str::to_owned)), |r, tag| {
                                                    r.child(
                                                        div()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .child(tag),
                                                    )
                                                })
                                                .when(is_selected, |row| {
                                                    row.child(icon(
                                                        StudioIcon::Check,
                                                        ICON_SM,
                                                        t.pyrite,
                                                    ))
                                                }),
                                        )
                                })),
                        )
                        // Live plane effort-tier bar when the selected model groups multiple
                        // CLI effort slugs (e.g. `low` / `medium` / `high` / `xhigh`).
                        .when(
                            target_matches_active && active_plane_effort_variants.len() > 1,
                            |panel| {
                                let eff_plane_id = target_plane_id.clone();
                                panel
                                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                                    .child(
                                        div()
                                            .id("composer-model-live-effort-bar")
                                            .debug_selector(|| {
                                                "composer-model-live-effort-bar".to_string()
                                            })
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_2))
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_1))
                                            .child(
                                                div()
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.ink_muted)
                                                    .child("Thinking Effort"),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .children(
                                                        active_plane_effort_variants
                                                            .iter()
                                                            .enumerate()
                                                            .map(|(idx, (eff, slug))| {
                                                                let is_cur = active_id.as_deref()
                                                                    == Some(slug.as_str());
                                                                let target_pid =
                                                                    eff_plane_id.clone();
                                                                let target_slug = slug.clone();
                                                                div()
                                                                    .id((
                                                                        "composer-live-effort-pill",
                                                                        idx,
                                                                    ))
                                                                    .h(px(crate::theme::CONTROL_H_XS))
                                                                    .px(px(SPACE_2))
                                                                    .rounded(px(RADIUS_SM))
                                                                    .bg(if is_cur {
                                                                        t.pyrite
                                                                    } else {
                                                                        t.surface
                                                                    })
                                                                    .border_1()
                                                                    .border_color(if is_cur {
                                                                        t.pyrite
                                                                    } else {
                                                                        t.grid_minor
                                                                    })
                                                                    .hover(|s| {
                                                                        if is_cur {
                                                                            s
                                                                        } else {
                                                                            s.bg(t.surface_hover)
                                                                                .border_color(
                                                                                    t.grid_major,
                                                                                )
                                                                        }
                                                                    })
                                                                    .cursor_pointer()
                                                                    .flex()
                                                                    .items_center()
                                                                    .font_family(FONT_MONO)
                                                                    .text_size(px(TYPE_BADGE))
                                                                    .font_weight(if is_cur {
                                                                        FontWeight::SEMIBOLD
                                                                    } else {
                                                                        FontWeight::NORMAL
                                                                    })
                                                                    .text_color(if is_cur {
                                                                        t.pyrite_ink
                                                                    } else {
                                                                        t.ink_secondary
                                                                    })
                                                                    .on_click(cx.listener(
                                                                        move |this, _, _, cx| {
                                                                            cx.stop_propagation();
                                                                            let pid =
                                                                                target_pid.clone();
                                                                            let model_slug =
                                                                                target_slug.clone();
                                                                            let _ = this
                                                                                .bridge
                                                                                .update(
                                                                                    cx,
                                                                                    |b, cx| {
                                                                                        b.select_plane_and_model(
                                                                                            pid,
                                                                                            model_slug,
                                                                                            cx,
                                                                                        )
                                                                                    },
                                                                                );
                                                                            cx.notify();
                                                                        },
                                                                    ))
                                                                    .child(short_effort_label(eff))
                                                            }),
                                                    ),
                                            ),
                                    )
                            },
                        )
                        // Inline Thinking Effort bar at bottom of Level 2 — strictly scoped to
                        // the active plane/provider so browsing another provider never mutates it.
                        .when(
                            target_matches_active
                                && active_plane_effort_variants.len() <= 1
                                && !reasoning_options.is_empty(),
                            |panel| {
                                panel
                                    .child(div().h(px(1.0)).mx(px(SPACE_2)).bg(t.grid_minor))
                                    .child(
                                        div()
                                            .id("composer-model-effort-bar")
                                            .debug_selector(|| {
                                                "composer-model-effort-bar".to_string()
                                            })
                                            .px(px(SPACE_2))
                                            .py(px(SPACE_2))
                                            .flex()
                                            .flex_col()
                                            .gap(px(SPACE_1))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .text_color(t.ink_muted)
                                                    .child("Thinking Effort"),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .children(reasoning_options.iter().map(
                                                        |opt| {
                                                            let selected = active_effort
                                                                .as_deref()
                                                                .is_some_and(|e| {
                                                                    e.eq_ignore_ascii_case(&opt.id)
                                                                });
                                                            let opt_id = opt.id.clone();
                                                            let label =
                                                                effort_display_label(&opt.label);
                                                            div()
                                                        .id(SharedString::from(format!(
                                                            "effort-opt-{}",
                                                            opt.id
                                                        )))
                                                        .h(px(22.0))
                                                        .px(px(SPACE_2))
                                                        .rounded(px(RADIUS_SM))
                                                        .bg(if selected {
                                                            t.surface_active
                                                        } else {
                                                            t.surface
                                                        })
                                                        .border_1()
                                                        .border_color(if selected {
                                                            t.pyrite
                                                        } else {
                                                            t.grid_minor
                                                        })
                                                        .hover(|s| s.bg(t.surface_hover))
                                                        .cursor_pointer()
                                                        .flex()
                                                        .items_center()
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(if selected {
                                                            t.ink_bright
                                                        } else {
                                                            t.ink_secondary
                                                        })
                                                        .on_click(cx.listener(
                                                            move |this, _, _, cx| {
                                                                cx.stop_propagation();
                                                                let chosen = opt_id.clone();
                                                                this.bridge.update(cx, |b, cx| {
                                                                    b.set_reasoning_effort(
                                                                        Some(chosen),
                                                                        cx,
                                                                    );
                                                                });
                                                                cx.notify();
                                                            },
                                                        ))
                                                        .child(label)
                                                        },
                                                    )),
                                            ),
                                    )
                            },
                        )
                });

                el.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::BottomLeft)
                                .offset(point(px(0.0), px(-6.0)))
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .id("composer-model-popover")
                                        .debug_selector(|| "composer-model-popover".to_string())
                                        .flex()
                                        .flex_row()
                                        .when(flip_left, |row| row.flex_row_reverse())
                                        .items_start()
                                        .gap(px(FLYOUT_GAP_PX))
                                        .when(show_level1, |row| row.child(level1_panel))
                                        .when(show_level2, |row| {
                                            row.when_some(level2_panel, |r, p| r.child(p))
                                        }),
                                ),
                        )
                        .priority(30),
                    ),
                )
            })
    }

    fn render_recovery_bar(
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

    fn render_context_indicator(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let open = self.active_popover == Some(ActivePopover::Context);
        let (metrics, model_label) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_context_metrics(),
                b.active_model_ref()
                    .map(|m| m.display_name.clone())
                    .or_else(|| b.effective_model_id()),
            )
        });
        let tone_color = match metrics.tone {
            ContextTone::Neutral => t.ink_secondary,
            ContextTone::Warn => t.warn,
            ContextTone::Danger => t.err,
        };
        let window_denom = metrics.context_window.max(1) as f32;
        let fill_pct = if metrics.context_window > 0 {
            ((metrics.used_tokens as f32) / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let can_compact = metrics.can_compact;

        let indicator_color = if metrics.tone == ContextTone::Neutral {
            t.pyrite
        } else {
            tone_color
        };

        let header_readout = if metrics.used_tokens == 0 && metrics.context_window == 0 {
            "No tokens used yet".to_string()
        } else {
            metrics.header_summary.clone()
        };

        let has_overhead = metrics.system_and_rules_tokens > 0 || metrics.tools_tokens > 0;
        let seg_sys_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.system_and_rules_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_tools_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.tools_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_msgs_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.messages_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let seg_att_ratio = if metrics.context_window > 0 && metrics.used_tokens > 0 {
            (metrics.attachments_tokens as f32 / window_denom).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let sys_rules_label = if metrics.system_and_rules_tokens > 0 || has_overhead {
            "System & rules (~est.)"
        } else {
            "System & rules"
        };
        let sys_rules_val = if metrics.system_and_rules_tokens > 0 {
            format_compact_tokens(metrics.system_and_rules_tokens)
        } else {
            "—".to_string()
        };
        let tools_label = if metrics.tools_tokens > 0 || has_overhead {
            "Tools & MCP (~est.)"
        } else {
            "Tools & MCP"
        };
        let tools_val = if metrics.tools_tokens > 0 {
            format_compact_tokens(metrics.tools_tokens)
        } else {
            "—".to_string()
        };
        let conversation_label = if metrics.is_estimated && metrics.messages_tokens > 0 {
            "Conversation (~est.)"
        } else {
            "Conversation"
        };
        let remaining_val = if metrics.context_window > 0 {
            format_compact_tokens(metrics.free_space_tokens)
        } else {
            "—".to_string()
        };

        let context_pill_sink = self.context_pill_bounds.clone();
        let context_pill_out_check = self.context_pill_bounds.clone();

        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-context-root")
            .relative()
            .h(px(CONTROL_H_MD))
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-context-trigger")
                    .debug_selector(|| "composer-context-trigger".to_string())
                    .relative()
                    .h(px(CONTROL_H_MD))
                    .px(px(if self.compact { 4.0 } else { 8.0 }))
                    .rounded(px(RADIUS_SM))
                    .bg(if open { t.surface_3 } else { t.surface })
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(SPACE_1))
                    .on_click(cx.listener(|this, _, window, cx| {
                        let reduce = cx.reduce_motion();
                        let next = if this.active_popover == Some(ActivePopover::Context) {
                            None
                        } else {
                            window.focus(&this.focus_handle, cx);
                            Some(ActivePopover::Context)
                        };
                        this.set_active_popover(next, reduce);
                        cx.notify();
                    }))
                    .child(
                        gpui::canvas(
                            move |b, _, _| {
                                context_pill_sink.set(Some(b));
                                #[cfg(test)]
                                {
                                    bounds_sink.borrow_mut().context = Some(b);
                                }
                            },
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .inset_0()
                        .size_full(),
                    )
                    // Compact 12px mineral ring gauge (tokenized pill radius)
                    .child(
                        div()
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(RADIUS_PILL))
                            .border_2()
                            .border_color(if metrics.used_tokens > 0 {
                                indicator_color
                            } else {
                                t.grid_major
                            })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(fill_pct > 0.15, |ring| {
                                let core_sz = (2.0 + fill_pct * 4.0).clamp(2.0, 6.0);
                                ring.child(
                                    div()
                                        .w(px(core_sz))
                                        .h(px(core_sz))
                                        .rounded(px(RADIUS_PILL))
                                        .bg(indicator_color),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_META))
                            .text_color(if metrics.used_tokens == 0 {
                                t.ink_muted
                            } else {
                                tone_color
                            })
                            .child(if metrics.used_tokens == 0 {
                                "—".to_string()
                            } else if metrics.context_window == 0 {
                                format_compact_tokens(metrics.used_tokens)
                            } else {
                                format!("{}%", metrics.percent_rounded)
                            }),
                    ),
            )
            .when(open, |el| {
                let body = div()
                    .id("composer-context-popover-body")
                    .debug_selector(|| "composer-context-popover".to_string())
                    .w_full()
                    .p(px(SPACE_1))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_3))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down_out(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        if context_pill_out_check
                            .get()
                            .is_some_and(|b| b.contains(&ev.position))
                        {
                            return;
                        }
                        this.set_active_popover(None, cx.reduce_motion());
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(SPACE_2))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_size(px(TYPE_UI))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.ink_bright)
                                            .child("Context budget"),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .font_family(FONT_MONO)
                                            .font_features(tabular_nums())
                                            .text_size(px(TYPE_META))
                                            .text_color(if metrics.used_tokens == 0 {
                                                t.ink_muted
                                            } else {
                                                tone_color
                                            })
                                            .child(header_readout),
                                    ),
                            )
                            .when_some(model_label, |hdr, label| {
                                hdr.child(
                                    div()
                                        .truncate()
                                        .text_size(px(TYPE_META))
                                        .text_color(t.ink_muted)
                                        .child(label),
                                )
                            }),
                    )
                    // Thin matte segmented proportional usage bar
                    .child(
                        div()
                            .w_full()
                            .h(px(6.0))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .overflow_hidden()
                            .flex()
                            .when(seg_sys_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_sys_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.info),
                                )
                            })
                            .when(seg_tools_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_tools_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.ink_secondary),
                                )
                            })
                            .when(seg_msgs_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_msgs_ratio))
                                        .min_w(px(2.0))
                                        .bg(indicator_color),
                                )
                            })
                            .when(seg_att_ratio > 0.0, |bar| {
                                bar.child(
                                    div()
                                        .h_full()
                                        .w(relative(seg_att_ratio))
                                        .min_w(px(2.0))
                                        .bg(t.ok),
                                )
                            }),
                    )
                    // Honest tabular breakdown rows
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .child(self.breakdown_row(sys_rules_label, sys_rules_val, t.info, cx))
                            .child(self.breakdown_row(tools_label, tools_val, t.ink_secondary, cx))
                            .child(self.breakdown_row(
                                conversation_label,
                                format_compact_tokens(metrics.messages_tokens),
                                indicator_color,
                                cx,
                            ))
                            .when(metrics.attachments_tokens > 0, |rows| {
                                let att_label = if metrics.is_estimated {
                                    "Attachments (~est.)"
                                } else {
                                    "Attachments"
                                };
                                rows.child(self.breakdown_row(
                                    att_label,
                                    format_compact_tokens(metrics.attachments_tokens),
                                    t.ok,
                                    cx,
                                ))
                            })
                            .child(self.breakdown_row(
                                "Remaining",
                                remaining_val,
                                t.grid_intersect,
                                cx,
                            ))
                            .when(metrics.subagent_count > 0, |rows| {
                                rows.child(
                                    div()
                                        .mt(px(SPACE_1))
                                        .pt(px(SPACE_2))
                                        .border_t_1()
                                        .border_color(t.grid_minor)
                                        .flex()
                                        .flex_col()
                                        .gap(px(SPACE_1))
                                        .child(self.breakdown_row(
                                            "Main thread",
                                            format_compact_tokens(metrics.main_thread_tokens),
                                            indicator_color,
                                            cx,
                                        ))
                                        .child(self.breakdown_row(
                                            &format!(
                                                "Subagents ({}) offloaded",
                                                metrics.subagent_count
                                            ),
                                            format_compact_tokens(
                                                metrics.subagent_offloaded_tokens,
                                            ),
                                            t.info,
                                            cx,
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .pt(px(SPACE_2))
                            .border_t_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                mono_metric(TYPE_META, t.ink_muted)
                                    .min_w_0()
                                    .flex_1()
                                    .child(if metrics.context_window > 0 {
                                        format!("Auto-compacts at {}%", metrics.threshold_pct)
                                    } else {
                                        "Context ceiling unknown".to_string()
                                    }),
                            )
                            .child(
                                div()
                                    .id("context-compact-btn")
                                    .h(px(26.0))
                                    .px(px(SPACE_3))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if can_compact { t.surface_3 } else { t.surface })
                                    .border_1()
                                    .border_color(if can_compact {
                                        t.grid_major
                                    } else {
                                        t.grid_minor
                                    })
                                    .when(can_compact, |btn| {
                                        btn.hover(|s| s.bg(t.surface_hover))
                                            .cursor_pointer()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.compact_active_context(cx);
                                                });
                                                this.set_active_popover(None, cx.reduce_motion());
                                                cx.notify();
                                            }))
                                    })
                                    .flex()
                                    .items_center()
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if can_compact {
                                        t.ink_bright
                                    } else {
                                        t.ink_disabled
                                    })
                                    .child("Compact context"),
                            ),
                    )
                    .into_any_element();

                el.child(div().absolute().top_0().right_0().mt(px(-6.0)).child(
                    StudioPopover::render(
                        "composer-context-popover",
                        t,
                        Anchor::BottomRight,
                        304.0,
                        cx.reduce_motion(),
                        body,
                    ),
                ))
            })
    }

    fn breakdown_row(
        &self,
        label: &str,
        value: String,
        swatch: gpui::Rgba,
        cx: &App,
    ) -> impl IntoElement {
        let t = self.theme(cx);
        div()
            .flex()
            .items_center()
            .justify_between()
            .text_size(px(TYPE_META))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .text_color(t.ink_secondary)
                    .child(div().w(px(7.0)).h(px(7.0)).rounded(px(RADIUS_1)).bg(swatch))
                    .child(label.to_string()),
            )
            .child(
                div()
                    .font_family(FONT_MONO)
                    .font_features(tabular_nums())
                    .text_color(t.ink_primary)
                    .child(value),
            )
    }

    fn render_queued_prompts_strip(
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

    fn render_edit_pill(&self, t: StudioTheme, cx: &mut Context<Self>) -> Option<gpui::AnyElement> {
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

    fn render_reply_pill(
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

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Composer);
        if self.pending_edit_input_sync {
            self.pending_edit_input_sync = false;
            window.notify_text_input_changed(&self.focus_handle);
        }
        if self.bridge.read(cx).pending_composer_focus {
            self.bridge.update(cx, |b, _| {
                b.pending_composer_focus = false;
            });
            window.focus(&self.focus_handle, cx);
        }
        let t = self.theme(cx);
        let reduce_motion = cx.reduce_motion();
        let is_focused = self.focus_handle.is_focused(window);
        let (
            is_running,
            can_steer,
            active_sid,
            has_text,
            vision_supported,
            work_mode,
            steering_notes,
            queued_prompts,
            queue_paused,
            telemetry,
        ) = self.bridge.read_with(cx, |b, _| {
            (
                b.is_active_turn_running(),
                b.can_steer_active_turn(),
                b.active_session_id.clone(),
                !self.content.trim().is_empty(),
                b.active_model_supports_vision(),
                b.work_mode,
                b.active_steering_notes().to_vec(),
                b.active_queued_prompts().to_vec(),
                b.is_active_queue_paused(),
                b.frame_telemetry.clone(),
            )
        });
        // Drive critically damped SNAPPY popover spring strictly while unsettled (0 idle draws at rest).
        let popover_anim_active = if reduce_motion || self.active_popover.is_none() {
            self.popover_spring.snap_to(1.0);
            self.popover_motion_clock.reset();
            false
        } else {
            let dt = self.popover_motion_clock.tick(cx.background_executor());
            if dt > 0.0 {
                self.popover_spring.step_dt(dt)
            } else {
                !self.popover_spring.is_settled()
            }
        };
        telemetry.set_composer_active(usize::from(popover_anim_active));
        if popover_anim_active {
            window.request_animation_frame();
        } else {
            self.popover_motion_clock.reset();
        }
        let is_editing = self.bridge.read(cx).active_edit_target().is_some();
        let grounding_strip = self.render_workspace_grounding_strip(t, cx);
        let recovery_bar = self.render_recovery_bar(t, cx);
        let edit_pill = self.render_edit_pill(t, cx);
        let reply_pill = self.render_reply_pill(t, cx);
        let queued_prompts_strip = active_sid.and_then(|sid| {
            self.render_queued_prompts_strip(t, sid, queued_prompts, queue_paused, can_steer, cx)
        });
        let has_images = !self.pending_images.is_empty();
        let has_files = !self.pending_files.is_empty();
        let has_snippets = !self.pending_snippets.is_empty();
        let vision_blocked = has_images && !vision_supported;
        let can_send = (has_text || has_images || has_files || has_snippets) && !vision_blocked;
        let dynamic_placeholder: SharedString = if is_running {
            if can_steer {
                "Steer now (Enter) or queue follow-up (Ctrl+Enter)…".into()
            } else {
                "Queue follow-up prompt (Enter)… (Esc stops)".into()
            }
        } else if work_mode == ComposerWorkMode::Plan {
            if self.compact {
                "Describe goal to plan… (Shift+Tab Build)".into()
            } else {
                "Describe what to plan… read-only exploration (Shift+Tab for Build)".into()
            }
        } else {
            self.placeholder.clone()
        };
        let model_picker = self.render_model_picker(window, cx);
        let context_indicator = self.render_context_indicator(cx);
        let permission_mode_picker = self.render_permission_mode_picker(t, cx);
        let mention_popover = self.render_mention_popover(t, cx);
        let slash_popover = self.render_slash_popover(t, cx);
        let pending_image_tray = self.render_pending_image_tray(t, cx);
        let pending_file_tray = self.render_pending_file_tray(t, cx);
        let pending_snippet_tray = self.render_pending_snippet_tray(t, cx);

        let menu_el = self.context_menu.clone();
        #[cfg(test)]
        let card_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let input_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let row_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let attach_bounds_sink = self.last_footer_bounds.clone();
        #[cfg(test)]
        let send_bounds_sink = self.last_footer_bounds.clone();

        let outer_px = if self.compact { 10.0 } else { 24.0 };
        let outer_pb = if self.compact { 10.0 } else { 16.0 };
        let card_pad = if self.compact { 8.0 } else { 10.0 };

        div()
            .id("composer-root")
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .bg(t.ground)
            .px(px(outer_px))
            .pb(px(outer_pb))
            .pt(px(SPACE_2))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(SPACE_2))
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .when(vision_blocked, |el| {
                el.child(
                    div().w_full().max_w(px(820.0)).child(StudioCallout::render(
                        t,
                        CalloutTone::Warn,
                        "Selected model does not support images — switch to a vision model or remove attachments",
                        None,
                        None,
                    )),
                )
            })
            .child(
                div()
                    .id("composer-card")
                    .debug_selector(|| "composer-card".to_string())
                    .w_full()
                    .min_w_0()
                    .max_w(px(820.0))
                    .overflow_hidden()
                    .rounded(px(RADIUS_MD))
                    .bg(t.elevated)
                    .border_1()
                    .border_color(if self.is_drag_over || is_focused {
                        t.pyrite
                    } else {
                        t.grid_major
                    })
                    .drag_over::<ExternalPaths>(move |style, _, _, _| {
                        style.border_color(t.pyrite)
                    })
                    .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                        this.is_drag_over = false;
                        this.attach_paths(paths.0.to_vec(), cx);
                    }))
                    .p(px(card_pad))
                    .flex()
                    .flex_col()
                    .child(grounding_strip)
                    .gap(px(SPACE_2))
                    .relative()
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        card_bounds_sink.borrow_mut().card = Some(b);
                                    },
                                    |_, _, _, _| {},
                                )
                                .absolute()
                                .inset_0()
                                .size_full(),
                            )
                        }
                        #[cfg(not(test))]
                        {
                            el
                        }
                    })
                    .when_some(mention_popover, |el, pop| el.child(pop))
                    .when_some(slash_popover, |el, pop| el.child(pop))
                    .when_some(pending_image_tray, |el, tray| el.child(tray))
                    .when_some(pending_file_tray, |el, tray| el.child(tray))
                    .when_some(pending_snippet_tray, |el, tray| el.child(tray))
                    // Quiet grounding strip: Build / Plan mode toggle + queued steering chips
                    .child(
                        div()
                            .id("composer-mode-steering-strip")
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(px(SPACE_2))
                            .child(
                                div()
                                    .min_w_0()
                                    .max_w_full()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .id("composer-work-mode-pill")
                                            .h(px(20.0))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .bg(if work_mode == ComposerWorkMode::Plan {
                                                t.tint_accent
                                            } else {
                                                t.surface
                                            })
                                            .border_1()
                                            .border_color(if work_mode == ComposerWorkMode::Plan {
                                                t.pyrite
                                            } else {
                                                t.grid_minor
                                            })
                                            .hover(|s| s.border_color(t.grid_major))
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.bridge
                                                    .update(cx, |b, cx| b.toggle_work_mode(cx));
                                            }))
                                            .child(icon(
                                                if work_mode == ComposerWorkMode::Plan {
                                                    StudioIcon::Shield
                                                } else {
                                                    StudioIcon::Code
                                                },
                                                ICON_XS,
                                                if work_mode == ComposerWorkMode::Plan {
                                                    t.pyrite
                                                } else {
                                                    t.ink_muted
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(
                                                        if work_mode == ComposerWorkMode::Plan {
                                                            t.pyrite
                                                        } else {
                                                            t.ink_secondary
                                                        },
                                                    )
                                                    .child(work_mode.label()),
                                            ),
                                    )
                                    .child(permission_mode_picker)
                                    .when(!self.compact, |row| {
                                        row.child(
                                            div()
                                                .font_family(FONT_MONO)
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .child(if work_mode == ComposerWorkMode::Plan {
                                                    "Plan (read-only) · Shift+Tab Build"
                                                } else {
                                                    "Read/write per permission · Shift+Tab Plan"
                                                }),
                                        )
                                    }),
                            )
                            .when(is_running, |strip| {
                                strip.child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(TYPE_BADGE))
                                        .text_color(t.pyrite)
                                        .child(if can_steer {
                                            "Enter steer · Ctrl+Enter queue · Esc stop"
                                        } else {
                                            "Enter queue · Esc stop"
                                        }),
                                )
                            }),
                    )
                    // Mid-flight queued steering note chips
                    .when(!steering_notes.is_empty(), |card| {
                        card.child(
                            div()
                                .id("composer-steering-chips")
                                .w_full()
                                .flex()
                                .flex_wrap()
                                .gap(px(SPACE_1))
                                .children(steering_notes.into_iter().enumerate().map(
                                    |(idx, note)| {
                                        let note_id = note.id.clone();
                                        let has_reply = note.has_reply();
                                        div()
                                            .id(("steering-chip", idx))
                                            .max_w_full()
                                            .min_w_0()
                                            .h(px(CONTROL_H_XS))
                                            .pl(px(SPACE_2))
                                            .pr(px(SPACE_1))
                                            .rounded(px(RADIUS_2))
                                            .bg(t.tint_accent)
                                            .border_1()
                                            .border_color(t.pyrite.alpha(0.55))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(TYPE_BADGE))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.pyrite)
                                                    .child("STEER"),
                                            )
                                            .when(has_reply, |chip| {
                                                chip.child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_HALF))
                                                        .child(icon(
                                                            StudioIcon::Undo,
                                                            ICON_XS,
                                                            t.pyrite,
                                                        ))
                                                        .child(
                                                            mono_label(TYPE_BADGE, t.pyrite)
                                                                .child("Reply"),
                                                        ),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .min_w_0()
                                                    .flex_1()
                                                    .max_w(px(260.0))
                                                    .truncate()
                                                    .text_size(px(TYPE_META))
                                                    .text_color(t.ink_primary)
                                                    .child(note.text),
                                            )
                                            .child(
                                                div()
                                                    .id(("steering-chip-cancel", idx))
                                                    .w(px(20.0))
                                                    .h(px(20.0))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_2))
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        "Remove queued steering note",
                                                    ))
                                                    .hover(|s| s.bg(t.err_well))
                                                    .active(|s| s.bg(t.tint_err))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        this.bridge.update(cx, |b, cx| {
                                                            b.cancel_steering_note(&note_id, cx);
                                                        });
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Close,
                                                        ICON_XS,
                                                        t.ink_secondary,
                                                    )),
                                            )
                                    },
                                )),
                        )
                    })
                    .when_some(queued_prompts_strip, |card, strip| card.child(strip))
                    .when_some(recovery_bar, |card, bar| card.child(bar))
                    .when_some(edit_pill, |card, pill| card.child(pill))
                    .when_some(reply_pill, |card, pill| card.child(pill))
                    // Multi-line input trough (auto-grow 44px..=180px, wheel-scrollable, clipped)
                    .child(
                        div()
                            .id("composer-input-area")
                            .relative()
                            .key_context("Composer")
                            .track_focus(&self.focus_handle)
                            .cursor(CursorStyle::IBeam)
                            .on_action(cx.listener(Self::send_prompt))
                            .on_action(cx.listener(Self::queue_prompt))
                            .on_action(cx.listener(Self::accept_completion))
                            .on_action(cx.listener(Self::toggle_work_mode))
                            .on_action(cx.listener(Self::insert_newline))
                            .on_action(cx.listener(Self::cancel_turn))
                            .on_action(cx.listener(Self::backspace))
                            .on_action(cx.listener(Self::delete))
                            .on_action(cx.listener(Self::left))
                            .on_action(cx.listener(Self::right))
                            .on_action(cx.listener(Self::up))
                            .on_action(cx.listener(Self::down))
                            .on_action(cx.listener(Self::select_left))
                            .on_action(cx.listener(Self::select_right))
                            .on_action(cx.listener(Self::select_all))
                            .on_action(cx.listener(Self::home))
                            .on_action(cx.listener(Self::end))
                            .on_action(cx.listener(Self::paste))
                            .on_action(cx.listener(Self::paste_raw))
                            .on_action(cx.listener(Self::undo))
                            .on_action(cx.listener(Self::copy))
                            .on_action(cx.listener(Self::cut))
                            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
                            .on_mouse_down(
                                MouseButton::Right,
                                cx.listener(Self::open_context_menu),
                            )
                            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
                            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
                            .on_mouse_move(cx.listener(Self::on_mouse_move))
                            .on_scroll(cx.listener(Self::on_scroll_wheel))
                            .w_full()
                            .min_w_0()
                            .min_h(px(COMPOSER_MIN_INPUT_HEIGHT_PX))
                            .max_h(px(COMPOSER_MAX_INPUT_HEIGHT_PX))
                            .overflow_hidden()
                            .px(px(SPACE_2))
                            .py(px(SPACE_2))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .text_size(px(TYPE_BODY))
                            .line_height(lh_ui(TYPE_BODY))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                input_bounds_sink.borrow_mut().input_area = Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                                }
                                #[cfg(not(test))]
                                {
                                    el
                                }
                            })
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(ComposerTextElement {
                                        composer: cx.entity().clone(),
                                        placeholder: dynamic_placeholder,
                                    }),
                            ),
                    )
                    .when_some(menu_el, |card, menu| card.child(menu))
                    // Strict non-overlapping single-row footer bar
                    .child(
                        div()
                            .id("composer-footer-row")
                            .relative()
                            .w_full()
                            .min_w_0()
                            .min_h(px(30.0))
                            .flex()
                            .flex_row()
                            .when(self.compact, |el| el.flex_wrap())
                            .when(!self.compact, |el| el.flex_nowrap())
                            .items_center()
                            .justify_between()
                            .gap(px(if self.compact { 4.0 } else { 6.0 }))
                            .when(cfg!(test), |el| {
                                #[cfg(test)]
                                {
                                    el.child(
                                        gpui::canvas(
                                            move |b, _, _| {
                                                row_bounds_sink.borrow_mut().row = Some(b);
                                            },
                                            |_, _, _, _| {},
                                        )
                                        .absolute()
                                        .inset_0()
                                        .size_full(),
                                    )
                                }
                                #[cfg(not(test))]
                                {
                                    el
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_row()
                                    .when(self.compact, |el| el.flex_wrap())
                                    .when(!self.compact, |el| el.flex_nowrap())
                                    .items_center()
                                    .gap(px(if self.compact { 4.0 } else { 6.0 }))
                                    .flex_1()
                                    .min_w_0()
                                    .child(model_picker)
                                    .child(context_indicator),
                            )
                            .child(
                                div()
                                    .id("composer-attach-image-btn")
                                    .relative()
                                    .w(px(28.0))
                                    .h(px(28.0))
                                    .flex_shrink_0()
                                    .rounded(px(RADIUS_SM))
                                    .tooltip(studio_tooltip(t, "Attach files or images (or paste Ctrl+V)"))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.open_image_picker(cx);
                                    }))
                                    .when(cfg!(test), |el| {
                                        #[cfg(test)]
                                        {
                                            let s = attach_bounds_sink.clone();
                                            el.child(
                                                gpui::canvas(
                                                    move |b, _, _| {
                                                        s.borrow_mut().attach = Some(b);
                                                    },
                                                    |_, _, _, _| {},
                                                )
                                                .absolute()
                                                .inset_0()
                                                .size_full(),
                                            )
                                        }
                                        #[cfg(not(test))]
                                        {
                                            el
                                        }
                                    })
                                    .child(icon(
                                        StudioIcon::Image,
                                        ICON_MD,
                                        if has_images || has_files {
                                            t.pyrite
                                        } else {
                                            t.ink_secondary
                                        },
                                    )),
                            )
                            .when(is_running, |row| {
                                row.child(
                                    div()
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(px(SPACE_1))
                                        .when(can_send, |grp| {
                                            grp.child(
                                                div()
                                                    .id("composer-queue-btn")
                                                    .debug_selector(|| {
                                                        "composer-queue-btn".to_string()
                                                    })
                                                    .h(px(CONTROL_H_MD))
                                                    .px(px(if self.compact {
                                                        SPACE_1
                                                    } else {
                                                        SPACE_2
                                                    }))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(t.surface)
                                                    .border_1()
                                                    .border_color(t.grid_major)
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        if can_steer {
                                                            "Queue follow-up (Ctrl+Enter)"
                                                        } else {
                                                            "Queue follow-up (Enter)"
                                                        },
                                                    ))
                                                    .hover(|s| s.bg(t.surface_hover))
                                                    .active(|s| s.bg(t.surface_active))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(SPACE_1))
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.enqueue_current_prompt(window, cx);
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Plus,
                                                        ICON_XS,
                                                        t.ink_primary,
                                                    ))
                                                    .when(!self.compact, |btn| {
                                                        btn.child(
                                                            div()
                                                                .text_size(px(TYPE_META))
                                                                .font_weight(FontWeight::MEDIUM)
                                                                .text_color(t.ink_primary)
                                                                .child("Queue"),
                                                        )
                                                    }),
                                            )
                                        })
                                        .when(can_send && can_steer, |grp| {
                                            grp.child(
                                                div()
                                                    .id("composer-steer-btn")
                                                    .debug_selector(|| {
                                                        "composer-steer-btn".to_string()
                                                    })
                                                    .w(px(CONTROL_H_MD))
                                                    .h(px(CONTROL_H_MD))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(t.pyrite)
                                                    .border_1()
                                                    .border_color(t.pyrite)
                                                    .tooltip(studio_tooltip(
                                                        t,
                                                        "Steer active turn (Enter)",
                                                    ))
                                                    .hover(|s| s.opacity(0.92))
                                                    .active(|s| s.opacity(0.82))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit_current_prompt(window, cx);
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Send,
                                                        ICON_SM,
                                                        t.pyrite_ink,
                                                    )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("composer-stop-btn")
                                                .relative()
                                                .w(px(CONTROL_H_MD))
                                                .h(px(CONTROL_H_MD))
                                                .flex_shrink_0()
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err)
                                                .tooltip(studio_tooltip(t, "Stop turn (Esc)"))
                                                .hover(|s| s.opacity(0.9))
                                                .active(|s| s.opacity(0.8))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge
                                                        .update(cx, |b, cx| b.stop_active_turn(cx));
                                                }))
                                                .when(cfg!(test), |el| {
                                                    #[cfg(test)]
                                                    {
                                                        let s = send_bounds_sink.clone();
                                                        el.child(
                                                            gpui::canvas(
                                                                move |b, _, _| {
                                                                    s.borrow_mut().send = Some(b);
                                                                },
                                                                |_, _, _, _| {},
                                                            )
                                                            .absolute()
                                                            .inset_0()
                                                            .size_full(),
                                                        )
                                                    }
                                                    #[cfg(not(test))]
                                                    {
                                                        el
                                                    }
                                                })
                                                .child(icon(StudioIcon::Stop, ICON_SM, t.err)),
                                        ),
                                )
                            })
                            .when(!is_running, |row| {
                                row.child(
                                    div()
                                        .id("composer-send-btn")
                                        .relative()
                                        .h(px(28.0))
                                        .when(is_editing && !self.compact, |btn| {
                                            btn.px(px(SPACE_2))
                                        })
                                        .when(!(is_editing && !self.compact), |btn| {
                                            btn.w(px(28.0))
                                        })
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_SM))
                                        .bg(if can_send { t.pyrite } else { t.surface_3 })
                                        .border_1()
                                        .border_color(if can_send {
                                            t.pyrite
                                        } else {
                                            t.grid_minor
                                        })
                                        .tooltip(studio_tooltip(
                                            t,
                                            if is_editing {
                                                "Save & Resend (Enter)"
                                            } else {
                                                "Send message (Enter)"
                                            },
                                        ))
                                        .when(can_send, |btn| {
                                            btn.hover(|s| s.opacity(0.92))
                                                .active(|s| s.opacity(0.82))
                                                .cursor_pointer()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .gap(px(SPACE_1))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit_current_prompt(window, cx);
                                        }))
                                        .when(cfg!(test), |el| {
                                            #[cfg(test)]
                                            {
                                                let s = send_bounds_sink.clone();
                                                el.child(
                                                    gpui::canvas(
                                                        move |b, _, _| {
                                                            s.borrow_mut().send = Some(b);
                                                        },
                                                        |_, _, _, _| {},
                                                    )
                                                    .absolute()
                                                    .inset_0()
                                                    .size_full(),
                                                )
                                            }
                                            #[cfg(not(test))]
                                            {
                                                el
                                            }
                                        })
                                        .child(icon(
                                            StudioIcon::Send,
                                            ICON_SM,
                                            if can_send {
                                                t.pyrite_ink
                                            } else {
                                                t.ink_disabled
                                            },
                                        ))
                                        .when(is_editing && !self.compact, |btn| {
                                            btn.child(
                                                div()
                                                    .text_size(px(TYPE_META))
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(if can_send {
                                                        t.pyrite_ink
                                                    } else {
                                                        t.ink_disabled
                                                    })
                                                    .child("Save & Resend"),
                                            )
                                        }),
                                )
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_bridge::format_reply_quote_block;

    #[test]
    fn detects_at_mentions_and_leading_slash_commands() {
        assert_eq!(detect_at_trigger("@main", 5), Some((0, "main".to_string())));
        assert_eq!(
            detect_at_trigger("check @src/lib", 14),
            Some((6, "src/lib".to_string()))
        );
        assert_eq!(detect_at_trigger("foo@bar.com", 11), None);
        assert_eq!(detect_at_trigger("hello @", 7), Some((6, "".to_string())));

        assert_eq!(detect_slash_trigger("/", 1), Some((0, "".to_string())));
        assert_eq!(
            detect_slash_trigger("/comp", 5),
            Some((0, "comp".to_string()))
        );
        assert_eq!(detect_slash_trigger("/compact extra", 14), None);
        assert_eq!(detect_slash_trigger("not /slash", 10), None);
    }

    #[test]
    fn slash_command_builder_filters_builtins_and_skills() {
        let skills = vec![SkillSourceDto {
            name: "skarn-audit".into(),
            description: Some("Audit visual tokens".into()),
            path: ".agents/skills/skarn-audit/SKILL.md".into(),
            scope: "workspace".into(),
        }];
        let all = build_slash_items("", &skills);
        assert!(all.iter().any(|i| i.command == "/compact"));
        assert!(all.iter().any(|i| i.command == "/deepen"));
        assert!(all.iter().any(|i| i.command == "/skill:skarn-audit"));

        let filtered = build_slash_items("aud", &skills);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].command, "/skill:skarn-audit");
    }

    #[test]
    fn leaf_model_and_compact_reasoning_labels_truncate_cleanly() {
        assert_eq!(
            leaf_model_label("moonshotai/kimi-k3.1-pro"),
            "kimi-k3.1-pro"
        );
        assert_eq!(leaf_model_label("gpt-5"), "gpt-5");
        assert_eq!(compact_reasoning_label("Medium"), "Med");
        assert_eq!(compact_reasoning_label("Minimal"), "Min");
        assert_eq!(compact_reasoning_label("High"), "High");
        assert_eq!(compact_reasoning_label("Max"), "Max");
    }

    #[gpui::test]
    async fn compact_composer_footer_has_zero_overlap_at_360px(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(220.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id = Some("moonshotai/kimi-k3.1-pro".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro".to_string(),
                                display_name: "moonshotai/kimi-k3.1-pro".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                                    kind: ReasoningKindDto::Levels,
                                    supported_levels: vec![
                                        "low".into(),
                                        "medium".into(),
                                        "high".into(),
                                    ],
                                    default_level: Some("medium".into()),
                                    mandatory: false,
                                    supports_custom_passthrough: false,
                                },
                                supports_vision: false,
                            });
                        });
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 360px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(360.0), px(220.0)),
            |_, _| gpui::div(),
        );
        let root = window.root(&mut vcx).expect("composer root");
        let captured = root.read_with(&vcx, |view, _| view.last_footer_bounds.borrow().clone());

        let row = captured.row.expect("footer row bounds");
        let model = captured.model.expect("model bounds");
        let context = captured.context.expect("context bounds");
        let attach = captured.attach.expect("attach image bounds");
        let send = captured.send.expect("send bounds");

        // All controls must sit cleanly inside the 360px row with zero horizontal collision.
        assert!(
            f32::from(model.right()) <= f32::from(context.left()) + 0.5,
            "model {:?} overlapped context {:?}",
            model,
            context
        );
        assert!(
            f32::from(context.right()) <= f32::from(attach.left()) + 0.5,
            "context {:?} overlapped attach {:?}",
            context,
            attach
        );
        assert!(
            f32::from(attach.right()) <= f32::from(send.left()) + 0.5,
            "attach {:?} overlapped send {:?}",
            attach,
            send
        );
        assert!(
            f32::from(send.right()) <= f32::from(row.right()) + 0.5,
            "send {:?} overflowed row {:?}",
            send,
            row
        );
        // Also assert zero vertical overflow outside the footer row and composer card bounds.
        if let Some(card) = captured.card {
            assert!(
                f32::from(row.bottom()) <= f32::from(card.bottom()) + 0.5,
                "row {:?} overflowed card bottom {:?}",
                row,
                card
            );
            assert!(
                f32::from(context.bottom()) <= f32::from(card.bottom()) + 0.5,
                "context {:?} poked below card bottom {:?}",
                context,
                card
            );
        }
        assert!(
            f32::from(context.bottom()) <= f32::from(row.bottom()) + 0.5,
            "context {:?} overflowed row bottom {:?}",
            context,
            row
        );
        assert!(
            f32::from(send.right()) <= 360.0 + 0.5,
            "send {:?} overflowed 360px viewport",
            send
        );
    }

    #[gpui::test]
    async fn vision_unsupported_model_shows_callout_and_blocks_send(cx: &mut gpui::TestAppContext) {
        use std::io::Cursor;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let mut png_bytes = Cursor::new(Vec::new());
        let img_buf = image::ImageBuffer::from_pixel(4, 4, image::Rgba([20, 120, 220, 255]));
        image::DynamicImage::ImageRgba8(img_buf)
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .expect("encode png");
        let pending = crate::image_attachments::normalize_image_bytes(
            &png_bytes.into_inner(),
            Some(image::ImageFormat::Png),
            "test.png".into(),
            crate::image_attachments::MAX_IMAGE_EDGE_PX,
            crate::image_attachments::MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("normalize test png");

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(640.0), px(280.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id = Some("deepseek-chat".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "deepseek-chat".to_string(),
                                display_name: "deepseek-chat".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(64_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: false,
                            });
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "gpt-4o".to_string(),
                                display_name: "gpt-4o".to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability:
                                    skarn_protocol::ReasoningCapabilityDto::default(),
                                supports_vision: true,
                            });
                        });
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // Attach image while text-only model is selected.
        let bridge = root.update(&mut vcx, |view, cx| {
            view.add_pending_image(pending, cx);
            view.content = "what is in this screenshot?".into();
            assert!(!view.bridge.read(cx).active_model_supports_vision());
            view.bridge.clone()
        });

        // Rendering succeeds with the inline StudioCallout warning visible.
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(640.0), px(280.0)),
            |_, _| gpui::div(),
        );

        // Attempting to send must NOT clear attachments or prompt while vision is unsupported.
        vcx.update(|window, cx| {
            root.update(cx, |view, cx| view.submit_current_prompt(window, cx));
        });
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.pending_images.len(),
                1,
                "attachment must stay attached when blocked"
            );
            assert!(
                !view.content.is_empty(),
                "draft must stay intact when blocked"
            );
        });

        // Switching to a vision-capable model clears the block.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, _| {
                b.selected_model_id = Some("gpt-4o".to_string());
                assert!(b.active_model_supports_vision());
            });
        });
    }

    #[gpui::test]
    async fn permission_mode_couples_with_workspace_trust_and_updates_runtime(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("demo-ws");
        std::fs::create_dir_all(&ws).expect("mkdir ws");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new_compact(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());

        // Open untrusted folder -> trust banner shows, Auto & Autopilot are blocked.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws.to_string_lossy().into_owned(), cx);
                assert!(b.should_show_trust_banner());
                assert!(!b.is_active_workspace_trusted());
                assert!(!b.set_permission_mode(AgentModeDto::Auto, cx));
                assert!(!b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Review);
                assert!(b.set_permission_mode(AgentModeDto::ReadOnly, cx));
                assert_eq!(b.permission_mode, AgentModeDto::ReadOnly);
            });
        });

        // Trust workspace -> banner disappears and Auto / Autopilot unlock live.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.trust_active_workspace(cx);
                assert!(!b.should_show_trust_banner());
                assert!(b.is_active_workspace_trusted());
                assert!(b.set_permission_mode(AgentModeDto::Auto, cx));
                assert_eq!(b.runtime().effective_permission_mode(), AgentModeDto::Auto);
                assert!(b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(
                    b.runtime().effective_permission_mode(),
                    AgentModeDto::Autopilot
                );
            });
        });
    }

    #[gpui::test]
    async fn composer_200_char_token_and_30_line_paste_stay_inside_envelope(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(360.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                crate::ui::register_context_menu_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 360px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // 1. 200-char unbroken token must stay strictly within 360px card width.
        let long_token = "A".repeat(200);
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                v.replace_text_in_range(None, &long_token, window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap1 = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card1 = cap1.card.expect("card bounds");
        let input1 = cap1.input_area.expect("input_area bounds");
        let row1 = cap1.row.expect("footer row bounds");
        assert!(
            f32::from(card1.right()) <= 360.5,
            "200-char token pushed card past 360px: {card1:?}"
        );
        assert!(
            f32::from(input1.right()) <= f32::from(card1.right()) + 0.5,
            "200-char token pushed input past card right: {input1:?} vs {card1:?}"
        );
        assert!(
            f32::from(input1.bottom()) <= f32::from(row1.top()) + 0.5,
            "200-char token overlapped footer row: {input1:?} vs {row1:?}"
        );

        // 2. 30-line multi-paragraph paste must cap at max_h (180px), enable vertical scroll,
        //    auto-scroll to caret, and never clip or overlap footer controls.
        let thirty_lines = (1..=30)
            .map(|i| format!("Paragraph line {i}: log entry with payload=ok"))
            .collect::<Vec<_>>()
            .join("\n");
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.clear_input(window);
                v.replace_text_in_range(None, &thirty_lines, window, cx);
            });
        });
        vcx.draw(point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let cap2 = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card2 = cap2.card.expect("card bounds after 30 lines");
        let input2 = cap2.input_area.expect("input bounds after 30 lines");
        let row2 = cap2.row.expect("footer row bounds after 30 lines");
        let send2 = cap2.send.expect("send bounds after 30 lines");

        assert!(
            f32::from(input2.size.height) >= COMPOSER_MIN_INPUT_HEIGHT_PX - 0.5,
            "input height below min_h: {:?}",
            input2.size.height
        );
        assert!(
            f32::from(input2.size.height) <= COMPOSER_MAX_INPUT_HEIGHT_PX + 0.5,
            "30-line paste exceeded max_h(180): {:?}",
            input2.size.height
        );
        assert!(
            f32::from(input2.bottom()) <= f32::from(row2.top()) + 0.5,
            "30-line paste overlapped footer row: {input2:?} vs {row2:?}"
        );
        assert!(
            f32::from(send2.bottom()) <= f32::from(card2.bottom()) + 0.5,
            "send button clipped below card: {send2:?} vs {card2:?}"
        );
        root.read_with(&vcx, |v, _| {
            assert!(
                f32::from(v.total_content_height) > f32::from(v.last_viewport_height),
                "30 lines must exceed viewport height for vertical scrolling"
            );
            assert!(
                f32::from(v.scroll_y) > 0.0,
                "expected auto-scroll-to-caret after pasting 30 lines, got {:?}",
                v.scroll_y
            );
        });
    }

    #[test]
    fn composer_live_styling_preserves_literal_underscores_and_mentions() {
        let theme = crate::theme::ThemeVariant::BasaltDark.palette();
        let base_font = Font {
            family: FONT_UI.into(),
            weight: FontWeight::NORMAL,
            style: FontStyle::Normal,
            ..Default::default()
        };

        // `**bold**`, `*italic*`, `` `code` ``, plus literal underscores & `@src/__test__.rs`.
        let line =
            "Use **bold**, *em*, `code_fn`, snake_case, node_modules, _build, and @src/__test__.rs";
        let runs = build_composer_line_runs(line, 0, 999, None, false, &base_font, theme);

        let mut offset = 0usize;
        let slices: Vec<(&str, &TextRun)> = runs
            .iter()
            .map(|r| {
                let s = &line[offset..offset + r.len];
                offset += r.len;
                (s, r)
            })
            .collect();
        assert_eq!(offset, line.len(), "runs must cover exact byte length");

        let bold_run = slices
            .iter()
            .find(|(s, _)| *s == "bold")
            .expect("bold run")
            .1;
        assert_eq!(bold_run.font.weight, FontWeight::BOLD);

        let italic_run = slices
            .iter()
            .find(|(s, _)| *s == "em")
            .expect("italic run")
            .1;
        assert_eq!(italic_run.font.style, FontStyle::Italic);

        let code_run = slices
            .iter()
            .find(|(s, _)| *s == "code_fn")
            .expect("code run")
            .1;
        assert_eq!(code_run.font.family.as_ref(), FONT_MONO);
        assert_eq!(code_run.font.style, FontStyle::Normal);
        assert!(code_run.background_color.is_some());

        // None of snake_case, node_modules, _build, or @src/__test__.rs may be italicized!
        for literal in ["snake_case", "node_modules", "_build"] {
            let found = slices
                .iter()
                .find(|(s, _)| s.contains(literal))
                .expect("literal segment");
            assert_eq!(
                found.1.font.style,
                FontStyle::Normal,
                "{literal} must never be italic-mangled"
            );
        }
        let mention = slices
            .iter()
            .find(|(s, _)| *s == "@src/__test__.rs")
            .expect("mention run")
            .1;
        assert_eq!(mention.font.style, FontStyle::Normal);
        assert_eq!(mention.font.family.as_ref(), FONT_MONO);
    }

    #[gpui::test]
    async fn composer_smart_paste_auto_fences_large_guard_and_undo(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // 1. Multi-line Rust snippet auto-fences cleanly and reverts to raw text via Undo.
        let script = "pub fn greet() {\n    let msg = \"hi\";\n    println!(\"{msg}\");\n}";
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                v.apply_smart_text_paste(script, false, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(
                v.content.starts_with("```rust\n"),
                "expected auto-fenced rust block, got {:?}",
                v.content
            );
            assert!(v.content.ends_with("\n```"));
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.undo(&Undo, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert_eq!(
                v.content.as_ref(),
                script,
                "Ctrl+Z must revert auto-fenced paste back to raw plain text"
            );
        });

        // 2. > 32 KiB paste attaches as a snippet chip without bloating the prompt box.
        let huge = "log line payload=0123456789abcdef\n".repeat(1200);
        assert!(huge.len() > LARGE_PASTE_MAX_BYTES);
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.clear_input(window);
                v.apply_smart_text_paste(&huge, false, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(
                v.content.is_empty(),
                "huge paste must not bloat input buffer"
            );
            assert_eq!(v.pending_snippets.len(), 1);
            assert_eq!(v.pending_snippets[0].filename, "pasted-snippet.txt");
            assert!(v.pending_snippets[0].byte_size > LARGE_PASTE_MAX_BYTES);
        });

        // 3. Ctrl+Shift+V (raw_inline=true) pastes the large text directly inline.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.pending_snippets.clear();
                v.apply_smart_text_paste(&huge, true, window, cx);
            });
        });
        root.read_with(&vcx, |v, _| {
            assert!(v.pending_snippets.is_empty());
            assert_eq!(v.content.len(), huge.len());
        });
    }

    #[gpui::test]
    async fn composer_fence_indent_outdent_and_exit_preserve_shift_tab_outside(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| ComposerView::new(bridge, cx))
                })
            })
            .await
            .expect("open composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("composer root");

        // Outside a fence: Shift+Tab toggles Build -> Plan.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.focus(window, cx);
                assert_eq!(v.bridge.read(cx).work_mode, ComposerWorkMode::Build);
                v.toggle_work_mode(&ToggleWorkMode, window, cx);
                assert_eq!(v.bridge.read(cx).work_mode, ComposerWorkMode::Plan);
            });
        });

        // Inside a fence: Enter preserves indent, Tab indents, Shift+Tab outdents WITHOUT toggling mode.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                let seed = "```rust\n    let x = 1;";
                v.content = seed.into();
                v.selected_range = seed.len()..seed.len();
                v.insert_newline(&InsertNewline, window, cx);
                assert!(v.content.ends_with("\n    "));

                v.accept_completion(&AcceptCompletion, window, cx);
                assert!(v.content.ends_with("\n      "));

                v.toggle_work_mode(&ToggleWorkMode, window, cx);
                assert!(v.content.ends_with("\n    "));
                assert_eq!(
                    v.bridge.read(cx).work_mode,
                    ComposerWorkMode::Plan,
                    "Shift+Tab inside a fence must NOT toggle work mode"
                );
            });
        });

        // Closing ``` + Enter exits cleanly without carrying indent.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                let seed = "```rust\n    let x = 1;\n```";
                v.content = seed.into();
                v.selected_range = seed.len()..seed.len();
                v.insert_newline(&InsertNewline, window, cx);
                assert!(v.content.ends_with("\n```\n"));
            });
        });
    }

    fn make_hud_test_session(
        sid: &skarn_protocol::SessionId,
        todos: Vec<TodoDto>,
    ) -> skarn_protocol::AgentSessionLiveDto {
        skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "HUD Test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos,
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        }
    }

    fn make_hud_test_todo(id: &str, title: &str, status: TodoStatusDto) -> TodoDto {
        TodoDto {
            id: id.into(),
            title: title.into(),
            status,
            active_form: None,
            updated_at: 1,
        }
    }

    fn assert_bounds_inside_window(b: Bounds<Pixels>, width: f32, height: f32, label: &str) {
        assert!(
            f32::from(b.left()) >= -0.5
                && f32::from(b.top()) >= -0.5
                && f32::from(b.right()) <= width + 0.5
                && f32::from(b.bottom()) <= height + 0.5,
            "{label} {b:?} escaped window ({width}x{height})"
        );
    }

    fn init_dirty_git_workspace(dir: &std::path::Path) {
        std::fs::write(dir.join("README.md"), "line 1\nline 2\n").expect("write readme");
        let repo = git2::Repository::init(dir).expect("git init");
        let sig = git2::Signature::now("Skarn", "skarn@example.com").expect("sig");
        let mut index = repo.index().expect("index");
        index
            .add_path(std::path::Path::new("README.md"))
            .expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
        // Modify tracked file so working-tree diff pill has live +A -D stats.
        std::fs::write(dir.join("README.md"), "line 1\nline 2 updated\nline 3\n")
            .expect("modify readme");
    }

    async fn open_hud_test_window(
        cx: &mut gpui::TestAppContext,
        ws_dir: &std::path::Path,
        width: f32,
        height: f32,
        todos: Vec<TodoDto>,
    ) -> (
        gpui::WindowHandle<ComposerView>,
        gpui::VisualTestContext,
        Entity<ComposerView>,
        Entity<RuntimeBridge>,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        std::mem::forget(settings_dir);
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let ws_str = ws_dir.to_string_lossy().to_string();
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(width), px(height)),
        };
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.reload_git_repo_entries();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open hud window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        // Drain any async runtime event emitted by `open_folder_at` before seeding test todos,
        // otherwise the pump's `resync_from_runtime()` overwrites `b.snapshot.sessions`.
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if !todos.is_empty() {
                    let sid = skarn_protocol::SessionId::new("sess_hud").expect("sid");
                    b.snapshot.sessions = vec![make_hud_test_session(&sid, todos)];
                    b.active_session_id = Some(sid);
                }
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let root = window.root(&mut vcx).expect("composer root");
        (window, vcx, root, bridge)
    }

    #[gpui::test]
    async fn workspace_hud_popover_clamps_to_viewport_and_dismisses_on_esc_and_outside_click(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        for (w, h) in [(900.0, 620.0), (1280.0, 800.0)] {
            let (_window, mut vcx, root, bridge) =
                open_hud_test_window(cx, ws.path(), w, h, Vec::new()).await;

            // Live diff stats should populate from git workdir diff.
            let diff_stats = bridge.read_with(&vcx, |b, _| b.git_diff_stats);
            assert!(
                diff_stats.is_dirty(),
                "expected dirty diff stats on git repo"
            );

            let ws_pill = root
                .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
                .expect("workspace pill bounds");
            let pill_center = ws_pill.center();

            // Click workspace pill -> opens popover.
            vcx.simulate_click(pill_center, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Workspace)
            );
            let pop = root
                .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
                .expect("workspace popover bounds");
            assert_bounds_inside_window(pop, w, h, "workspace popover");

            // Esc dismisses popover.
            vcx.simulate_keystrokes("escape");
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

            // Re-open, then click outside -> dismisses cleanly.
            vcx.simulate_click(pill_center, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Workspace)
            );
            vcx.simulate_click(point(px(12.0), px(12.0)), gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        }
    }

    #[gpui::test]
    async fn task_peek_pill_opens_mini_popover_and_collapses_when_inspector_tasks_open(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo("1", "Audit bridge", TodoStatusDto::Completed),
            make_hud_test_todo(
                "2",
                "Implement workspace HUD popover and active task peek",
                TodoStatusDto::InProgress,
            ),
            make_hud_test_todo("3", "Verify gates", TodoStatusDto::Pending),
        ];

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, todos).await;

        let pill_full = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("tasks pill bounds");
        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");

        // Clicking Task Peek pill opens mini-popover WITHOUT opening Right Inspector.
        vcx.simulate_click(pill_full.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Tasks)
        );
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_open),
            "Task Peek mini-popover must NOT force Right Inspector open"
        );
        let tasks_pop = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_popover)
            .expect("tasks popover bounds");
        assert_bounds_inside_window(tasks_pop, 900.0, 620.0, "tasks popover");

        // Mutual exclusion: clicking Workspace pill closes Tasks popover and opens Workspace popover.
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );

        // Opening Right Inspector -> Tasks collapses the peek pill to compact count-only width.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(InspectorTab::Tasks, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let pill_compact = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("compact tasks pill bounds");
        assert!(
            f32::from(pill_compact.size.width) + 20.0 < f32::from(pill_full.size.width),
            "expected compact tasks pill ({:?}) to be strictly narrower than full pill ({:?})",
            pill_compact.size.width,
            pill_full.size.width
        );
    }

    #[gpui::test]
    async fn workspace_hud_changes_row_opens_inspector_changes_and_closes_popover(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, Vec::new()).await;

        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );

        let changes_row = vcx
            .debug_bounds("composer-ws-changes-row")
            .expect("Changes row bounds inside Workspace HUD");
        vcx.simulate_click(changes_row.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        assert!(bridge.read_with(&vcx, |b, _| b.inspector_open));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            InspectorTab::Changes
        );
    }

    #[gpui::test]
    async fn task_popover_does_not_clip_top_row_under_header_or_overflow_horizontally(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo(
                "1",
                "Inspect approval card resurrection lifecycle across runtime bridge and projection",
                TodoStatusDto::Completed,
            ),
            make_hud_test_todo(
                "2",
                "Classify read-only bash commands and compound git inspection chains as low risk",
                TodoStatusDto::Completed,
            ),
            make_hud_test_todo(
                "3",
                "Propagate live permission mode switches immediately into running turns",
                TodoStatusDto::InProgress,
            ),
            make_hud_test_todo(
                "4",
                "Detach transcript from tail follow permanently on upward user scroll",
                TodoStatusDto::Pending,
            ),
            make_hud_test_todo(
                "5",
                "Fix active task mini-popover clipping for multi-line task checklists",
                TodoStatusDto::Pending,
            ),
            make_hud_test_todo(
                "6",
                "Run all release verification gates and report exact root causes",
                TodoStatusDto::Pending,
            ),
        ];

        let (_window, mut vcx, root, _bridge) =
            open_hud_test_window(cx, ws.path(), 900.0, 620.0, todos).await;

        let pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .expect("tasks pill bounds");
        vcx.simulate_click(pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let (pop, header, first_row) = root.read_with(&vcx, |v, _| {
            let hb = v.last_hud_bounds.borrow();
            (
                hb.tasks_popover.expect("tasks popover bounds"),
                hb.tasks_popover_header.expect("tasks header bounds"),
                hb.tasks_popover_first_row.expect("tasks first row bounds"),
            )
        });
        assert_bounds_inside_window(pop, 900.0, 620.0, "tasks popover");
        assert!(
            first_row.top() >= header.bottom(),
            "first task row ({:?}) must start below header bottom ({:?}) with zero top clipping",
            first_row.top(),
            header.bottom()
        );
        assert!(
            first_row.left() >= pop.left() && first_row.right() <= pop.right(),
            "first task row ({first_row:?}) must have zero horizontal overflow inside popover ({pop:?})"
        );
    }

    #[gpui::test]
    async fn recent_projects_deduplicate_windows_case_and_omit_untrusted_badges(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
        bridge.update(cx, |b, _| {
            #[cfg(windows)]
            {
                b.recent_workspaces = vec![
                    "E:/Projects/Skarn".to_string(),
                    r"e:\projects\skarn".to_string(),
                    r"\\?\E:\Projects\Skarn\".to_string(),
                    "E:/Projects/Other".to_string(),
                ];
                let entries = b.recent_workspace_entries();
                assert_eq!(
                    entries.len(),
                    2,
                    "Windows case/slash/verbatim variants must collapse to 1 entry: {entries:?}"
                );
                assert_eq!(entries[0].name, "Skarn");
                assert_eq!(entries[1].name, "Other");
            }
            #[cfg(not(windows))]
            {
                b.recent_workspaces = vec![
                    "/home/dev/Skarn".to_string(),
                    "/home/dev//Skarn/".to_string(),
                    "/home/dev/skarn".to_string(),
                    "/home/dev/Other".to_string(),
                ];
                let entries = b.recent_workspace_entries();
                assert_eq!(
                    entries.len(),
                    3,
                    "POSIX paths must collapse redundant slashes while preserving case sensitivity: {entries:?}"
                );
                assert_eq!(entries[0].name, "Skarn");
                assert_eq!(entries[1].name, "skarn");
                assert_eq!(entries[2].name, "Other");
            }

            // Context meter must never render `0 / 0k` or `0%` when empty or limit unknown.
            let unknown_metrics = crate::runtime_bridge::compute_context_metrics(None, None, false);
            assert_eq!(unknown_metrics.header_summary, "—");
            assert!(!unknown_metrics.header_summary.contains("0 / 0k"));
        });

        // Verify model grouping and suffix preservation helpers.
        assert_eq!(
            model_provider_group("moonshotai/kimi-k3.1-pro", "moonshotai/kimi-k3.1-pro"),
            "Moonshot"
        );
        assert_eq!(
            model_display_name_in_group("moonshotai/kimi-k3.1-pro", "moonshotai/kimi-k3.1-pro"),
            "kimi-k3.1-pro"
        );
        assert_eq!(
            model_display_name_in_group("openai/gpt-5.4-mini", "openai/gpt-5.4-mini"),
            "gpt-5.4-mini"
        );

        // Verify workspace switcher sources render zero loud Untrusted pill badges.
        for src in [
            include_str!("composer.rs"),
            include_str!("sidebar.rs"),
            include_str!("explorer_pane.rs"),
        ] {
            let code_only = src.split("#[cfg(test)]").next().unwrap_or(src);
            assert!(
                !code_only.contains("\"Untrusted\"")
                    && !code_only.contains("Untrusted — Trust")
                    && !code_only.contains("composer-ws-trust-toggle")
                    && !code_only.contains("composer-ws-recent-trust")
                    && !code_only.contains("sidebar-ws-trust-toggle")
                    && !code_only.contains("sidebar-ws-recent-trust")
                    && !code_only.contains("explorer-recent-trust"),
                "workspace dropdown still contains Untrusted badge markup"
            );
        }
    }

    #[gpui::test]
    async fn docked_editor_composer_zero_horizontal_overflow_at_380px(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bounds_opt = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(380.0), px(260.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds_opt)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.selected_model_id =
                                Some("moonshotai/kimi-k3.1-pro-thinking-preview".to_string());
                            b.bootstrap.models.push(skarn_protocol::ModelDto {
                                id: "moonshotai/kimi-k3.1-pro-thinking-preview".to_string(),
                                display_name: "moonshotai/kimi-k3.1-pro-thinking-preview"
                                    .to_string(),
                                available: true,
                                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                                model_category: skarn_protocol::ModelCategoryDto::Chat,
                                context_window: Some(128_000),
                                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                                    kind: ReasoningKindDto::Levels,
                                    supported_levels: vec![
                                        "low".into(),
                                        "medium".into(),
                                        "high".into(),
                                    ],
                                    default_level: Some("medium".into()),
                                    mandatory: false,
                                    supports_custom_passthrough: false,
                                },
                                supports_vision: false,
                            });
                        });
                        cx.new(|cx| ComposerView::new_compact(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 380px composer window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(380.0), px(260.0)),
            |_, _| gpui::div(),
        );
        let root = window.root(&mut vcx).expect("composer root");
        let cap = root.read_with(&vcx, |view, _| view.last_footer_bounds.borrow().clone());

        let card = cap.card.expect("card bounds");
        let perm = cap.permission_mode.expect("permission mode bounds");
        let model = cap.model.expect("model bounds");
        let context = cap.context.expect("context bounds");
        let attach = cap.attach.expect("attach bounds");
        let send = cap.send.expect("send bounds");

        for (name, b) in [
            ("permission", perm),
            ("model", model),
            ("context", context),
            ("attach", attach),
            ("send", send),
        ] {
            assert!(
                f32::from(b.left()) >= f32::from(card.left()) - 0.5
                    && f32::from(b.right()) <= f32::from(card.right()) + 0.5
                    && f32::from(b.right()) <= 380.0 + 0.5,
                "{name} {b:?} overflowed 380px docked composer card {card:?}"
            );
        }
        assert!(
            f32::from(model.right()) <= f32::from(context.left()) + 0.5
                || f32::from(model.bottom()) <= f32::from(context.top()) + 0.5,
            "model {model:?} overlapped context {context:?}"
        );
        assert!(
            f32::from(attach.right()) <= f32::from(send.left()) + 0.5,
            "attach {attach:?} overlapped send {send:?}"
        );
    }

    fn init_branched_git_repo(dir: &std::path::Path) {
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(dir, &init_opts).expect("git init");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("name");
        cfg.set_str("user.email", "test@example.com")
            .expect("email");
        std::fs::write(dir.join("README.md"), "hello\n").expect("write");
        let repo = skarn_git::GitRepo::open(dir).expect("open");
        repo.stage(&dir.join("README.md")).expect("stage");
        repo.commit("init").expect("commit");
        repo.create_branch("feature-x", None)
            .expect("create feature-x");
        repo.switch_branch("feature-x").expect("switch feature-x");
    }

    #[gpui::test]
    async fn composer_recovery_bar_precedence_and_untrusted_workspace_action(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_branched_git_repo(ws.path());

        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Create a real durable session inside runtime, set expected branch to "main" while HEAD is "feature-x".
        let sid = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                let sid = b.active_session_id.clone().expect("active session");
                let _ = b
                    .runtime()
                    .dispatch_result(skarn_protocol::RequestEnvelope {
                        protocol_version: skarn_protocol::PROTOCOL_VERSION,
                        workspace_id: Some(b.bootstrap.workspace.id.clone()),
                        core_instance_id: Some(b.runtime().core_instance_id()),
                        request_id: skarn_protocol::RequestId::new("req_set_exp").expect("req"),
                        session_id: Some(sid.clone()),
                        payload: skarn_protocol::FrontendCommand::SetSessionExpectedBranch {
                            session_id: sid.clone(),
                            branch_name: Some("main".to_string()),
                        },
                    });
                b.resync_from_runtime();
                b.reload_git_repo_entries();
                // Trigger workspace_untrusted by attempting a mutating permission mode on an untrusted repo.
                assert!(!b.is_active_workspace_trusted());
                assert!(!b.set_permission_mode(AgentModeDto::Auto, cx));
                sid
            })
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // WorkspaceUntrusted must outrank BranchDrifted.
        assert!(matches!(
            bridge.read_with(&vcx, |b, _| b.active_recovery_state()),
            Some(crate::runtime_bridge::ComposerRecoveryState::WorkspaceUntrusted { .. })
        ));
        assert!(vcx.debug_bounds("composer-recovery-bar").is_some());
        let trust_btn = vcx
            .debug_bounds("composer-recovery-trust-workspace")
            .expect("trust workspace button");
        assert!(
            vcx.debug_bounds("composer-recovery-workspace-settings")
                .is_some(),
            "workspace settings action must render"
        );
        assert!(
            vcx.debug_bounds("composer-recovery-restore-branch")
                .is_none(),
            "branch drift must be hidden while higher-priority trust bar is active"
        );

        // Clicking [Trust workspace] trusts immediately and lets BranchDrifted surface.
        vcx.simulate_click(trust_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_workspace_trusted()));
        assert!(matches!(
            bridge.read_with(&vcx, |b, _| b.active_recovery_state()),
            Some(crate::runtime_bridge::ComposerRecoveryState::BranchDrifted {
                ref expected,
                ref current,
                ..
            }) if expected == "main" && current == "feature-x"
        ));
        let restore_btn = vcx
            .debug_bounds("composer-recovery-restore-branch")
            .expect("restore branch button");
        let keep_btn = vcx
            .debug_bounds("composer-recovery-keep-branch")
            .expect("keep current button");
        assert_bounds_inside_window(restore_btn, 960.0, 640.0, "restore branch btn");
        assert_bounds_inside_window(keep_btn, 960.0, 640.0, "keep current btn");

        // Clicking [Restore branch] switches HEAD safely back to `main` and clears bar.
        vcx.simulate_click(restore_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let repo = skarn_git::GitRepo::open(ws.path()).expect("open repo");
        assert_eq!(repo.current_branch().as_deref(), Some("main"));
        assert!(bridge.read_with(&vcx, |b, _| b.active_recovery_state().is_none()));
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());

        // Now switch HEAD to `feature-x` again and click [Keep current].
        repo.switch_branch("feature-x").expect("switch feature-x");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.refresh_git(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let keep_btn_2 = vcx
            .debug_bounds("composer-recovery-keep-branch")
            .expect("keep branch btn after drift");
        vcx.simulate_click(keep_btn_2.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .snapshot
                .sessions
                .iter()
                .find(|s| s.session_id == sid)
                .and_then(|s| s.branch_name.clone())),
            Some("feature-x".to_string())
        );
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());
    }

    #[gpui::test]
    async fn composer_recovery_bar_handles_missing_folder_and_provider_error(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let missing_dir = ws.path().join("does-not-exist-folder");
        let missing_str = missing_dir.to_string_lossy().to_string();

        for (w, h) in [(380.0, 560.0), (960.0, 640.0)] {
            let (_window, mut vcx, root, bridge) =
                open_hud_test_window(cx, ws.path(), w, h, Vec::new()).await;

            // FolderMissing wins over TurnFailed and fits inside both 380px and 960px.
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let sid = skarn_protocol::SessionId::new("sess_missing").expect("sid");
                    let mut sess = make_hud_test_session(&sid, Vec::new());
                    sess.project_path = Some(missing_str.clone());
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limit".into(),
                        message: "Rate limit reached on active model".into(),
                        retryable: true,
                        ..Default::default()
                    });
                    b.snapshot.sessions = vec![sess];
                    b.active_session_id = Some(sid);
                    cx.notify();
                });
            });
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let bar = vcx
                .debug_bounds("composer-recovery-bar")
                .expect("missing folder recovery bar");
            let choose = vcx
                .debug_bounds("composer-recovery-choose-folder")
                .expect("choose folder button");
            let archive = vcx
                .debug_bounds("composer-recovery-archive-session")
                .expect("archive button");
            assert_bounds_inside_window(bar, w, h, "FolderMissing bar");
            assert_bounds_inside_window(choose, w, h, "Choose folder button");
            assert_bounds_inside_window(archive, w, h, "Archive button");

            // Switch to TurnFailed on existing folder.
            let valid_root = ws.path().to_string_lossy().to_string();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let sid = skarn_protocol::SessionId::new("sess_err").expect("sid");
                    let mut sess = make_hud_test_session(&sid, Vec::new());
                    sess.project_path = Some(valid_root.clone());
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limit".into(),
                        message: "Rate limit reached on active model".into(),
                        retryable: true,
                        ..Default::default()
                    });
                    b.snapshot.sessions = vec![sess];
                    b.active_session_id = Some(sid);
                    cx.notify();
                });
            });
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let err_bar = vcx
                .debug_bounds("composer-recovery-bar")
                .expect("provider error recovery bar");
            let retry_btn = vcx
                .debug_bounds("composer-recovery-retry")
                .expect("retry button");
            let switch_btn = vcx
                .debug_bounds("composer-recovery-switch-model")
                .expect("switch model button");
            assert_bounds_inside_window(err_bar, w, h, "TurnFailed bar");
            assert_bounds_inside_window(retry_btn, w, h, "Retry button");
            assert_bounds_inside_window(switch_btn, w, h, "Switch model button");

            // [Switch model] opens composer-model-popover.
            vcx.simulate_click(switch_btn.center(), gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model)
            );
            assert!(vcx.debug_bounds("composer-model-popover").is_some());
        }
    }

    #[gpui::test]
    async fn composer_context_popover_opens_occluded_with_honest_breakdown(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Verify honest idle and active context metrics (never `0 / 0k` or `0% · 0`).
        let idle_usage = skarn_protocol::ContextWindowUsageDto {
            used_tokens: 0,
            context_window: 128_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 2_250,
            system_and_rules_tokens: 450,
            tools_tokens: 1_800,
            messages_tokens: 0,
            attachments_tokens: 0,
            is_estimated: true,
        };
        let idle_metrics =
            crate::runtime_bridge::compute_context_metrics(Some(&idle_usage), Some(128_000), false);
        assert_eq!(
            idle_metrics.header_summary,
            "No tokens used yet · 128k window"
        );
        assert!(!idle_metrics.header_summary.contains("0 / 0k"));
        assert!(!idle_metrics.header_summary.contains("0%"));
        assert_eq!(idle_metrics.system_and_rules_tokens, 450);
        assert_eq!(idle_metrics.tools_tokens, 1_800);

        let mut sess = make_hud_test_session(
            &skarn_protocol::SessionId::new("sess_ctx").expect("sid"),
            Vec::new(),
        );
        sess.context_usage = Some(idle_usage);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sess.session_id.clone());
                b.snapshot.sessions = vec![sess];
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let trigger = vcx
            .debug_bounds("composer-context-trigger")
            .expect("context trigger bounds");
        vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Context)
        );
        let popover = vcx
            .debug_bounds("composer-context-popover")
            .expect("context popover bounds");
        assert_bounds_inside_window(popover, 960.0, 640.0, "context popover");

        // Escape closes popover cleanly.
        vcx.simulate_keystrokes("escape");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

        // Re-open, then click outside -> closes cleanly.
        vcx.simulate_click(trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Context)
        );
        vcx.simulate_click(point(px(12.0), px(12.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);

        // Verify popover uses StudioPopover / occlude / scroll stop_propagation.
        let src = include_str!("composer.rs")
            .split("mod tests {")
            .next()
            .unwrap_or("");
        assert!(src.contains("StudioPopover::render("));
        assert!(src.contains("\"composer-context-popover\""));
        assert!(src.contains(".occlude()"));
        assert!(src.contains(".on_scroll(|_, _, cx| cx.stop_propagation())"));
    }

    #[test]
    fn canonical_permission_labels_and_effort_bar_scoping() {
        assert_eq!(
            canonical_permission_label(AgentModeDto::ReadOnly),
            "Read-only"
        );
        assert_eq!(canonical_permission_label(AgentModeDto::Review), "Review");
        assert_eq!(canonical_permission_label(AgentModeDto::Auto), "Auto");
        assert_eq!(
            canonical_permission_label(AgentModeDto::Autopilot),
            "Autopilot"
        );
        for (_, _, label, desc) in PERMISSION_MODE_OPTIONS {
            assert!(!label.contains('\u{26a1}'), "no lightning emoji in {label}");
            assert!(!desc.contains('\u{26a1}'), "no lightning emoji in {desc}");
            assert!(label.is_ascii(), "expected crisp ASCII label: {label}");
            assert!(desc.is_ascii(), "expected crisp ASCII subtitle: {desc}");
        }

        let native = skarn_protocol::PlaneId::native_skarn();
        let claude = skarn_protocol::PlaneId::claude_agent_cli();
        assert!(effort_bar_targets_active(
            &ModelFlyoutTarget::Plane(claude.clone()),
            &claude,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Plane(native.clone()),
            &claude,
            "openai",
        ));
        assert!(effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("OpenAI".into()),
            &native,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("anthropic".into()),
            &native,
            "openai",
        ));
        assert!(!effort_bar_targets_active(
            &ModelFlyoutTarget::Provider("openai".into()),
            &claude,
            "openai",
        ));
    }

    #[gpui::test]
    async fn reply_to_response_populates_pill_dismisses_and_formats_quoted_prompt(
        cx: &mut gpui::TestAppContext,
    ) {
        struct ReplyTestShell {
            transcript: Entity<crate::transcript::TranscriptView>,
            composer: Entity<ComposerView>,
        }
        impl Render for ReplyTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(self.transcript.clone()),
                    )
                    .child(self.composer.clone())
            }
        }

        // UTF-8 safe excerpt and bounded quote block helpers.
        let long_utf8 = format!("Café — {}", "token_é🌍 ".repeat(200));
        let excerpt = crate::runtime_bridge::make_reply_excerpt(&long_utf8);
        assert!(excerpt.ends_with('…'));
        assert!(excerpt.chars().count() <= crate::runtime_bridge::REPLY_EXCERPT_MAX_CHARS);
        assert!(!excerpt.contains('\n'));
        let quoted = format_reply_quote_block(&long_utf8);
        assert!(quoted.starts_with("> Replying to previous response:\n> "));
        assert!(quoted.ends_with('…'));

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid_1 = skarn_protocol::SessionId::new("sess_reply_1").expect("sid_1");
        let sid_2 = skarn_protocol::SessionId::new("sess_reply_2").expect("sid_2");
        let turn_id = skarn_protocol::TurnId::new("t_reply_1").expect("turn_id");
        let msg_id = skarn_protocol::MessageId::new("m_reply_asst").expect("msg_id");
        let req_id = skarn_protocol::RequestId::new("req_reply_1").expect("req_id");
        let response_text = "First line with café\n\nSecond line explaining `composer.rs` — 🌍";

        let session_1 = skarn_protocol::AgentSessionLiveDto {
            session_id: sid_1.clone(),
            title: "Reply session 1".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                skarn_protocol::MessageDto {
                    message_id: skarn_protocol::MessageId::new("m_reply_user").expect("m_user"),
                    session_id: sid_1.clone(),
                    role: skarn_protocol::MessageRole::User,
                    text: "Explain composer reply flow".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                skarn_protocol::MessageDto {
                    message_id: msg_id.clone(),
                    session_id: sid_1.clone(),
                    role: skarn_protocol::MessageRole::Assistant,
                    text: response_text.into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![skarn_protocol::AgentTimelineEntryDto {
                sequence: 1,
                event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                    skarn_protocol::ChatCompletedDto {
                        request_id: req_id,
                        session_id: sid_1.clone(),
                        turn_id: turn_id.clone(),
                        message_id: msg_id,
                        model_id: Some("test/model".into()),
                        text: response_text.into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                    },
                ),
            }],
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };
        let session_2 = skarn_protocol::AgentSessionLiveDto {
            session_id: sid_2.clone(),
            title: "Reply session 2".into(),
            messages: Vec::new(),
            timeline: Vec::new(),
            ..session_1.clone()
        };
        let session_1_for_submit = session_1.clone();

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let composer_cell_clone = composer_cell.clone();
        let sid_open = sid_1.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session_1, session_2];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        let transcript =
                            cx.new(|cx| crate::transcript::TranscriptView::new(bridge.clone(), cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bridge_cell_clone.borrow_mut() = Some(bridge);
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| ReplyTestShell {
                            transcript,
                            composer,
                        })
                    },
                )
            })
            .await
            .expect("open reply test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let composer = composer_cell.borrow().clone().expect("composer");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // 1. Clicking Reply populates ComposerReplyTarget, shows pill, and focuses composer.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let target = bridge
            .read_with(&vcx, |b, _| b.active_reply_target().cloned())
            .expect("reply target set");
        assert_eq!(target.turn_id, "t_reply_1");
        assert_eq!(target.full_text, response_text);
        assert!(!target.excerpt.contains('\n'));
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        assert!(vcx.update(|window, cx| composer.read(cx).focus_handle.is_focused(window)));

        // 2. Clicking × dismisses the pill cleanly.
        let dismiss_btn = vcx
            .debug_bounds("composer-reply-dismiss")
            .expect("dismiss button bounds");
        vcx.simulate_click(dismiss_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 3. Pressing Escape in composer dismisses the pill when no popover is open.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.simulate_keystrokes("escape");
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 4. Switching sessions clears the reply pill automatically.
        let reply_btn = vcx
            .debug_bounds("transcript-action-reply")
            .expect("reply button bounds");
        vcx.simulate_click(reply_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.switch_session(sid_2.clone(), cx));
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.reply_target.is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());

        // 5. Submitting a reply prepends the quoted Markdown reference block and clears the pill.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.snapshot.sessions = vec![session_1_for_submit];
                b.active_session_id = Some(sid_1.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                b.set_reply_target("t_reply_1".into(), response_text.into(), cx);
            });
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
        vcx.update(|window, cx| {
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Can you expand on line two?".into();
                c.submit_current_prompt(window, cx);
            });
        });
        vcx.run_until_parked();
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        let dispatched = bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone());
        assert_eq!(dispatched.len(), 1);
        assert_eq!(
            dispatched[0],
            "> Replying to previous response:\n> First line with café\n>\n> Second line explaining `composer.rs` — 🌍\n\nCan you expand on line two?"
        );
    }

    #[test]
    fn plane_picker_rules_preserve_claude_agent_label_and_block_unavailable_or_busy() {
        let native = PlaneDescriptor::native_skarn();
        assert_eq!(plane_display_label(&native), "Skarn Native");
        assert_eq!(
            plane_capability_pills(native.capabilities),
            vec!["Checkpoints", "Approvals", "Worktrees"]
        );
        assert_eq!(plane_switch_block_reason(&native, true, false), None);
        assert_eq!(plane_switch_block_reason(&native, true, true), None);

        let claude = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: false,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude), "Claude Agent");
        assert_eq!(
            plane_capability_pills(claude.capabilities),
            vec!["Worktrees"]
        );
        assert_eq!(plane_switch_block_reason(&claude, false, false), None);
        assert_eq!(
            plane_switch_block_reason(&claude, false, true),
            Some("Wait for turn to finish")
        );

        let claude_missing = PlaneDescriptor {
            available: false,
            ..claude
        };
        let missing_hint = plane_switch_block_reason(&claude_missing, false, false)
            .expect("unavailable plane must be blocked");
        assert_eq!(missing_hint, "Not installed");

        let codex_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::codex_app_server(),
            kind: PlaneKind::CodexAppServer,
            display_name: "Codex".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(
            plane_switch_block_reason(&codex_missing, false, false),
            Some("Not installed")
        );

        let agy_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".to_string(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(
            plane_switch_block_reason(&agy_missing, false, false),
            Some("Not installed")
        );

        assert_eq!(
            format_workspace_hud_pill_label("Claude Agent", true, Some("skarn/a1b2"), Some("main")),
            "Claude Agent · skarn/a1b2"
        );
        assert_eq!(
            format_workspace_hud_pill_label("Skarn Native", false, None, None),
            "Skarn Native"
        );
    }

    #[test]
    fn worktree_cleanup_transitions_to_inline_confirm_on_dirty_worktree_and_clears_otherwise() {
        let sid = SessionId::new("sess_wt_confirm").expect("sid");
        let dirty_err = Err(skarn_protocol::ProtocolErrorDto::new(
            "dirty_worktree",
            "Worktree has uncommitted changes.",
            false,
        ));
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &dirty_err),
            WorktreeCleanupState::ConfirmDirty {
                session_id: sid.clone()
            }
        );

        let other_err = Err(skarn_protocol::ProtocolErrorDto::new(
            "git_failed",
            "Failed to remove worktree.",
            false,
        ));
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &other_err),
            WorktreeCleanupState::Idle
        );

        let ok: Result<(), skarn_protocol::ProtocolErrorDto> = Ok(());
        assert_eq!(
            next_worktree_cleanup_state_after_result(&sid, &ok),
            WorktreeCleanupState::Idle
        );
    }

    #[test]
    fn task_peak_visibility_and_animation_invariants_guarantee_zero_idle() {
        assert!(!should_show_task_peak_pill(false, false));
        assert!(should_show_task_peak_pill(false, true));
        assert!(should_show_task_peak_pill(true, false));
        assert!(should_show_task_peak_pill(true, true));

        // Animation strictly false whenever settled or reduced motion is enabled.
        assert!(!should_animate_task_peak(false, false, false, false));
        assert!(!should_animate_task_peak(true, true, false, false));
        assert!(!should_animate_task_peak(true, false, false, false));
        assert!(!should_animate_task_peak(true, true, true, true));
        assert!(should_animate_task_peak(false, false, true, false));
        assert!(should_animate_task_peak(true, true, true, false));
        assert!(!should_animate_task_peak(true, false, true, false));

        let completed = summarize_todos(&[
            make_hud_test_todo("1", "Wire HUD", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Verify gates", TodoStatusDto::Completed),
        ]);
        assert_eq!(
            format_task_peak_count_label(&completed, false),
            "Completed · 2/2"
        );
    }

    #[gpui::test]
    async fn popovers_are_mutually_exclusive_dismiss_on_esc_and_settle_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let todos = vec![
            make_hud_test_todo("1", "Audit seams", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Wire popovers", TodoStatusDto::InProgress),
        ];
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, todos).await;

        // Open Workspace HUD -> switch to Tasks -> switch to PermissionMode -> Model -> Reasoning -> Context.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Workspace));

                // Seed dirty confirmation state, then confirm switching popovers clears it.
                let sid = SessionId::new("sess_dirty").expect("sid");
                v.worktree_cleanup_state = WorktreeCleanupState::ConfirmDirty { session_id: sid };

                v.set_active_popover(Some(ActivePopover::Tasks), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Tasks));
                assert_eq!(v.worktree_cleanup_state, WorktreeCleanupState::Idle);

                v.set_active_popover(Some(ActivePopover::PermissionMode), true);
                assert_eq!(v.active_popover, Some(ActivePopover::PermissionMode));

                v.set_active_popover(Some(ActivePopover::Model), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Model));

                v.set_active_popover(Some(ActivePopover::Context), true);
                assert_eq!(v.active_popover, Some(ActivePopover::Context));

                // Escape dismisses cleanly.
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, None);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Verify strict 0 idle GPU animations once settled.
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "composer must report 0 active animations when popovers are closed and idle"
        );
    }

    #[gpui::test]
    async fn task_peak_pill_is_absent_when_idle_with_no_tasks(cx: &mut gpui::TestAppContext) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        assert!(
            root.read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
                .is_none(),
            "Active Task Peak pill must be absent when idle with no tasks"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[test]
    fn usage_progressive_disclosure_and_row_formatting_match_spec() {
        let make_snap =
            |windows: Vec<UsageWindowDto>, status: PlaneUsageStatus| PlaneUsageSnapshotDto {
                plane_id: skarn_protocol::PlaneId::codex_app_server(),
                status,
                groups: if windows.is_empty() {
                    Vec::new()
                } else {
                    vec![skarn_protocol::UsageGroupDto {
                        name: None,
                        windows,
                    }]
                },
                credits_label: None,
                plan_label: None,
                updated_at_epoch_secs: None,
                note: None,
            };

        // > 20% remaining stays hidden on pill.
        let healthy = make_snap(
            vec![
                UsageWindowDto::new(UsageWindowKind::FiveHour, "5h", 82.0, Some(67_200), None),
                UsageWindowDto::new(UsageWindowKind::Weekly, "7d", 91.0, Some(32_400), None),
            ],
            PlaneUsageStatus::Available,
        );
        assert_eq!(usage_pill_low_quota_token(&healthy), None);
        assert_eq!(
            format_usage_window_row(&healthy.groups[0].windows[0], 52_080),
            "5h · 82% left · resets in 4h 12m"
        );
        assert_eq!(
            format_usage_window_row(&healthy.groups[0].windows[1], 0),
            "7d · 91% left · resets in 9h"
        );

        // Exactly 20% and below surfaces quiet warning token on pill.
        let at_threshold = make_snap(
            vec![UsageWindowDto::new(
                UsageWindowKind::FiveHour,
                "5h",
                20.0,
                None,
                None,
            )],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&at_threshold),
            Some(("5h 20%".to_owned(), false))
        );

        let low = make_snap(
            vec![
                UsageWindowDto::new(UsageWindowKind::FiveHour, "5h", 14.0, Some(67_200), None),
                UsageWindowDto::new(UsageWindowKind::Weekly, "7d", 80.0, Some(32_400), None),
            ],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&low),
            Some(("5h 14%".to_owned(), false))
        );

        // 0% shows Limit reached both on pill and inside row.
        let exhausted = make_snap(
            vec![UsageWindowDto::new(
                UsageWindowKind::FiveHour,
                "5h",
                0.0,
                Some(67_200),
                None,
            )],
            PlaneUsageStatus::Available,
        );
        assert_eq!(
            usage_pill_low_quota_token(&exhausted),
            Some(("Limit reached".to_owned(), true))
        );
        assert_eq!(
            format_usage_window_row(&exhausted.groups[0].windows[0], 67_180),
            "5h · Limit reached · resets soon"
        );

        // Unsupported / unavailable never fabricate a pill indicator.
        let unsupported = PlaneUsageSnapshotDto::unsupported(
            skarn_protocol::PlaneId::native_skarn(),
            "API key / external quota",
        );
        assert_eq!(usage_pill_low_quota_token(&unsupported), None);
        assert_eq!(
            usage_fallback_message(&unsupported),
            "Managed by provider API key"
        );
    }

    #[test]
    fn format_reset_in_formats_relative_countdown_boundaries() {
        let base = 1_790_000_000_i64;
        // Days + hours, exact day boundary, and omitted 0h remainder.
        assert_eq!(
            format_reset_in(base + 2 * 86_400 + 5 * 3_600 + 12 * 60, base),
            "resets in 2d 5h"
        );
        assert_eq!(format_reset_in(base + 2 * 86_400, base), "resets in 2d");
        assert_eq!(
            format_reset_in(base + 2 * 86_400 + 59 * 60, base),
            "resets in 2d"
        );
        // Hours + minutes, exact hour boundary, and omitted 0m remainder.
        assert_eq!(
            format_reset_in(base + 4 * 3_600 + 17 * 60, base),
            "resets in 4h 17m"
        );
        assert_eq!(format_reset_in(base + 4 * 3_600, base), "resets in 4h");
        assert_eq!(format_reset_in(base + 3_600 + 59, base), "resets in 1h");
        // Minutes-only.
        assert_eq!(format_reset_in(base + 59 * 60 + 59, base), "resets in 59m");
        assert_eq!(format_reset_in(base + 42 * 60, base), "resets in 42m");
        assert_eq!(format_reset_in(base + 60, base), "resets in 1m");
        // < 1m, 0s, negative elapsed, and extreme overflow bounds.
        assert_eq!(format_reset_in(base + 59, base), "resets soon");
        assert_eq!(format_reset_in(base + 1, base), "resets soon");
        assert_eq!(format_reset_in(base, base), "resets soon");
        assert_eq!(format_reset_in(base - 1, base), "resets soon");
        assert_eq!(format_reset_in(base - 86_400, base), "resets soon");
        assert_eq!(format_reset_in(i64::MIN, i64::MAX), "resets soon");
    }

    #[gpui::test]
    async fn workspace_plane_pill_uses_active_plane_brand_icon_not_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let make_plane = |id, kind, display_name: &str| PlaneDescriptor {
            id,
            kind,
            display_name: display_name.to_owned(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let cases = [
            (
                make_plane(
                    skarn_protocol::PlaneId::antigravity_acp(),
                    PlaneKind::AntigravityAcp,
                    "Antigravity",
                ),
                BrandId::Antigravity,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::native_skarn(),
                    PlaneKind::NativeSkarn,
                    "Skarn Native",
                ),
                BrandId::Skarn,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::claude_agent_cli(),
                    PlaneKind::ClaudeAgentCli,
                    "Claude Agent",
                ),
                BrandId::Claude,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::codex_app_server(),
                    PlaneKind::CodexAppServer,
                    "Codex",
                ),
                BrandId::OpenAi,
            ),
            (
                make_plane(
                    skarn_protocol::PlaneId::gemini_cli_acp(),
                    PlaneKind::GeminiCliAcp,
                    "Gemini CLI",
                ),
                BrandId::Gemini,
            ),
        ];
        for (plane, expected_brand) in &cases {
            assert_eq!(workspace_pill_brand(plane), *expected_brand);
            assert_eq!(workspace_pill_brand(plane), brand_for_plane(plane.kind));
        }

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(cases.iter().map(|(p, _)| p.clone()).collect(), cx);
            b.draft_plane_id = Some(skarn_protocol::PlaneId::antigravity_acp());
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-workspace-plane-icon-antigravity")
                .is_some(),
            "plane pill must render Antigravity brand icon"
        );
        assert!(vcx
            .debug_bounds("composer-workspace-plane-icon-skarn")
            .is_none());

        bridge.update(&mut vcx, |b, cx| {
            b.draft_plane_id = Some(skarn_protocol::PlaneId::codex_app_server());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-workspace-plane-icon-openai")
                .is_some(),
            "plane pill must switch to Codex/OpenAI brand icon"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn composer_suppresses_duplicate_launch_pill_and_keeps_tasks_clean(
        cx: &mut gpui::TestAppContext,
    ) {
        assert!(!task_peak_effective_streaming(true, true));
        assert!(task_peak_effective_streaming(true, false));
        assert!(!task_peak_effective_streaming(false, true));
        assert!(!should_show_task_peak_pill(
            false,
            task_peak_effective_streaming(true, true)
        ));
        assert!(should_show_task_peak_pill(
            true,
            task_peak_effective_streaming(true, true)
        ));

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let sid = SessionId::new("sess_launch_dedup").expect("sid");
        let req = skarn_protocol::RequestId::new("req_launch_dedup").expect("req");
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let mut session = make_queue_test_session(
            sid.clone(),
            Some(req),
            Some(skarn_protocol::AgentPhase::Thinking),
            agy_id.clone(),
        );
        session.launch_state = Some(skarn_protocol::PlaneLaunchStateDto {
            plane_id: agy_id.clone(),
            stage: skarn_protocol::PlaneLaunchStage::Initializing,
            started_at_ms: 1_000,
        });

        bridge.update(&mut vcx, |b, cx| {
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.snapshot.sessions = vec![session.clone()];
            b.active_session_id = Some(sid.clone());
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        // While the inline launch row is active and there are no todos,
        // the composer top-right pill stays hidden so "Starting Antigravity…" never appears twice.
        assert!(
            vcx.debug_bounds("composer-task-peek-pill").is_none(),
            "composer top-right pill must not duplicate inline startup status"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // With todos present during launch, the pill shows task progress (not "Starting ...").
        let todos = vec![
            make_hud_test_todo("1", "Inspect files", TodoStatusDto::Completed),
            make_hud_test_todo("2", "Apply patch", TodoStatusDto::InProgress),
        ];
        let summary = summarize_todos(&todos);
        assert_eq!(format_task_peak_count_label(&summary, true), "1/2");
        assert!(!format_task_peak_count_label(&summary, true).contains("Starting"));
        bridge.update(&mut vcx, |b, cx| {
            let mut with_todos = session.clone();
            with_todos.todos = todos;
            b.snapshot.sessions = vec![with_todos];
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-task-peek-pill").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // Settling clears launch state cleanly with zero animations.
        bridge.update(&mut vcx, |b, cx| {
            let mut settled = session;
            settled.launch_state = None;
            settled.active_request_id = None;
            settled.state = None;
            b.snapshot.sessions = vec![settled];
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-task-peek-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn workspace_hud_usage_observer_updates_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let active_plane_id = bridge.read_with(&vcx, |b, _| b.active_session_plane().id);
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        // Seed low-quota snapshot for active plane and verify observer key changes.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(
                PlaneUsageSnapshotDto {
                    plane_id: active_plane_id.clone(),
                    status: PlaneUsageStatus::Available,
                    groups: vec![skarn_protocol::UsageGroupDto {
                        name: None,
                        windows: vec![UsageWindowDto::new(
                            UsageWindowKind::FiveHour,
                            "5h",
                            14.0,
                            Some(67_200),
                            None,
                        )],
                    }],
                    credits_label: None,
                    plan_label: Some("pro".into()),
                    updated_at_epoch_secs: Some(60_000),
                    note: None,
                },
                cx,
            );
        });
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_before, key_after,
            "composer_observer_key must change when active plane usage updates"
        );

        // Open Workspace HUD popover, render frame, then close and assert 0 idle animations.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
            .is_some());

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(None, true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "usage HUD must settle to 0 idle animations"
        );
    }

    #[test]
    fn plane_update_pill_badge_and_version_delta_match_spec() {
        assert_eq!(plane_update_pill_token(0), None);
        assert_eq!(plane_update_pill_token(1), Some("1 update".to_owned()));
        assert_eq!(plane_update_pill_token(3), Some("3 updates".to_owned()));

        let avail = PlaneUpdateInfoDto {
            plane_id: skarn_protocol::PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: Some("1.6.4".into()),
            state: PlaneUpdateState::UpdateAvailable,
            can_self_update: true,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            available_models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        };
        assert_eq!(
            format_plane_version_delta(&avail),
            Some("1.6.3 → 1.6.4".to_owned())
        );

        let current = PlaneUpdateInfoDto {
            state: PlaneUpdateState::UpToDate,
            latest_version: Some("1.6.3".into()),
            ..avail.clone()
        };
        assert_eq!(
            format_plane_version_delta(&current),
            Some("v1.6.3".to_owned())
        );

        let claude_desc = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".into(),
            capabilities: PlaneCapabilities::default(),
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude_desc), "Claude Agent");
    }

    #[gpui::test]
    async fn workspace_hud_plane_updates_observer_busy_state_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());

        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_updates_available_count()),
            0
        );
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        let mut updates = std::collections::BTreeMap::new();
        updates.insert(
            skarn_protocol::PlaneId::antigravity_acp(),
            PlaneUpdateInfoDto {
                plane_id: skarn_protocol::PlaneId::antigravity_acp(),
                installed_version: Some("1.6.3".into()),
                latest_version: Some("1.6.4".into()),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
                models_refreshing: false,
                last_refresh_status: None,
                login_flow: None,
            },
        );
        updates.insert(
            skarn_protocol::PlaneId::claude_agent_cli(),
            PlaneUpdateInfoDto {
                plane_id: skarn_protocol::PlaneId::claude_agent_cli(),
                installed_version: Some("2.1.358".into()),
                latest_version: Some("2.1.359".into()),
                state: PlaneUpdateState::UpdateAvailable,
                can_self_update: true,
                manual_command: None,
                message: None,
                checked_at_epoch_secs: Some(60_000),
                auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                available_models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
                models_refreshing: false,
                last_refresh_status: None,
                login_flow: None,
            },
        );

        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_updates_available_count()),
            2
        );
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_before, key_after,
            "composer_observer_key must change when plane_updates change"
        );

        // Create a real session, mark it streaming on Claude Agent, and verify busy detection.
        bridge.update(&mut vcx, |b, cx| {
            b.new_session(cx);
            let sid = b.active_session_id.clone().expect("active session");
            let sess = b
                .snapshot
                .sessions
                .iter_mut()
                .find(|s| s.session_id == sid)
                .expect("session present in snapshot");
            sess.plane_id = skarn_protocol::PlaneId::claude_agent_cli();
            sess.active_request_id = Some(skarn_protocol::RequestId::new("req-busy-ui").unwrap());
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.is_plane_streaming(&skarn_protocol::PlaneId::claude_agent_cli())
        }));
        assert!(!bridge.read_with(&vcx, |b, _| {
            b.is_plane_streaming(&skarn_protocol::PlaneId::antigravity_acp())
        }));
        let key_busy = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(
            key_after, key_busy,
            "composer_observer_key must change when a plane with an update enters streaming"
        );

        // Open Workspace HUD popover with updates + busy state, draw, close, assert 0 idle.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_popover)
            .is_some());

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(None, true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "plane updater HUD must settle to 0 idle animations"
        );
    }

    #[test]
    fn two_panel_switcher_scopes_planes_providers_and_quick_search_threshold() {
        assert!(!should_show_model_quick_search(0));
        assert!(!should_show_model_quick_search(10));
        assert!(should_show_model_quick_search(11));
        assert!(should_use_narrow_single_panel(500.0));
        assert!(!should_use_narrow_single_panel(900.0));
        assert!(should_flip_flyout_left(500.0, 900.0));
        assert!(!should_flip_flyout_left(20.0, 900.0));

        // Coding plane labels strictly use "Claude Agent" (never legacy name).
        let claude_desc = PlaneDescriptor {
            id: skarn_protocol::PlaneId::claude_agent_cli(),
            kind: PlaneKind::ClaudeAgentCli,
            display_name: "Claude Agent".into(),
            capabilities: PlaneCapabilities::default(),
            available: true,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        assert_eq!(plane_display_label(&claude_desc), "Claude Agent");
        assert!(!plane_cli_hint(PlaneKind::ClaudeAgentCli).contains("Claude Code"));

        // Uninstalled coding plane exposes ZERO fabricated models and an honest hint.
        let agy_missing = PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".into(),
            capabilities: PlaneCapabilities::default(),
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let (rows, note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_missing.id.clone()),
            std::slice::from_ref(&agy_missing),
            &[],
            "nvidia",
        );
        assert!(rows.is_empty());
        assert_eq!(note.as_deref(), Some("Not installed"));
        assert_eq!(
            plane_setup_detail(PlaneKind::AntigravityAcp, true),
            "Sign in to load your Antigravity models."
        );
        assert!(plane_setup_detail(PlaneKind::AntigravityAcp, false).contains("Not installed"));

        // Installed but signed-out Antigravity shows zero legacy models and prompts sign-in.
        let agy_auth_req = PlaneDescriptor {
            available: true,
            auth_state: skarn_protocol::PlaneAuthState::AuthRequired,
            ..agy_missing.clone()
        };
        let (auth_rows, auth_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_auth_req.id.clone()),
            &[agy_auth_req],
            &[],
            "nvidia",
        );
        assert!(auth_rows.is_empty());
        assert_eq!(
            auth_note.as_deref(),
            Some("Sign in to load your Antigravity models.")
        );

        // Installed authenticated Antigravity groups live Gemini 4 / Claude 5.5 effort tiers cleanly.
        let agy_ready = PlaneDescriptor {
            available: true,
            auth_state: skarn_protocol::PlaneAuthState::Authenticated,
            models: vec![
                skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-4-hydrogen-low".into(),
                    display_name: "Gemini 4 Hydrogen".into(),
                    description: None,
                    base_id: Some("gemini-4-hydrogen".into()),
                    effort: Some("low".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
                skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-4-hydrogen-high".into(),
                    display_name: "Gemini 4 Hydrogen".into(),
                    description: None,
                    base_id: Some("gemini-4-hydrogen".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
                skarn_protocol::PlaneModelOptionDto {
                    id: "claude-sonnet-5-5-high".into(),
                    display_name: "Claude Sonnet 5.5".into(),
                    description: None,
                    base_id: Some("claude-sonnet-5-5".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                },
            ],
            ..agy_missing
        };
        let (agy_rows, agy_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Plane(agy_ready.id.clone()),
            &[agy_ready],
            &[],
            "nvidia",
        );
        assert!(agy_note.is_none());
        assert_eq!(agy_rows.len(), 2);
        let h_row = agy_rows
            .iter()
            .find(|r| r.display_name == "Gemini 4 Hydrogen")
            .expect("grouped Gemini 4 Hydrogen row");
        assert_eq!(h_row.id, "gemini-4-hydrogen-high");
        assert_eq!(h_row.effort_variants.len(), 2);
        assert!(agy_rows.iter().any(|r| r.builder_brand == BrandId::Gemini));
        assert!(agy_rows.iter().any(|r| r.builder_brand == BrandId::Claude));
        assert!(agy_rows
            .iter()
            .all(|r| !r.id.contains("2.5") && !r.id.contains("4-6")));

        // Aggregator BYOK provider (NVIDIA NIM) resolves exact model-builder logos.
        let byok_models = vec![
            skarn_protocol::ModelDto {
                id: "meta/llama-3.3-70b".into(),
                display_name: "meta/llama-3.3-70b".into(),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto::default(),
            },
            skarn_protocol::ModelDto {
                id: "nvidia/nemotron-4-340b".into(),
                display_name: "nvidia/nemotron-4-340b".into(),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto::default(),
            },
        ];
        let (nim_rows, nim_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Provider("nvidia".into()),
            &[],
            &byok_models,
            "nvidia",
        );
        assert!(nim_note.is_none());
        assert_eq!(nim_rows[0].builder_brand, BrandId::Meta);
        assert_eq!(nim_rows[1].builder_brand, BrandId::Nvidia);

        // Unconfigured BYOK provider yields zero fabricated models.
        let (ollama_rows, ollama_note) = scoped_models_for_target(
            &ModelFlyoutTarget::Provider("ollama".into()),
            &[],
            &byok_models,
            "nvidia",
        );
        assert!(ollama_rows.is_empty());
        assert!(ollama_note.is_some());
    }

    #[gpui::test]
    async fn two_panel_switcher_atomic_switch_quick_search_and_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        // Seed 12 OpenRouter models to confirm quick search renders ONLY when > 10.
        let many_models: Vec<skarn_protocol::ModelDto> = (0..12)
            .map(|i| skarn_protocol::ModelDto {
                id: format!("openai/gpt-test-{i}"),
                display_name: format!("GPT Test {i}"),
                available: true,
                context_window: Some(128_000),
                tool_capability: skarn_protocol::ToolCapabilityDto::Supported,
                supports_vision: false,
                tool_support_status: skarn_protocol::ToolSupportStatusDto::Verified,
                model_category: skarn_protocol::ModelCategoryDto::Chat,
                reasoning_capability: skarn_protocol::ReasoningCapabilityDto {
                    kind: ReasoningKindDto::Levels,
                    supported_levels: vec!["low".into(), "medium".into(), "high".into()],
                    default_level: Some("medium".into()),
                    mandatory: false,
                    supports_custom_passthrough: false,
                },
            })
            .collect();
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.bootstrap.active_provider_id = Some("openrouter".into());
                b.bootstrap.models = many_models;
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Open Level 1 + Level 2 scoped to OpenRouter (12 models -> quick search visible).
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-level1").is_some());
        assert!(vcx.debug_bounds("composer-model-level2").is_some());
        assert!(vcx.debug_bounds("composer-model-quick-search").is_some());
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // Focus a coding plane (<= 10 models -> quick search MUST be hidden).
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(
                    skarn_protocol::PlaneId::claude_agent_cli(),
                ));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-quick-search").is_none());
        // Browsing a different plane must hide the Effort bar so it cannot mutate the active model.
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());

        // First Escape closes Level 2 while keeping Level 1 open; second closes Level 1.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Model));
                assert!(v.model_flyout_target.is_none());
                v.cancel_turn(&CancelTurn, window, cx);
                assert_eq!(v.active_popover, None);
            });
        });

        // Atomic plane + model selection: switching to unavailable external plane leaves model untouched.
        let before_model = bridge.read_with(&vcx, |b, _| b.effective_model_id());
        let bad_res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(
                    skarn_protocol::PlaneId::new("nonexistent_plane").unwrap(),
                    "should-not-stick".into(),
                    cx,
                )
            })
        });
        assert!(bad_res.is_err());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.effective_model_id()),
            before_model
        );

        // Selecting a valid model on NativeSkarn succeeds atomically.
        let ok_res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(
                    skarn_protocol::PlaneId::native_skarn(),
                    "openai/gpt-test-3".into(),
                    cx,
                )
            })
        });
        assert!(ok_res.is_ok());
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.effective_model_id())
                .as_deref(),
            Some("openai/gpt-test-3")
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_plane().id),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Strict 0 idle animations once settled.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "two-panel switcher must settle to 0 idle animations"
        );
    }

    #[gpui::test]
    async fn composer_card_and_recovery_bar_fit_narrow_260px_and_320px_docks(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(360.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| ComposerView::new_compact(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open compact composer window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            bridge.update(&mut vcx, |b, cx| {
                b.new_session(cx);
                if let Some(sess) = b.snapshot.sessions.first_mut() {
                    sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                        code: "rate_limited".into(),
                        message: "Upstream rate limit hit; retry in a moment or switch models."
                            .into(),
                        retryable: true,
                        ..Default::default()
                    });
                }
                cx.notify();
            });
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

            let card = vcx.debug_bounds("composer-card").expect("composer-card");
            assert!(
                f32::from(card.left()) >= -0.5 && f32::from(card.right()) <= width + 0.5,
                "composer@{width}: card overflowed dock (card={card:?})"
            );
            if let Some(rec) = vcx.debug_bounds("composer-recovery-bar") {
                assert!(
                    f32::from(rec.left()) >= -0.5 && f32::from(rec.right()) <= width + 0.5,
                    "composer@{width}: recovery bar overflowed dock (rec={rec:?})"
                );
            }
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
                0
            );
        }
    }

    #[gpui::test]
    async fn level2_aligns_to_top_and_setup_in_settings_opens_target_plane(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        // Force Antigravity unavailable via deterministic mock metadata so no real
        // PlaneUpdater Tokio probe runs on Linux's strict headless test scheduler.
        bridge.update(&mut vcx, |b, cx| {
            let agy_missing = make_antigravity_descriptor(
                false,
                skarn_protocol::PlaneAuthState::NotInstalled,
                None,
            );
            b.set_cached_planes_for_test(vec![PlaneDescriptor::native_skarn(), agy_missing], cx);
            b.set_plane_updates_for_test(std::collections::BTreeMap::new(), cx);
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(
                    skarn_protocol::PlaneId::antigravity_acp(),
                ));
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        let l1 = vcx
            .debug_bounds("composer-model-level1")
            .expect("level1 bounds");
        let l2 = vcx
            .debug_bounds("composer-model-level2")
            .expect("level2 bounds");
        assert!(
            (f32::from(l1.top()) - f32::from(l2.top())).abs() <= 1.5,
            "level2 top ({:?}) must align cleanly with level1 top ({:?})",
            l2.top(),
            l1.top()
        );

        let setup_btn = vcx
            .debug_bounds("composer-model-setup-plane-btn")
            .expect("Set up in Settings button");
        vcx.simulate_click(setup_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert_eq!(root.read_with(&vcx, |v, _| v.active_popover), None);
        bridge.read_with(&vcx, |b, _| {
            assert!(b.settings_open);
            assert_eq!(b.settings_tab, SettingsTab::Providers);
            assert_eq!(
                b.settings_focused_plane,
                Some(skarn_protocol::PlaneId::antigravity_acp())
            );
        });
    }

    #[gpui::test]
    async fn workspace_hud_skarn_native_does_not_truncate_and_idle_footer_has_no_stray_pills(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        // Idle composer footer: zero stray capsules below context trigger or card.
        let footer = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card = footer.card.expect("card bounds");
        let row = footer.row.expect("footer row bounds");
        let context = footer.context.expect("context trigger bounds");
        assert!(f32::from(context.bottom()) <= f32::from(row.bottom()) + 0.5);
        assert!(f32::from(row.bottom()) <= f32::from(card.bottom()) + 0.5);
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        assert!(vcx.debug_bounds("composer-recovery-bar").is_none());
        assert!(root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().tasks_pill)
            .is_none());

        // Open Workspace HUD popover and verify "Skarn Native" has ample un-truncated width.
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        let hud = root.read_with(&vcx, |v, _| v.last_hud_bounds.borrow().clone());
        let pop = hud.workspace_popover.expect("workspace popover");
        let native_row = hud.skarn_native_row.expect("skarn native row");
        let native_lbl = hud.skarn_native_label.expect("skarn native label");
        assert!(
            f32::from(native_lbl.size.width) >= 64.0,
            "Skarn Native label truncated unexpectedly: width={:?} row={native_row:?} pop={pop:?}",
            native_lbl.size.width
        );
        assert!(
            f32::from(native_lbl.right()) <= f32::from(native_row.right()) + 0.5,
            "Skarn Native label overflowed row: lbl={native_lbl:?} row={native_row:?}"
        );
        // Outer popover is 336px with 1px border on each side (inner inset_0 box = 334px).
        assert!(
            f32::from(pop.size.width) >= 334.0,
            "workspace popover too narrow: width={:?} pop={pop:?}",
            pop.size.width
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    fn make_queue_test_session(
        sid: skarn_protocol::SessionId,
        active_req: Option<skarn_protocol::RequestId>,
        phase: Option<skarn_protocol::AgentPhase>,
        plane_id: skarn_protocol::PlaneId,
    ) -> skarn_protocol::AgentSessionLiveDto {
        let state = phase.map(|state| skarn_protocol::AgentStateDto {
            request_id: active_req
                .clone()
                .unwrap_or_else(|| skarn_protocol::RequestId::new("req_q_state").unwrap()),
            session_id: sid.clone(),
            turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
            state,
            tool_name: None,
        });
        skarn_protocol::AgentSessionLiveDto {
            session_id: sid,
            title: "Queue test session".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: active_req,
            active_turn_id: state.as_ref().map(|s| s.turn_id.clone()),
            state,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id,
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        }
    }

    #[gpui::test]
    async fn reply_while_running_queues_preserves_reply_and_auto_dispatches_on_clean_done(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid_1 = skarn_protocol::SessionId::new("sess_q_1").unwrap();
        let sid_2 = skarn_protocol::SessionId::new("sess_q_2").unwrap();
        let req_1 = skarn_protocol::RequestId::new("req_q_run_1").unwrap();
        let running_1 = make_queue_test_session(
            sid_1.clone(),
            Some(req_1.clone()),
            Some(skarn_protocol::AgentPhase::Thinking),
            skarn_protocol::PlaneId::native_skarn(),
        );
        let idle_2 = make_queue_test_session(
            sid_2.clone(),
            None,
            None,
            skarn_protocol::PlaneId::native_skarn(),
        );

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let sid_init = sid_1.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![running_1, idle_2];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reply_target("t_prev".into(), "Original answer text".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Follow up on step 2".into();
                c.enqueue_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);

        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.active_reply_target().is_none()));
        assert!(vcx.debug_bounds("composer-queued-prompts").is_some());
        assert!(vcx.debug_bounds("queued-prompt-row-0").is_some());
        let queued = bridge.read_with(&vcx, |b, _| b.active_queued_prompts().to_vec());
        assert_eq!(queued.len(), 1);
        assert!(queued[0].has_reply());
        assert_eq!(queued[0].text, "Follow up on step 2");

        // Switching sessions preserves each session's queue independently.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_2.clone());
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts().is_empty()));
        assert!(vcx.debug_bounds("composer-queued-prompts").is_none());

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_1.clone());
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Clean turn completion auto-dispatches head queued prompt with exact reply quote block.
        let done_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_q_test").unwrap(),
            sequence: 99,
            request_id: Some(req_1.clone()),
            workspace_id: None,
            session_id: Some(sid_1.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: req_1,
                    session_id: sid_1.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                    total_tokens: 10,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: true,
                    end_message: "Done".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone { envelope: done_env }],
                    cx,
                );
            });
        });
        draw(&mut vcx);

        let dispatched = bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone());
        assert_eq!(dispatched.len(), 1);
        assert!(
            dispatched[0].starts_with("> Replying to previous response:\n> Original answer text")
        );
        assert!(dispatched[0].ends_with("Follow up on step 2"));
    }

    #[gpui::test]
    async fn reply_steer_preserves_reply_on_steerable_turn_and_falls_back_to_queue_when_blocked(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let created = runtime
            .dispatch_result(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: Some(runtime.core_instance_id()),
                request_id: skarn_protocol::RequestId::new("req_new_steer").unwrap(),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::NewSession,
            })
            .expect("new session");
        let sid = match created {
            skarn_protocol::CommandResultDto::NewSession(ns) => ns.session_id,
            _ => panic!("expected NewSession"),
        };
        let req_id = skarn_protocol::RequestId::new("req_steer_active").unwrap();
        let rt_for_assert = runtime.clone();
        let sid_for_win = sid.clone();
        let req_for_win = req_id.clone();

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_for_win.clone(),
                                Some(req_for_win),
                                Some(skarn_protocol::AgentPhase::Thinking),
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_for_win);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // A. Steerable native turn preserves reply_to inside the steering note.
        assert!(bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reply_target("t_r1".into(), "Original reply".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.focus(window, cx);
                c.content = "Focus on tests".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_steering_notes().len()),
            1
        );
        assert!(bridge.read_with(&vcx, |b, _| b.active_steering_notes()[0].has_reply()));
        let rt_notes = rt_for_assert.queued_steering_notes(&sid);
        assert_eq!(rt_notes.len(), 1);
        assert!(rt_notes[0]
            .text
            .contains("> Replying to previous response:"));
        assert!(rt_notes[0].text.contains("Original reply"));
        assert!(rt_notes[0].text.contains("Focus on tests"));

        // B. Approval-paused turn cannot steer -> auto-enqueues into Follow-Up Queue with zero loss.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.state = Some(skarn_protocol::AgentStateDto {
                        request_id: req_id.clone(),
                        session_id: sid.clone(),
                        turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                        state: skarn_protocol::AgentPhase::AwaitingApproval,
                        tool_name: Some("write_file".into()),
                    });
                }
                b.set_reply_target("t_r2".into(), "Paused quote".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.content = "Wait check docs".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(!bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        assert!(composer.read_with(&vcx, |c, _| c.content.is_empty()));
        let queued = bridge.read_with(&vcx, |b, _| b.active_queued_prompts().to_vec());
        assert_eq!(queued.len(), 1);
        assert!(queued[0].has_reply());
        assert_eq!(queued[0].text, "Wait check docs");

        // C. Non-steerable external plane -> auto-enqueues into Follow-Up Queue with zero loss.
        let ext_plane_id = skarn_protocol::PlaneId::claude_agent_cli();
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_cached_planes_for_test(
                    vec![PlaneDescriptor {
                        id: ext_plane_id.clone(),
                        kind: PlaneKind::ClaudeAgentCli,
                        display_name: "Claude Agent".into(),
                        capabilities: PlaneCapabilities {
                            streaming: true,
                            checkpoints: false,
                            approvals: false,
                            vision: false,
                            worktrees: true,
                            steering: false,
                        },
                        available: true,
                        resolved_path: None,
                        auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                        models: Vec::new(),
                        slash_commands: Vec::new(),
                        account_label: None,
                    }],
                    cx,
                );
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.plane_id = ext_plane_id;
                    s.state = Some(skarn_protocol::AgentStateDto {
                        request_id: req_id.clone(),
                        session_id: sid.clone(),
                        turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                        state: skarn_protocol::AgentPhase::Thinking,
                        tool_name: None,
                    });
                }
                b.set_reply_target("t_r3".into(), "External quote".into(), cx);
            });
            composer.update(cx, |c, cx| {
                c.content = "Run follow-up after Claude".into();
                c.submit_current_prompt(window, cx);
            });
        });
        draw(&mut vcx);
        assert!(!bridge.read_with(&vcx, |b, _| b.can_steer_active_turn()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            2
        );
        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts()[1].has_reply()));
    }

    #[gpui::test]
    async fn cancel_active_turn_pauses_queue_and_edit_restores_text_and_reply(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let created = runtime
            .dispatch_result(skarn_protocol::RequestEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: Some(runtime.core_instance_id()),
                request_id: skarn_protocol::RequestId::new("req_new_cancel_q").unwrap(),
                workspace_id: None,
                session_id: None,
                payload: skarn_protocol::FrontendCommand::NewSession,
            })
            .expect("new session");
        let sid = match created {
            skarn_protocol::CommandResultDto::NewSession(ns) => ns.session_id,
            _ => panic!("expected NewSession"),
        };
        let req_id = skarn_protocol::RequestId::new("req_cancel_1").unwrap();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let sid_init = sid.clone();
        let req_init = req_id.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_init.clone(),
                                Some(req_init),
                                Some(skarn_protocol::AgentPhase::Thinking),
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let reply = crate::runtime_bridge::ComposerReplyTarget::new(
                    Some(sid.clone()),
                    "t_edit".into(),
                    "Quoted response".into(),
                );
                assert!(b
                    .enqueue_prompt(
                        sid.clone(),
                        "Second step".into(),
                        Some(reply),
                        Vec::new(),
                        Vec::new(),
                        Vec::new(),
                        cx,
                    )
                    .is_some());
            });
        });
        draw(&mut vcx);

        // Stop active turn + emit cancelled AgentTurnDone -> queue stays paused, never auto-fires.
        let cancel_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_cancel_q").unwrap(),
            sequence: 1,
            request_id: Some(req_id.clone()),
            workspace_id: None,
            session_id: Some(sid.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: req_id,
                    session_id: sid.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_state").unwrap(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: false,
                    end_message: "Stopped by user".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.stop_active_turn(cx);
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone {
                        envelope: cancel_env,
                    }],
                    cx,
                );
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.dispatched_prompts.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_queue_paused()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Error turn completion also keeps queue paused and does not auto-fire.
        let err_env = skarn_protocol::EventEnvelope {
            protocol_version: skarn_protocol::PROTOCOL_VERSION,
            core_instance_id: skarn_protocol::CoreInstanceId::new("core_err_q").unwrap(),
            sequence: 2,
            request_id: Some(skarn_protocol::RequestId::new("req_err_1").unwrap()),
            workspace_id: None,
            session_id: Some(sid.clone()),
            payload: skarn_protocol::FrontendEvent::AgentTurnDone(
                skarn_protocol::AgentTurnDoneDto {
                    request_id: skarn_protocol::RequestId::new("req_err_1").unwrap(),
                    session_id: sid.clone(),
                    turn_id: skarn_protocol::TurnId::new("t_q_err").unwrap(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 0,
                    approved: 0,
                    denied: 0,
                    completed: false,
                    end_message: "Provider auth error".into(),
                    model_id: Some("test/model".into()),
                    error: Some(skarn_protocol::ProtocolErrorDto::new(
                        "auth_error",
                        "Provider auth error",
                        false,
                    )),
                    context_usage: None,
                },
            ),
        };
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::TurnDone { envelope: err_env }],
                    cx,
                );
            });
        });
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.dispatched_prompts.is_empty()));
        assert!(bridge.read_with(&vcx, |b, _| b.is_active_queue_paused()));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_queued_prompts().len()),
            1
        );

        // Clicking Edit removes from queue and restores exact text + reply_to pill in composer.
        let edit_btn = vcx
            .debug_bounds("queued-prompt-edit-0")
            .expect("edit queued prompt button");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);

        assert!(bridge.read_with(&vcx, |b, _| b.active_queued_prompts().is_empty()));
        assert_eq!(
            composer.read_with(&vcx, |c, _| c.content.to_string()),
            "Second step"
        );
        let restored_reply = bridge
            .read_with(&vcx, |b, _| b.active_reply_target().cloned())
            .expect("reply restored");
        assert_eq!(restored_reply.turn_id, "t_edit");
        assert_eq!(restored_reply.full_text, "Quoted response");
        assert!(vcx.debug_bounds("composer-reply-pill").is_some());
    }

    #[gpui::test]
    async fn idle_composer_with_empty_queue_renders_zero_stray_rows_and_zero_animations(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid = skarn_protocol::SessionId::new("sess_idle_q").unwrap();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let sid_init = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(500.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![make_queue_test_session(
                                sid_init.clone(),
                                None,
                                None,
                                skarn_protocol::PlaneId::native_skarn(),
                            )];
                            b.active_session_id = Some(sid_init);
                            cx.notify();
                        });
                        *bc.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-queued-prompts").is_none());
        assert!(vcx.debug_bounds("composer-queue-paused-bar").is_none());
        assert!(vcx.debug_bounds("composer-reply-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0
        );
        let k1 = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        let k2 = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_eq!(k1, k2);
    }

    fn make_antigravity_update_info(
        auth_state: skarn_protocol::PlaneAuthState,
        account_label: Option<&str>,
        models: Vec<skarn_protocol::PlaneModelOptionDto>,
    ) -> PlaneUpdateInfoDto {
        PlaneUpdateInfoDto {
            plane_id: skarn_protocol::PlaneId::antigravity_acp(),
            installed_version: Some("1.6.5".into()),
            latest_version: Some("1.6.5".into()),
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state,
            available_models: models,
            slash_commands: Vec::new(),
            account_label: account_label.map(str::to_owned),
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        }
    }

    fn make_antigravity_descriptor(
        available: bool,
        auth_state: skarn_protocol::PlaneAuthState,
        resolved_path: Option<&str>,
    ) -> PlaneDescriptor {
        PlaneDescriptor {
            id: skarn_protocol::PlaneId::antigravity_acp(),
            kind: PlaneKind::AntigravityAcp,
            display_name: "Antigravity".into(),
            capabilities: PlaneCapabilities {
                streaming: true,
                checkpoints: false,
                approvals: true,
                vision: false,
                worktrees: true,
                steering: false,
            },
            available,
            resolved_path: resolved_path.map(str::to_owned),
            auth_state,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        }
    }

    #[gpui::test]
    async fn execution_plane_popover_transitions_cleanly_on_plane_updates_changed(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let codex_id = skarn_protocol::PlaneId::codex_app_server();
        let native_desc = PlaneDescriptor::native_skarn();
        let codex_missing = PlaneDescriptor {
            id: codex_id.clone(),
            kind: PlaneKind::CodexAppServer,
            display_name: "Codex".into(),
            capabilities: PlaneCapabilities::default(),
            available: false,
            resolved_path: None,
            auth_state: skarn_protocol::PlaneAuthState::NotInstalled,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        };
        let agy_auth_req = make_antigravity_descriptor(
            true,
            skarn_protocol::PlaneAuthState::AuthRequired,
            Some("agy"),
        );

        // Start with Antigravity AuthRequired and Codex NotInstalled.
        bridge.update(&mut vcx, |b, cx| {
            b.set_cached_planes_for_test(vec![native_desc, agy_auth_req, codex_missing], cx);
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(vcx
            .debug_bounds("composer-plane-login-btn-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-setup-btn-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-auth-required-antigravity_acp")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-install-btn-codex_app_server")
            .is_some());
        assert!(vcx
            .debug_bounds("composer-plane-setup-btn-codex_app_server")
            .is_some());

        // Transition Antigravity to Authenticated via plane_updates even with stale AuthRequired usage.
        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(
                PlaneUsageSnapshotDto {
                    plane_id: agy_id.clone(),
                    status: PlaneUsageStatus::AuthRequired,
                    groups: Vec::new(),
                    credits_label: None,
                    plan_label: None,
                    updated_at_epoch_secs: None,
                    note: Some("Run 'agy acp --login' to view quota".into()),
                },
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![skarn_protocol::PlaneModelOptionDto {
                        id: "gemini-helium-high".into(),
                        display_name: "Gemini Helium High".into(),
                        description: None,
                        base_id: Some("gemini-helium".into()),
                        effort: Some("high".into()),
                        supported_efforts: Vec::new(),
                        default_effort: None,
                    }],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_before, key_after);

        let merged = bridge
            .read_with(&vcx, |b, _| b.merged_plane(&agy_id))
            .expect("merged antigravity");
        assert!(merged.is_authenticated());
        assert!(merged.is_ready());
        assert!(!merged.is_auth_required());
        assert_eq!(
            merged.descriptor.account_label.as_deref(),
            Some("Google AI Pro · Trial")
        );
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_auth_required(&agy_id)));

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("composer-plane-login-btn-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Sign in button"
        );
        assert!(
            vcx.debug_bounds("composer-plane-setup-btn-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Set up button"
        );
        assert!(
            vcx.debug_bounds("composer-plane-auth-required-antigravity_acp")
                .is_none(),
            "Authenticated Antigravity row must hide Sign-in required badge"
        );
        assert!(
            vcx.debug_bounds("composer-plane-row-antigravity_acp")
                .is_some(),
            "Authenticated Antigravity row must remain visible and clickable"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn empty_chat_plane_and_model_switch_persists_without_ghost_session(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path.clone(),
        ));
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(960.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        *bc.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| ComposerView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let helium_model = skarn_protocol::PlaneModelOptionDto {
            id: "gemini-helium-high".into(),
            display_name: "Gemini Helium High".into(),
            description: None,
            base_id: Some("gemini-helium".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        };

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![helium_model.clone()],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });

        let key_before = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        let res = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(agy_id.clone(), "gemini-helium-high".into(), cx)
            })
        });
        assert!(res.is_ok(), "empty-chat plane+model switch must succeed");
        let key_after = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_before, key_after);

        bridge.read_with(&vcx, |b, _| {
            assert!(b.active_session_id.is_none());
            assert!(
                b.snapshot.sessions.is_empty(),
                "must not create an empty ghost session"
            );
            assert!(
                b.toasts.items().is_empty(),
                "must emit zero error/warn toasts on empty-chat plane switch"
            );
            assert_eq!(b.active_session_plane().id, agy_id);
            assert_eq!(
                b.effective_model_id().as_deref(),
                Some("gemini-helium-high")
            );
            assert_eq!(
                b.bootstrap.settings.last_execution_plane.as_deref(),
                Some("antigravity_acp")
            );
        });

        // Verify persisted fallback: AuthRequired Antigravity falls back to Skarn Native.
        bridge.update(&mut vcx, |b, cx| {
            b.draft_plane_id = None;
            b.draft_model_id = None;
            b.bootstrap.settings.last_execution_plane = Some("antigravity_acp".into());
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_session_plane().id),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Restore Authenticated and verify turn 1 session creation uses draft plane + model.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    vec![helium_model],
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.draft_model_id = Some("gemini-helium-high".into());
            b.draft_reasoning_effort = Some("high".into());
            assert_eq!(
                b.draft_create_session_args(),
                (
                    Some(agy_id.clone()),
                    Some("gemini-helium-high".into()),
                    Some("high".into()),
                ),
                "turn 1 session creation must carry draft plane, model, and effort"
            );
            b.create_session_with_isolation(WorkspaceIsolation::Direct, None, cx);
        });

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
        // Runtime persists the explicit `last_execution_plane` field in settings.json.
        let saved = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert_eq!(
            saved.last_execution_plane.as_deref(),
            Some("antigravity_acp")
        );
    }

    #[gpui::test]
    async fn isolated_antigravity_usage_renders_tier_metadata_never_prompts_login(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        // Stale AuthRequired usage snapshot must never emit `"Run 'agy acp --login' to view quota"`
        // when the plane is authenticated.
        let stale_login_snap = PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: None,
            note: Some("Run 'agy acp --login' to view quota".into()),
        };
        let msg = usage_fallback_message_for_plane(&stale_login_snap, true);
        assert_eq!(msg, "Quota meter unavailable in isolated ACP mode");
        assert!(!msg.contains("agy acp --login"));

        let tier_only_snap = PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label: None,
            plan_label: Some("Google AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(60_000),
            note: Some("Quota meter unavailable in isolated ACP mode".into()),
        };
        assert_eq!(
            usage_fallback_message_for_plane(&tier_only_snap, true),
            "Quota meter unavailable in isolated ACP mode"
        );
        assert_eq!(usage_pill_low_quota_token(&tier_only_snap), None);

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.set_plane_usage_for_test(tier_only_snap, cx);
        });

        vcx.update(|window, cx| {
            root.update(cx, |v, _cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), true);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(vcx.debug_bounds("composer-plane-usage-section").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-meta").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-fallback").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-refresh").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn plane_slash_commands_merge_filter_insert_and_submit_verbatim(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = settings_dir.path().join("settings.json");
        // Point the Antigravity binary override at a nonexistent path inside the tempdir
        // so turn 1 verifies draft-plane verbatim forwarding without spawning a live `agy`
        // subprocess or leaving `active_request_id` stuck running before turn 2.
        let missing_agy = settings_dir.path().join("missing-agy-for-test");
        std::fs::write(
            &settings_path,
            serde_json::json!({
                "_v": skarn_settings::SCHEMA_VERSION,
                "plane_binaries": {
                    "antigravity": missing_agy.to_string_lossy()
                }
            })
            .to_string(),
        )
        .expect("write test settings");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let cc = composer_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(960.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open window");

        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let slash_commands = vec![
            skarn_protocol::PlaneSlashCommand {
                name: "swarm".into(),
                description: "Run parallel agents on a shared board".into(),
                input_hint: Some("<task>".into()),
            },
            skarn_protocol::PlaneSlashCommand {
                name: "teamwork".into(),
                description: "Invoke a team of agents".into(),
                input_hint: None,
            },
            skarn_protocol::PlaneSlashCommand {
                name: "boost".into(),
                description: "Multi-agent orchestrator for complex tasks".into(),
                input_hint: None,
            },
            skarn_protocol::PlaneSlashCommand {
                name: "compact".into(),
                description: "Native ACP compact command".into(),
                input_hint: None,
            },
        ];

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            let mut info = make_antigravity_update_info(
                skarn_protocol::PlaneAuthState::Authenticated,
                Some("Google AI Pro · Trial"),
                vec![skarn_protocol::PlaneModelOptionDto {
                    id: "gemini-helium-high".into(),
                    display_name: "Gemini Helium High".into(),
                    description: None,
                    base_id: Some("gemini-helium".into()),
                    effort: Some("high".into()),
                    supported_efforts: Vec::new(),
                    default_effort: None,
                }],
            );
            info.slash_commands = slash_commands.clone();
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(agy_id.clone(), info);
            b.set_plane_updates_for_test(updates, cx);
            b.draft_plane_id = Some(agy_id.clone());
            b.draft_model_id = Some("gemini-helium-high".into());
        });

        // Typing `/` in empty chat lists Antigravity commands under the plane section header,
        // and plane `compact` overrides Skarn's built-in `compact` without duplication.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/".into();
                v.selected_range = 1..1;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Slash));
                let compact_items: Vec<_> = v
                    .slash_items
                    .iter()
                    .filter(|i| i.command == "/compact")
                    .collect();
                assert_eq!(compact_items.len(), 1);
                assert_eq!(compact_items[0].section, SlashItemSection::Plane);
                assert!(v
                    .slash_items
                    .iter()
                    .any(|i| i.command == "/swarm" && i.input_hint.as_deref() == Some("<task>")));
                assert!(v.slash_items.iter().any(|i| i.command == "/teamwork"));
                assert!(v.slash_items.iter().any(|i| i.command == "/boost"));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-slash-section-plane").is_some());
        assert!(vcx.debug_bounds("composer-slash-section-skarn").is_some());
        assert!(vcx.debug_bounds("slash-opt-command-swarm").is_some());

        // Prefix filter `/sw` ranks `swarm` first (even when descriptions contain `"switch"`),
        // `/swa` narrows strictly to `swarm`, and accepting inserts `"/swarm "` (trailing space).
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/sw".into();
                v.selected_range = 3..3;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.slash_items[0].command, "/swarm");
                v.content = "/swa".into();
                v.selected_range = 4..4;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.slash_items.len(), 1);
                assert_eq!(v.slash_items[0].command, "/swarm");
                v.accept_completion(&AcceptCompletion, window, cx);
                assert_eq!(v.content.as_ref(), "/swarm ");
                assert_eq!(v.active_popover, None);
            });
        });

        // Submitting `/swarm build X` from empty chat carries the draft Antigravity plane args
        // and forwards the prompt verbatim with zero local slash-command rejection.
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(
                b.draft_create_session_args(),
                (
                    Some(agy_id.clone()),
                    Some("gemini-helium-high".into()),
                    None
                ),
                "empty-chat send must target draft Antigravity plane and model"
            );
        });
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/swarm build X".into();
                v.selected_range = v.content.len()..v.content.len();
                v.refresh_completion_triggers(cx);
                v.send_prompt(&SendPrompt, window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.active_session_id.is_some(),
                "empty-chat send must create a session for turn 1"
            );
            assert_eq!(
                b.dispatched_prompts.last().map(String::as_str),
                Some("/swarm build X")
            );
            assert!(
                b.toasts.items().iter().all(|toast| {
                    let text = format!(
                        "{} {}",
                        toast.title,
                        toast.detail.as_deref().unwrap_or_default()
                    )
                    .to_ascii_lowercase();
                    !text.contains("slash")
                        && !text.contains("unknown command")
                        && !text.contains("could not switch execution plane")
                }),
                "plane slash command must not be rejected locally"
            );
        });

        // Active session: unknown `/custom-cmd` is forwarded verbatim without local rejection.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/custom-cmd".into();
                v.selected_range = v.content.len()..v.content.len();
                v.refresh_completion_triggers(cx);
                assert!(v.slash_items.is_empty());
                v.send_prompt(&SendPrompt, window, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(
                b.dispatched_prompts.last().map(String::as_str),
                Some("/custom-cmd")
            );
            assert!(b.toasts.items().iter().all(|toast| {
                let text = format!(
                    "{} {}",
                    toast.title,
                    toast.detail.as_deref().unwrap_or_default()
                )
                .to_ascii_lowercase();
                !text.contains("slash") && !text.contains("unknown command")
            }));
            assert_eq!(b.frame_telemetry.snapshot().active_animations, 0);
        });
    }

    #[gpui::test]
    async fn composer_observer_key_tracks_plane_slash_commands_and_retains_on_empty_refresh(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, ws.path(), 960.0, 640.0, Vec::new()).await;

        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy_id.clone());
        });
        let key_empty = bridge.read_with(&vcx, |b, _| b.composer_observer_key());

        bridge.update(&mut vcx, |b, cx| {
            let mut info = make_antigravity_update_info(
                skarn_protocol::PlaneAuthState::Authenticated,
                Some("Google AI Pro · Trial"),
                Vec::new(),
            );
            info.slash_commands = vec![skarn_protocol::PlaneSlashCommand {
                name: "swarm".into(),
                description: "Run swarm".into(),
                input_hint: None,
            }];
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(agy_id.clone(), info);
            b.set_plane_updates_for_test(updates, cx);
        });
        let key_with_cmds = bridge.read_with(&vcx, |b, _| b.composer_observer_key());
        assert_ne!(key_empty, key_with_cmds);
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.active_plane_slash_commands())
                .len(),
            1
        );

        // Empty refresh update while still Authenticated retains cached non-empty slash_commands.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::Authenticated,
                    Some("Google AI Pro · Trial"),
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert_eq!(
            bridge
                .read_with(&vcx, |b, _| b.active_plane_slash_commands())
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            vec!["swarm"]
        );

        // AuthRequired clears slash_commands immediately.
        bridge.update(&mut vcx, |b, cx| {
            let mut updates = std::collections::BTreeMap::new();
            updates.insert(
                agy_id.clone(),
                make_antigravity_update_info(
                    skarn_protocol::PlaneAuthState::AuthRequired,
                    None,
                    Vec::new(),
                ),
            );
            b.set_plane_updates_for_test(updates, cx);
        });
        assert!(bridge
            .read_with(&vcx, |b, _| b.active_plane_slash_commands())
            .is_empty());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn edit_prompt_enters_composer_edit_mode_restores_draft_and_disables_while_streaming(
        cx: &mut gpui::TestAppContext,
    ) {
        struct EditTestShell {
            transcript: Entity<crate::transcript::TranscriptView>,
            composer: Entity<ComposerView>,
        }
        impl Render for EditTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .child(self.transcript.clone()),
                    )
                    .child(self.composer.clone())
            }
        }

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let sid = skarn_protocol::SessionId::new("sess_edit_ui_1").expect("sid");
        let user_msg_id = skarn_protocol::MessageId::new("m_edit_user_1").expect("user mid");
        let asst_msg_id = skarn_protocol::MessageId::new("m_edit_asst_1").expect("asst mid");
        let session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Edit UI session".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                skarn_protocol::MessageDto {
                    message_id: user_msg_id.clone(),
                    session_id: sid.clone(),
                    role: skarn_protocol::MessageRole::User,
                    text: "Original user prompt".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                skarn_protocol::MessageDto {
                    message_id: asst_msg_id,
                    session_id: sid.clone(),
                    role: skarn_protocol::MessageRole::Assistant,
                    text: "Assistant answer".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
            queue: Vec::new(),
            subagents: Vec::new(),
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            last_error: None,
            project_path: None,
            project_name: None,
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let composer_cell_clone = composer_cell.clone();
        let sid_open = sid.clone();
        let session_for_streaming = session.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        let transcript =
                            cx.new(|cx| crate::transcript::TranscriptView::new(bridge.clone(), cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bridge_cell_clone.borrow_mut() = Some(bridge);
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| EditTestShell {
                            transcript,
                            composer,
                        })
                    },
                )
            })
            .await
            .expect("open edit test window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let bridge = bridge_cell.borrow().clone().unwrap();
        let composer = composer_cell.borrow().clone().unwrap();

        // Seed an unsent draft in the composer before clicking Edit.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "my unsent draft".into();
                v.selected_range = v.content.len()..v.content.len();
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Click Edit -> enters Composer edit mode with `Editing prompt` strip and loads prompt.
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_some());
        assert!(vcx.debug_bounds("composer-edit-cancel").is_some());
        assert!(vcx.update(|window, cx| composer.read(cx).focus_handle.is_focused(window)));
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "Original user prompt"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 2. Edit text in composer, then click Cancel -> restores unsent draft losslessly.
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "Changed draft while editing".into();
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        let cancel_btn = vcx
            .debug_bounds("composer-edit-cancel")
            .expect("cancel button bounds");
        vcx.simulate_click(cancel_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "my unsent draft"
        );

        // 3. Re-enter Edit mode and press Escape -> restores unsent draft losslessly.
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_some());
        vcx.simulate_keystrokes("escape");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            composer.read_with(&vcx, |v, _| v.content.to_string()),
            "my unsent draft"
        );

        // 4. While streaming, Edit button is disabled and clicking does not enter edit mode.
        bridge.update(&mut vcx, |b, cx| {
            let mut streaming = session_for_streaming;
            streaming.active_request_id =
                Some(skarn_protocol::RequestId::new("req_live").expect("req"));
            b.snapshot.sessions = vec![streaming];
            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
            cx.notify();
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let edit_btn = vcx
            .debug_bounds("transcript-action-edit")
            .expect("edit button bounds while streaming");
        vcx.simulate_click(edit_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-edit-pill").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_edit_target().cloned()),
            None
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn slash_popup_arrow_navigation_targets_flat_child_index_across_sections(
        cx: &mut gpui::TestAppContext,
    ) {
        let plane_cmds: Vec<skarn_protocol::PlaneSlashCommand> = (0..6)
            .map(|i| skarn_protocol::PlaneSlashCommand {
                name: format!("cmd{i}"),
                description: format!("Plane command {i}"),
                input_hint: None,
            })
            .collect();
        let items = build_slash_items_with_plane("", &[], &plane_cmds, true);
        // Child 0 = "Slash commands" header, child 1 = Plane section header,
        // children 2..=7 = 6 plane commands, child 8 = Skarn section header, child 9 = first Skarn cmd.
        assert_eq!(slash_scroll_child_index(&items, 0), 2);
        assert_eq!(slash_scroll_child_index(&items, 5), 7);
        assert_eq!(slash_scroll_child_index(&items, 6), 9);
        assert_eq!(slash_scroll_child_index(&[], 0), 0);

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let agy_open = agy_id.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            let mut agy_desc = make_antigravity_descriptor(
                                true,
                                skarn_protocol::PlaneAuthState::Authenticated,
                                Some("agy"),
                            );
                            agy_desc.slash_commands = plane_cmds;
                            b.set_cached_planes_for_test(
                                vec![PlaneDescriptor::native_skarn(), agy_desc],
                                cx,
                            );
                            b.draft_plane_id = Some(agy_open.clone());
                            cx.notify();
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open slash scroll test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let composer = composer_cell.borrow().clone().unwrap();
        let bridge = bridge_cell.borrow().clone().unwrap();

        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.content = "/".into();
                v.selected_range = 1..1;
                v.refresh_completion_triggers(cx);
                assert_eq!(v.active_popover, Some(ActivePopover::Slash));
                assert_eq!(v.completion_index, 0);
                window.focus(&v.focus_handle, cx);
            });
            window.refresh();
            let _ = window.draw(cx);
        });

        // Press Down across all plane rows into the Skarn section (past the 260px viewport).
        for _ in 0..8 {
            vcx.simulate_keystrokes("down");
        }
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(composer.read_with(&vcx, |v, _| v.completion_index), 8);
        let offset_after_down = composer.read_with(&vcx, |v, _| v.slash_popup_scroll.offset().y);
        assert!(
            offset_after_down < px(0.0),
            "expected scroll offset to advance past visible rows, got {offset_after_down:?}"
        );

        // Re-render must not snap scroll offset back to 0.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let offset_after_rerender =
            composer.read_with(&vcx, |v, _| v.slash_popup_scroll.offset().y);
        assert_eq!(offset_after_rerender, offset_after_down);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn isolated_antigravity_usage_renders_zero_percent_5h_and_weekly_windows(
        cx: &mut gpui::TestAppContext,
    ) {
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![
                    skarn_protocol::UsageWindowDto::new(
                        UsageWindowKind::FiveHour,
                        "5h",
                        0.0,
                        Some(1_798_582_517),
                        None,
                    ),
                    skarn_protocol::UsageWindowDto::new(
                        UsageWindowKind::Weekly,
                        "7d",
                        33.44,
                        Some(1_799_076_530),
                        None,
                    ),
                ],
            }],
            credits_label: None,
            plan_label: Some("Example AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(1_798_582_200),
            note: None,
        };
        let now_secs = 1_798_582_200;
        let row_5h = format_usage_window_row(&snap.groups[0].windows[0], now_secs);
        let row_7d = format_usage_window_row(&snap.groups[0].windows[1], now_secs);
        assert_eq!(row_5h, "5h · Limit reached · resets in 5m");
        assert_eq!(row_7d, "7d · 33% left · resets in 5d 17h");
        assert!(!row_5h.contains("UTC") && !row_7d.contains("UTC"));

        let bridge_cell: Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let bc = bridge_cell.clone();
        let cc = composer_cell.clone();
        let agy_open = agy_id.clone();
        let snap_open = snap.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(Bounds {
                            origin: point(px(0.0), px(0.0)),
                            size: size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            let mut agy_desc = make_antigravity_descriptor(
                                true,
                                skarn_protocol::PlaneAuthState::Authenticated,
                                Some("agy"),
                            );
                            agy_desc.account_label = Some("Example AI Pro · Trial".into());
                            b.set_cached_planes_for_test(
                                vec![PlaneDescriptor::native_skarn(), agy_desc],
                                cx,
                            );
                            b.draft_plane_id = Some(agy_open.clone());
                            b.set_plane_usage_for_test(snap_open, cx);
                        });
                        let composer = cx.new(|cx| ComposerView::new(bridge.clone(), cx));
                        *bc.borrow_mut() = Some(bridge);
                        *cc.borrow_mut() = Some(composer.clone());
                        composer
                    },
                )
            })
            .await
            .expect("open usage test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let composer = composer_cell.borrow().clone().unwrap();
        let bridge = bridge_cell.borrow().clone().unwrap();
        vcx.update(|window, cx| {
            composer.update(cx, |v, cx| {
                v.set_active_popover(Some(ActivePopover::Workspace), cx.reduce_motion());
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-plane-usage-section").is_some());
        assert!(vcx.debug_bounds("composer-plane-usage-meta").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.plane_usage(&agy_id).status),
            PlaneUsageStatus::Available
        );
        assert!(bridge
            .read_with(&vcx, |b, _| b.plane_usage(&agy_id).note)
            .is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn workspace_popover_open_refreshes_stale_usage_once_with_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let base = 1_790_000_000_i64;
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let make_snap = |updated_at: i64| PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![UsageWindowDto::new(
                    UsageWindowKind::FiveHour,
                    "5h",
                    72.0,
                    Some(updated_at + 7_200),
                    None,
                )],
            }],
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(updated_at),
            note: None,
        };

        let ws = tempfile::tempdir().expect("ws tempdir");
        init_dirty_git_workspace(ws.path());
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1024.0, 720.0, Vec::new()).await;

        // Seed authenticated Antigravity plane with a stale snapshot (> 60s old).
        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    make_antigravity_descriptor(
                        true,
                        skarn_protocol::PlaneAuthState::Authenticated,
                        Some("agy"),
                    ),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy_id.clone());
            b.set_plane_usage_for_test(make_snap(base - 61), cx);
        });
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_stale(&agy_id, base)));

        // 1. Closed -> open triggers exactly one background stale-aware refresh.
        let triggered_first = vcx.update(|window, cx| {
            let triggered = root.update(cx, |v, cx| v.open_workspace_popover_at(true, base, cx));
            window.refresh();
            let _ = window.draw(cx);
            triggered
        });
        assert!(triggered_first);
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert!(vcx.debug_bounds("composer-plane-usage-refresh").is_some());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 2. Repeated renders and calling open while already open do not re-trigger.
        let triggered_while_open = vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
            root.update(cx, |v, cx| v.open_workspace_popover_at(true, base, cx))
        });
        assert!(!triggered_while_open);

        // 3. Closing and reopening while in flight coalesces cleanly (no duplicate refresh).
        let triggered_in_flight = vcx.update(|_, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base, cx)
            })
        });
        assert!(!triggered_in_flight);

        // 4. Settling with a fresh snapshot clears refreshing state; reopening within 60s skips.
        bridge.update(&mut vcx, |b, cx| {
            b.set_plane_usage_for_test(make_snap(base), cx);
        });
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_stale(&agy_id, base + 30)));
        let triggered_fresh = vcx.update(|window, cx| {
            let triggered = root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base + 30, cx)
            });
            window.refresh();
            let _ = window.draw(cx);
            triggered
        });
        assert!(!triggered_fresh);
        assert!(!bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 5. Reopening once the 60s TTL elapses triggers a single refresh again.
        let triggered_expired = vcx.update(|_, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, true);
                v.open_workspace_popover_at(true, base + 60, cx)
            })
        });
        assert!(triggered_expired);
        assert!(bridge.read_with(&vcx, |b, _| b.is_plane_usage_refreshing(&agy_id)));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn external_plane_suppresses_no_provider_and_auto_switches_models_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let (_window, mut vcx, _root, bridge) =
            open_hud_test_window(cx, dir.path(), 1100.0, 720.0, Vec::new()).await;

        let mut agy = PlaneDescriptor::native_skarn();
        agy.id = skarn_protocol::PlaneId::antigravity_acp();
        agy.kind = PlaneKind::AntigravityAcp;
        agy.display_name = "Antigravity".into();
        agy.available = true;
        agy.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        agy.models = vec![skarn_protocol::PlaneModelOptionDto {
            id: "gemini-4-hydrogen-high".into(),
            display_name: "Gemini 4 Hydrogen (High)".into(),
            description: None,
            base_id: Some("gemini-4-hydrogen".into()),
            effort: Some("high".into()),
            supported_efforts: Vec::new(),
            default_effort: None,
        }];

        let mut claude = PlaneDescriptor::native_skarn();
        claude.id = skarn_protocol::PlaneId::claude_agent_cli();
        claude.kind = PlaneKind::ClaudeAgentCli;
        claude.display_name = "Claude Agent".into();
        claude.available = true;
        claude.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        claude.models = Vec::new();

        let mut codex = PlaneDescriptor::native_skarn();
        codex.id = skarn_protocol::PlaneId::codex_app_server();
        codex.kind = PlaneKind::CodexAppServer;
        codex.display_name = "Codex".into();
        codex.available = true;
        codex.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        codex.models = vec![skarn_protocol::PlaneModelOptionDto {
            id: "gpt-5.4".into(),
            display_name: "GPT-5.4".into(),
            description: None,
            base_id: None,
            effort: None,
            supported_efforts: Vec::new(),
            default_effort: None,
        }];

        // Set up zero BYOK keys, active external plane -> has_configured_provider() MUST be true.
        let _ = rt;
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_cached_planes_for_test(
                    vec![
                        PlaneDescriptor::native_skarn(),
                        agy.clone(),
                        claude.clone(),
                        codex.clone(),
                    ],
                    cx,
                );
                b.draft_plane_id = Some(agy.id.clone());
                b.draft_model_id = Some("gemini-4-hydrogen-high".into());
                assert!(b.has_configured_provider());
                assert_eq!(
                    b.effective_model_id().as_deref(),
                    Some("gemini-4-hydrogen-high")
                );

                // Switching Antigravity -> Claude MUST reconcile model away from Gemini.
                b.set_session_plane(claude.id.clone())
                    .expect("switch to claude");
                let claude_model = b.effective_model_id().expect("claude model");
                assert!(
                    !claude_model.contains("gemini"),
                    "stale Gemini model leaked onto Claude: {claude_model}"
                );
                assert_eq!(claude_model, "sonnet");

                // Codex model selection updates draft model cleanly.
                b.select_plane_and_model(codex.id.clone(), "gpt-5.4".into(), cx)
                    .expect("select codex model");
                assert_eq!(b.effective_model_id().as_deref(), Some("gpt-5.4"));

                // Claude evergreen aliases contain updated official names without legacy pins.
                let claude_rows = plane_model_entries(&claude);
                let ids: Vec<&str> = claude_rows.iter().map(|r| r.id.as_str()).collect();
                assert!(ids.contains(&"sonnet"));
                assert!(ids.contains(&"opus"));
                assert!(ids.contains(&"haiku"));
                assert!(ids.contains(&"fable"));
                assert!(ids.contains(&"opusplan"));
            });
        });
    }

    #[gpui::test]
    async fn model_and_workspace_popovers_dismiss_on_outside_click_and_toggle_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1100.0), px(720.0)),
        };
        let composer_cell: Rc<std::cell::RefCell<Option<Entity<ComposerView>>>> =
            Rc::new(std::cell::RefCell::new(None));
        let composer_cell_clone = composer_cell.clone();
        let _ = dir;
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        let composer = cx.new(|cx| ComposerView::new(bridge, cx));
                        *composer_cell_clone.borrow_mut() = Some(composer.clone());
                        cx.new(|_| BottomAnchoredTestShell { composer })
                    },
                )
            })
            .await
            .expect("open window");
        let root = composer_cell.borrow().clone().expect("composer");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        struct BottomAnchoredTestShell {
            composer: Entity<ComposerView>,
        }
        impl Render for BottomAnchoredTestShell {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .child(self.composer.clone())
            }
        }

        // 1. Model selector ("Plane & Provider") popover: open, toggle closed, reopen, outside-click dismiss.
        let model_trigger = vcx
            .debug_bounds("composer-model-trigger")
            .expect("model trigger bounds");
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking model trigger while open must toggle closed"
        );
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        vcx.simulate_click(point(px(16.0), px(16.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking outside model popover must dismiss it"
        );

        // 1b. Clicking inside level1/level2 keeps Model popover open; clicking inside
        // composer (card padding, input area, sibling pills) immediately dismisses it.
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Model)
        );
        if let Some(l1) = vcx.debug_bounds("composer-model-level1") {
            let inside_l1 = point(l1.left() + px(12.0), l1.top() + px(12.0));
            vcx.simulate_mouse_down(inside_l1, MouseButton::Left, gpui::Modifiers::none());
            vcx.simulate_mouse_up(inside_l1, MouseButton::Left, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model),
                "clicking inside level1 panel must keep model popover open"
            );
        }
        if let Some(l2) = vcx.debug_bounds("composer-model-level2") {
            let inside_l2 = point(l2.left() + px(12.0), l2.top() + px(12.0));
            vcx.simulate_mouse_down(inside_l2, MouseButton::Left, gpui::Modifiers::none());
            vcx.simulate_mouse_up(inside_l2, MouseButton::Left, gpui::Modifiers::none());
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            assert_eq!(
                root.read_with(&vcx, |v, _| v.active_popover),
                Some(ActivePopover::Model),
                "clicking inside level2 panel must keep model popover open"
            );
        }
        let footer_b = root.read_with(&vcx, |v, _| v.last_footer_bounds.borrow().clone());
        let card_b = footer_b.card.expect("composer-card bounds");
        let l1_b = root.read_with(&vcx, |v, _| v.model_level1_bounds.get());
        let l2_b = root.read_with(&vcx, |v, _| v.model_level2_bounds.get());
        let inside_composer_pt = footer_b
            .attach
            .map(|b| b.center())
            .or_else(|| {
                footer_b
                    .input_area
                    .map(|b| point(b.right() - px(16.0), b.center().y))
            })
            .unwrap_or_else(|| point(card_b.right() - px(16.0), card_b.bottom() - px(16.0)));
        assert!(
            !l1_b.is_some_and(|b| b.contains(&inside_composer_pt))
                && !l2_b.is_some_and(|b| b.contains(&inside_composer_pt)),
            "probe point must lie inside composer but outside model panels"
        );
        vcx.simulate_mouse_down(
            inside_composer_pt,
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        vcx.simulate_mouse_up(
            inside_composer_pt,
            MouseButton::Left,
            gpui::Modifiers::none(),
        );
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking inside composer (outside model panels) must dismiss model popover"
        );

        // Also verify clicking the composer input trough directly dismisses Model popover.
        vcx.simulate_click(model_trigger.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let input_b = root
            .read_with(&vcx, |v, _| v.last_footer_bounds.borrow().input_area)
            .expect("composer input bounds");
        let input_right = point(input_b.right() - px(12.0), input_b.center().y);
        vcx.simulate_mouse_down(input_right, MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(input_right, MouseButton::Left, gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking composer textarea inside composer must dismiss model popover"
        );

        // 2. EXECUTION PLANE popover: open, toggle closed, reopen, outside-click dismiss.
        let ws_pill = root
            .read_with(&vcx, |v, _| v.last_hud_bounds.borrow().workspace_pill)
            .expect("workspace pill bounds");
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking workspace pill while open must toggle closed"
        );
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            Some(ActivePopover::Workspace)
        );
        vcx.simulate_click(point(px(16.0), px(16.0)), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.active_popover),
            None,
            "clicking outside EXECUTION PLANE popover must dismiss it"
        );
    }

    #[gpui::test]
    async fn folderless_workspace_allows_auto_and_autopilot_permission_modes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, dir.path(), 1100.0, 720.0, Vec::new()).await;

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.close_folder(cx);
                assert!(b.is_scratch_mode());
                assert!(b.set_permission_mode(AgentModeDto::Auto, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Auto);
                assert!(b.set_permission_mode(AgentModeDto::Autopilot, cx));
                assert_eq!(b.permission_mode, AgentModeDto::Autopilot);
            });
        });
        assert_eq!(
            root.read_with(&vcx, |v, _| v.pending_trust_prompt_mode),
            None
        );
    }

    #[gpui::test]
    async fn reasoning_effort_picker_and_reconciliation_across_planes(
        cx: &mut gpui::TestAppContext,
    ) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let (_window, mut vcx, root, bridge) =
            open_hud_test_window(cx, ws.path(), 1100.0, 720.0, Vec::new()).await;

        let mut agy = PlaneDescriptor::native_skarn();
        agy.id = skarn_protocol::PlaneId::antigravity_acp();
        agy.kind = PlaneKind::AntigravityAcp;
        agy.display_name = "Antigravity".into();
        agy.available = true;
        agy.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        agy.models = vec![
            skarn_protocol::PlaneModelOptionDto {
                id: "gemini-4-hydrogen-low".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("low".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "gemini-4-hydrogen-high".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            },
        ];

        let mut claude = PlaneDescriptor::native_skarn();
        claude.id = skarn_protocol::PlaneId::claude_agent_cli();
        claude.kind = PlaneKind::ClaudeAgentCli;
        claude.display_name = "Claude Agent".into();
        claude.available = true;
        claude.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        claude.models = Vec::new();

        let mut codex = PlaneDescriptor::native_skarn();
        codex.id = skarn_protocol::PlaneId::codex_app_server();
        codex.kind = PlaneKind::CodexAppServer;
        codex.display_name = "Codex".into();
        codex.available = true;
        codex.auth_state = skarn_protocol::PlaneAuthState::Authenticated;
        codex.models = vec![
            skarn_protocol::PlaneModelOptionDto {
                id: "gpt-6.3-astra".into(),
                display_name: "GPT-6.3-Astra".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                    "ultra".into(),
                    "persistent".into(),
                ],
                default_effort: Some("low".into()),
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "gpt-6-luna".into(),
                display_name: "GPT-6-Luna".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: vec![
                    "low".into(),
                    "medium".into(),
                    "high".into(),
                    "xhigh".into(),
                    "max".into(),
                ],
                default_effort: Some("medium".into()),
            },
            skarn_protocol::PlaneModelOptionDto {
                id: "codex-plain".into(),
                display_name: "Codex Plain".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: Vec::new(),
                default_effort: None,
            },
        ];

        bridge.update(&mut vcx, |b, cx| {
            b.active_session_id = None;
            b.snapshot.sessions.clear();
            b.set_cached_planes_for_test(
                vec![
                    PlaneDescriptor::native_skarn(),
                    agy.clone(),
                    claude.clone(),
                    codex.clone(),
                ],
                cx,
            );
            b.draft_plane_id = Some(agy.id.clone());
            b.draft_model_id = Some("gemini-4-hydrogen-high".into());
        });

        // Antigravity: slug-grouped pills render, generic inline effort bar stays hidden.
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.open_model_switcher_default(window, cx);
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(agy.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.active_reasoning_effort()),
            None
        );

        // Antigravity -> Claude: reconciles to Claude's default ("medium") and renders effort bar.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.set_session_plane(claude.id.clone())
                    .expect("switch to claude");
                assert_eq!(b.effective_model_id().as_deref(), Some("sonnet"));
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("medium"));
                cx.notify();
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(claude.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // User picks `xhigh` on Claude -> remembered for `(claude, sonnet)`.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reasoning_effort(Some("xhigh".into()), cx);
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("xhigh"));
            });
        });

        // Claude -> Codex (`gpt-6.3-astra`): reconciles to Codex's default ("low") and renders picker.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(codex.id.clone(), "gpt-6.3-astra".into(), cx)
                    .expect("switch to codex");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("low"));
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(codex.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_some());

        // Selecting `ultra` on `gpt-6.3-astra` is preserved, then switching to `gpt-6-luna`
        // (which omits `ultra`) reconciles to `gpt-6-luna`'s default ("medium").
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_reasoning_effort(Some("ultra".into()), cx);
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("ultra"));

                b.select_plane_and_model(codex.id.clone(), "gpt-6-luna".into(), cx)
                    .expect("switch to gpt-6-luna");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("medium"));

                // Back to `gpt-6.3-astra` restores remembered `ultra`.
                b.select_plane_and_model(codex.id.clone(), "gpt-6.3-astra".into(), cx)
                    .expect("switch back to gpt-6.3-astra");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("ultra"));

                // Back to Claude restores remembered `xhigh`.
                b.set_session_plane(claude.id.clone())
                    .expect("switch back to claude");
                assert_eq!(b.active_reasoning_effort().as_deref(), Some("xhigh"));
            });
        });

        // A model with zero advertised effort control cleanly hides the bar and resolves to None.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                b.select_plane_and_model(codex.id.clone(), "codex-plain".into(), cx)
                    .expect("switch to codex-plain");
                assert_eq!(b.active_reasoning_effort(), None);
            });
            root.update(cx, |v, _cx| {
                v.model_flyout_target = Some(ModelFlyoutTarget::Plane(codex.id.clone()));
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("composer-model-effort-bar").is_none());
        vcx.update(|window, cx| {
            root.update(cx, |v, cx| {
                v.set_active_popover(None, cx.reduce_motion());
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }
}
