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

fn current_epoch_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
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

mod attachments;
mod context_indicator;
mod permission_popover;
mod queue_strips;
mod slash_popup;
mod workspace_hud;

#[cfg(test)]
use workspace_hud::*;

#[cfg(test)]
mod tests;
