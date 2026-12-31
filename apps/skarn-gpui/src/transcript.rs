//! Studio v3 Virtualized Scrollable Transcript (`gpui::list` + flush right scrollbar).
//!
//! Renders:
//! - User prompts and rich GFM Markdown assistant responses (headings, bold/italic/strike,
//!   inline `CommitMono` code pills, blockquotes, lists, task lists, GFM tables,
//!   and syntax-highlighted fenced code blocks with 1-click Copy)
//! - Message-level **Copy response** action on hover for assistant turns
//! - Collapsed `TurnWorkSummary` row respecting `Normal` / `Thinking` / `Verbose` / `Summary`
//! - Inline Approval Cards visibly outside collapsed drawers (`Approve` / `Deny`)
//! - First-run onboarding `StudioCallout` when zero providers are configured

use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    actions, canvas, div, img, list, prelude::*, px, radians, AnyElement, App, ClipboardItem,
    Context, DispatchPhase, Entity, FocusHandle, FollowMode, FontWeight, KeyBinding, ListAlignment,
    ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, Pixels, Point,
    Render, ScrollDelta, ScrollEvent, SharedString, Task, Transformation, Window,
};
use skarn_protocol::{
    ApprovalNeededDto, DecisionDto, DecisionPromptDto, MessageImageAttachmentDto, RiskLevelDto,
    SessionId, SubagentPolicyDto, SubagentTerminalStatus, TurnId,
};

use crate::image_attachments::{format_byte_size, preview_from_message_dto};
use crate::image_preview_window::{open_image_preview_window, PreviewImageData};
use crate::markdown::{
    clamp_to_char_boundary, estimate_rendered_block_byte_len, extract_markdown_blocks_plain_text,
    extract_referenced_local_paths, normalize_local_file_candidate, point_distance_px,
    render_cached_markdown_blocks, render_single_cached_markdown_block, split_top_level_blocks,
    unclosed_code_fence_marker, MarkdownBlockCache, MarkdownRenderOptions, OpenFileChipCallback,
    ResolveFileChipCallback, RunCodeCallback, SelectableBlockGeometry, SelectableBlockRegistry,
    SelectableText, SelectionContext, TailFadeContext, ToggleWrapCallback,
    SELECTION_DRAG_THRESHOLD_PX,
};
use crate::media_preview::{
    drop_render_image, drop_render_image_in_window, is_image_preview_path, is_pdf_path,
    load_decoded_image_from_path, BoundedMediaImageCache, DecodedMediaImage, PREVIEW_MAX_EDGE_PX,
    THUMBNAIL_MAX_EDGE_PX, TRANSCRIPT_THUMB_CACHE_CAPACITY,
};
use crate::question_card::{render_answered_receipt, QuestionCardView};
use crate::runtime_bridge::{
    build_transcript_items_with_timings, compute_tool_line_delta, extract_structured_plan,
    extract_subagent_id_from_tool_result, format_file_size_bytes, leaf_filename, now_unix_ms,
    parse_spawn_subagent_args, ComposerWorkMode, FilePreviewMode, PlanCardData, RuntimeBridge,
    SettingsTab, SubagentCardState, ToolWorkItem, TranscriptItem, TranscriptViewMode,
    TurnWorkSummaryData, WorkStep,
};
use crate::stream_pacer::{StreamPacer, FINISH_DRAIN_MAX_SECS};
use crate::theme::{
    concentric_radius, lh_prose, lh_ui, tabular_nums, StudioTheme, FONT_MONO, FONT_UI, RADIUS_1,
    RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM, SPACE_1, SPACE_2, SPACE_3, SPACE_4, SPACE_5,
    SPACE_6, SPACE_HALF, TYPE_BADGE, TYPE_BODY, TYPE_COMPACT, TYPE_HEADING, TYPE_META, TYPE_UI,
};
use crate::ui::motion::{FrameTickClock, SpringConfig, SpringValue};
use crate::ui::{
    context_menu::{open_file_externally, reveal_in_file_explorer},
    elapsed_secs_since_ms, format_launch_meta, icon, launch_title, studio_tooltip,
    AgentLaunchEmblem, ButtonVariant, CalloutTone, ContextMenuEntry, ContextMenuItem,
    MonolithIndicator, MonolithState, StudioButton, StudioCallout, StudioContextMenu, StudioIcon,
    StudioTextInput, ICON_MD, ICON_SM, ICON_XL, ICON_XS,
};

actions!(transcript_search, [SearchPrev, SearchNext, SearchClose]);
actions!(transcript_view, [TranscriptCopy, TranscriptClearSelection]);

/// One endpoint inside the virtualized transcript's selectable byte space.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct TranscriptSelectionPoint {
    pub item_ix: usize,
    pub byte_offset: usize,
}

/// Active anchor..head selection spanning one or more transcript items.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TranscriptSelection {
    pub anchor: TranscriptSelectionPoint,
    pub head: TranscriptSelectionPoint,
}

impl TranscriptSelection {
    /// Return `(start, end)` ordered monotonically by `(item_ix, byte_offset)`.
    pub fn normalized(self) -> (TranscriptSelectionPoint, TranscriptSelectionPoint) {
        if self.anchor <= self.head {
            (self.anchor, self.head)
        } else {
            (self.head, self.anchor)
        }
    }

    pub fn is_empty(self) -> bool {
        self.anchor == self.head
    }
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Expand `byte_offset` to the surrounding word/identifier, whitespace, or punctuation run.
pub fn word_bounds_around(text: &str, byte_offset: usize) -> Range<usize> {
    if text.is_empty() {
        return 0..0;
    }
    let idx = clamp_to_char_boundary(text, byte_offset);
    let target = text[idx..]
        .chars()
        .next()
        .or_else(|| text[..idx].chars().next_back());
    let Some(target_char) = target else {
        return 0..0;
    };
    let match_word = is_word_char(target_char);
    let match_ws = target_char.is_whitespace();
    let in_class = |c: char| -> bool {
        if match_word {
            is_word_char(c)
        } else if match_ws {
            c.is_whitespace()
        } else {
            !is_word_char(c) && !c.is_whitespace()
        }
    };

    let mut start = idx;
    let mut end = idx;
    for (bi, ch) in text[..idx].char_indices().rev() {
        if in_class(ch) {
            start = bi;
        } else {
            break;
        }
    }
    for (bi, ch) in text[idx..].char_indices() {
        if in_class(ch) {
            end = idx + bi + ch.len_utf8();
        } else {
            break;
        }
    }
    start..end
}

pub fn register_transcript_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("shift-enter", SearchPrev, Some("TranscriptSearch")),
        KeyBinding::new("enter", SearchNext, Some("TranscriptSearch")),
        KeyBinding::new("escape", SearchClose, Some("TranscriptSearch")),
        KeyBinding::new("ctrl-c", TranscriptCopy, Some("Transcript")),
        KeyBinding::new("cmd-c", TranscriptCopy, Some("Transcript")),
        KeyBinding::new("escape", TranscriptClearSelection, Some("Transcript")),
    ]);
}

pub type SearchDismissCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Collect ordered indices of transcript items matching `query` (case-insensitive substring).
pub fn find_transcript_matches(items: &[TranscriptItem], query: &str) -> Vec<usize> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for (idx, item) in items.iter().enumerate() {
        let matched = match item {
            TranscriptItem::UserMessage { text, .. } => text.to_ascii_lowercase().contains(&q),
            TranscriptItem::AssistantTurn {
                prose, work, error, ..
            } => {
                prose.to_ascii_lowercase().contains(&q)
                    || error
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(&q))
                    || work.as_deref().is_some_and(|w| {
                        w.thought.to_ascii_lowercase().contains(&q)
                            || w.interim_narrations
                                .iter()
                                .any(|n| n.to_ascii_lowercase().contains(&q))
                            || w.tools.iter().any(|t| {
                                t.tool_name.to_ascii_lowercase().contains(&q)
                                    || t.target_hint().to_ascii_lowercase().contains(&q)
                                    || t.result_summary
                                        .as_deref()
                                        .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                            })
                    })
            }
            TranscriptItem::AssistantWork { work, .. } => {
                work.thought.to_ascii_lowercase().contains(&q)
                    || work
                        .interim_narrations
                        .iter()
                        .any(|n| n.to_ascii_lowercase().contains(&q))
                    || work.tools.iter().any(|t| {
                        t.tool_name.to_ascii_lowercase().contains(&q)
                            || t.target_hint().to_ascii_lowercase().contains(&q)
                            || t.result_summary
                                .as_deref()
                                .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                    })
            }
            TranscriptItem::AssistantReasoningStep { text, .. } => {
                text.to_ascii_lowercase().contains(&q)
            }
            TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                raw_markdown.to_ascii_lowercase().contains(&q)
            }
            TranscriptItem::AssistantFooter { error, work, .. } => {
                error
                    .as_deref()
                    .is_some_and(|e| e.to_ascii_lowercase().contains(&q))
                    || work.as_deref().is_some_and(|w| {
                        w.file_changes
                            .iter()
                            .any(|f| f.path.to_ascii_lowercase().contains(&q))
                    })
            }
            TranscriptItem::ApprovalCard { approval, .. } => {
                approval.tool_name.to_ascii_lowercase().contains(&q)
                    || approval.path_or_command.to_ascii_lowercase().contains(&q)
                    || approval.plan.as_ref().is_some_and(|p| {
                        p.summary
                            .as_deref()
                            .is_some_and(|s| s.to_ascii_lowercase().contains(&q))
                            || p.steps.iter().any(|s| s.to_ascii_lowercase().contains(&q))
                    })
            }
            TranscriptItem::UserQuestionCard { question, .. } => {
                question.path_or_command.to_ascii_lowercase().contains(&q)
                    || question.prompt.as_ref().is_some_and(|p| match p {
                        DecisionPromptDto::Question {
                            header,
                            question: prompt_text,
                            options,
                            ..
                        } => {
                            header
                                .as_deref()
                                .is_some_and(|h| h.to_ascii_lowercase().contains(&q))
                                || prompt_text.to_ascii_lowercase().contains(&q)
                                || options
                                    .iter()
                                    .any(|o| o.label.to_ascii_lowercase().contains(&q))
                        }
                    })
            }
        };
        if matched {
            hits.push(idx);
        }
    }
    hits
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum LiveThinkingMode {
    /// Default: calm 1-line header (`Working · Xs` with active indicator + chevron
    /// while streaming; settled summary header when done). Zero multi-line preview box.
    #[default]
    Collapsed,
    /// Expanded into a single height-bounded (`max_h(320px)`) matte card with a sticky
    /// non-scrolling header and an internal scrollable prose well (zero outer `ListState`
    /// row explosion or fake line numbers).
    Expanded,
}

impl LiveThinkingMode {
    const fn next(self) -> Self {
        match self {
            Self::Collapsed => Self::Expanded,
            Self::Expanded => Self::Collapsed,
        }
    }
}

const USER_PROMPT_CLAMP_MAX_LINES: usize = 6;
const USER_PROMPT_CLAMP_MAX_CHARS: usize = 460;
const USER_PROMPT_PREVIEW_LINES: usize = 7;
const STATUS_SWEEP_PERIOD_SECS: f32 = 1.8;

/// Return `Some(clamped_preview)` when a user prompt exceeds `> 6` newlines or
/// `> 460` characters, slicing strictly at UTF-8 char boundaries.
fn clamp_user_prompt_preview(text: &str) -> Option<String> {
    let newline_count = text.bytes().filter(|&b| b == b'\n').count();
    let char_count = text.chars().count();
    if newline_count <= USER_PROMPT_CLAMP_MAX_LINES && char_count <= USER_PROMPT_CLAMP_MAX_CHARS {
        return None;
    }

    let mut end_byte = text.len();
    if newline_count >= USER_PROMPT_PREVIEW_LINES {
        let mut seen = 0usize;
        for (bi, b) in text.bytes().enumerate() {
            if b == b'\n' {
                seen += 1;
                if seen == USER_PROMPT_PREVIEW_LINES {
                    end_byte = bi;
                    break;
                }
            }
        }
    }
    let line_clipped = &text[..end_byte];
    let final_slice = if line_clipped.chars().count() > USER_PROMPT_CLAMP_MAX_CHARS {
        let char_end = line_clipped
            .char_indices()
            .nth(USER_PROMPT_CLAMP_MAX_CHARS)
            .map(|(bi, _)| bi)
            .unwrap_or(line_clipped.len());
        let prefix = &line_clipped[..char_end];
        let safe_cut = prefix
            .rfind(char::is_whitespace)
            .filter(|&pos| char_end.saturating_sub(pos) <= 80 && pos > 0)
            .unwrap_or(char_end);
        prefix[..safe_cut].trim_end()
    } else {
        line_clipped.trim_end()
    };

    if final_slice.len() >= text.trim_end().len() {
        return None;
    }
    Some(format!("{final_slice}…"))
}

/// Gentle sine luminance pulse between `ink_muted` and `ink_primary` (~1.8s period).
fn status_sweep_color(t: StudioTheme, phase_secs: f32) -> gpui::Rgba {
    let wave = 0.5 - 0.5 * (phase_secs * (std::f32::consts::TAU / STATUS_SWEEP_PERIOD_SECS)).cos();
    gpui::Rgba {
        r: t.ink_muted.r + (t.ink_primary.r - t.ink_muted.r) * wave,
        g: t.ink_muted.g + (t.ink_primary.g - t.ink_muted.g) * wave,
        b: t.ink_muted.b + (t.ink_primary.b - t.ink_muted.b) * wave,
        a: t.ink_muted.a + (t.ink_primary.a - t.ink_muted.a) * wave,
    }
}

/// Split `Working · Xs · <verb>` so only the single active working verb sweeps.
fn split_active_status_label(label: &str) -> (&str, &str) {
    let sep = " · ";
    if label.starts_with("Working · ") {
        let mut matches = label.match_indices(sep);
        if let (Some(_), Some((pos, _))) = (matches.next(), matches.next()) {
            let split = pos + sep.len();
            return (&label[..split], &label[split..]);
        }
    }
    if let Some(pos) = label.rfind(sep) {
        let split = pos + sep.len();
        (&label[..split], &label[split..])
    } else {
        ("", label)
    }
}

/// Flatten newlines and tabs so single-line status/tool rows always ellipsize cleanly.
fn single_line_tool_hint(text: &str) -> String {
    if text.contains('\n') || text.contains('\r') || text.contains('\t') {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        text.to_string()
    }
}

fn tool_row_icon(tool: &ToolWorkItem) -> StudioIcon {
    if tool.policy_blocked || tool.is_err {
        return StudioIcon::Error;
    }
    match tool.tool_name.as_str() {
        "edit_file" | "write_file" | "apply_patch" => StudioIcon::Edit,
        "read_file" | "read" | "view_file" => StudioIcon::File,
        "list_dir" | "list_directory" | "find_files" | "glob" | "read_dir" => StudioIcon::Files,
        "search" | "grep" | "grep_search" | "search_files" | "ripgrep" | "web_search"
        | "search_web" | "fetch_url" | "web_fetch" => StudioIcon::Search,
        "bash" | "run_command" | "shell" | "execute" | "exec" | "terminal" => StudioIcon::Terminal,
        _ => StudioIcon::Code,
    }
}

fn tool_group_icon(tools: &[&ToolWorkItem], is_edit_group: bool) -> StudioIcon {
    if is_edit_group {
        return StudioIcon::Diff;
    }
    let mut saw_read = false;
    let mut saw_search = false;
    let mut saw_cmd = false;
    let mut saw_other = false;
    for tool in tools {
        match classify_completed_tool(tool) {
            Some(ToolActivityCategory::Read) => saw_read = true,
            Some(ToolActivityCategory::Search) => saw_search = true,
            Some(ToolActivityCategory::Command) => saw_cmd = true,
            Some(ToolActivityCategory::Edit) | Some(ToolActivityCategory::Other) | None => {
                saw_other = true;
            }
        }
    }
    let kinds = usize::from(saw_read)
        + usize::from(saw_search)
        + usize::from(saw_cmd)
        + usize::from(saw_other);
    if kinds == 1 {
        if saw_cmd {
            StudioIcon::Terminal
        } else if saw_search {
            StudioIcon::Search
        } else if saw_read {
            StudioIcon::File
        } else {
            StudioIcon::Files
        }
    } else {
        StudioIcon::Files
    }
}

/// Post-layout scrollbar thumb geometry computed directly after `gpui::list` prepaint.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct ScrollbarThumbGeometry {
    pub show: bool,
    pub top: f32,
    pub height: f32,
    pub fraction: f32,
}

/// Compute scrollbar thumb placement without two-frame oscillation.
/// While `live_follow == true`, `fraction` is pinned strictly to `1.0` so the thumb
/// remains flush at the bottom edge on every layout pass during multi-line streaming wraps.
pub(crate) fn compute_scrollbar_thumb(
    viewport_h: f32,
    raw_max_offset: f32,
    current_offset: f32,
    live_follow: bool,
    prev_vp_h: f32,
    prev_max_offset: f32,
) -> (ScrollbarThumbGeometry, f32) {
    let vp_h = viewport_h.max(0.0);
    let raw_max = raw_max_offset.max(0.0);
    let same_vp = (vp_h - prev_vp_h).abs() <= 0.5 && prev_vp_h > 0.0;
    // Guard against provisional `ListItem::Unmeasured` (0px) dips immediately after
    // `ListState::splice` replaces a measured tail block during live streaming.
    let effective_max = if live_follow && same_vp && raw_max < prev_max_offset {
        prev_max_offset
    } else {
        raw_max
    };
    if effective_max <= 1.0 || vp_h <= 0.0 {
        return (ScrollbarThumbGeometry::default(), effective_max);
    }
    let fraction = if live_follow {
        1.0
    } else {
        (current_offset / effective_max).clamp(0.0, 1.0)
    };
    let total_h = vp_h + effective_max;
    let thumb_h = ((vp_h * vp_h / total_h).max(28.0)).min(vp_h);
    let thumb_top = ((vp_h - thumb_h) * fraction).max(0.0);
    (
        ScrollbarThumbGeometry {
            show: true,
            top: thumb_top,
            height: thumb_h,
            fraction,
        },
        effective_max,
    )
}

/// Cached resolved workspace file metadata `(rel_path, canonical_abs_path, size_bytes)`.
type ResolvedWorkspaceFile = (String, std::path::PathBuf, u64);

/// Cached workspace path canonicalization keyed by `(workspace_root, file_tree_revision)`.
/// Eliminates blocking UI-thread `std::fs::canonicalize` syscalls during 120 FPS rendering.
struct FileResolveCache {
    ws_root: Option<String>,
    canonical_root: Option<std::path::PathBuf>,
    tree_rev: u64,
    entries: HashMap<String, Option<ResolvedWorkspaceFile>>,
}

impl FileResolveCache {
    fn new() -> Self {
        Self {
            ws_root: None,
            canonical_root: None,
            tree_rev: u64::MAX,
            entries: HashMap::new(),
        }
    }

    fn sync_root(&mut self, ws_root: Option<String>, tree_rev: u64) {
        if self.ws_root != ws_root || self.tree_rev != tree_rev {
            self.canonical_root = ws_root
                .as_deref()
                .and_then(|root| std::fs::canonicalize(root).ok());
            self.ws_root = ws_root;
            self.tree_rev = tree_rev;
            self.entries.clear();
        }
    }

    fn resolve(&mut self, raw: &str) -> Option<String> {
        self.resolve_with_meta(raw).map(|(rel, _, _)| rel)
    }

    fn resolve_with_meta(&mut self, raw: &str) -> Option<ResolvedWorkspaceFile> {
        if let Some(cached) = self.entries.get(raw) {
            return cached.clone();
        }
        let result = self.compute(raw);
        if self.entries.len() >= 512 {
            self.entries.clear();
        }
        self.entries.insert(raw.to_string(), result.clone());
        result
    }

    fn compute(&self, raw: &str) -> Option<ResolvedWorkspaceFile> {
        let root = self.canonical_root.as_ref()?;
        let path_part = normalize_local_file_candidate(raw)?;
        let candidate = std::path::Path::new(&path_part);
        let joined = if candidate.is_absolute() {
            candidate.to_path_buf()
        } else {
            root.join(candidate)
        };
        let canonical = std::fs::canonicalize(&joined).ok()?;
        if !canonical.starts_with(root) || !canonical.is_file() {
            return None;
        }
        let size_bytes = std::fs::metadata(&canonical).ok()?.len();
        let rel = canonical.strip_prefix(root).ok()?;
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        (!rel_str.is_empty()).then_some((rel_str, canonical, size_bytes))
    }
}

pub struct TranscriptView {
    bridge: Entity<RuntimeBridge>,
    in_editor: bool,
    list_state: ListState,
    last_session_id: Option<SessionId>,
    last_transcript_epoch: u64,
    last_delta_seq: u64,
    last_theme_variant: crate::theme::ThemeVariant,
    last_view_mode: TranscriptViewMode,
    last_has_provider: bool,
    last_answered_count: usize,
    last_timer_whole_secs: Option<u64>,
    cached_items: Rc<Vec<TranscriptItem>>,
    last_item_count: usize,
    live_follow: bool,
    live_follow_shared: Rc<Cell<bool>>,
    last_scrollbar_state: Rc<Cell<(f32, f32)>>,
    last_painted_scrollbar: Rc<Cell<ScrollbarThumbGeometry>>,
    file_resolve_cache: std::sync::Arc<std::sync::Mutex<FileResolveCache>>,
    md_on_copy_code: crate::markdown::CopyCodeCallback,
    md_on_run_code: RunCodeCallback,
    md_on_toggle_wrap: ToggleWrapCallback,
    md_resolve_file_path: ResolveFileChipCallback,
    md_on_open_file: OpenFileChipCallback,
    md_on_code_menu: crate::markdown::CodeBlockContextMenuCallback,
    last_scroll_was_down: std::rc::Rc<std::cell::Cell<bool>>,
    md_cache: MarkdownBlockCache,
    wrapped_code_blocks: HashSet<String>,
    expanded_turns: HashSet<String>,
    expanded_tool_groups: HashSet<String>,
    expanded_user_prompts: HashSet<String>,
    expanded_artifact_strips: HashSet<String>,
    confirming_undo_turn: Option<String>,
    live_thinking_modes: HashMap<String, LiveThinkingMode>,
    expanded_thinking_scroll: gpui::ScrollHandle,
    expanded_thinking_follow_tail: bool,
    status_sweep_phase: f32,
    status_sweep_active: bool,
    launch_phase_secs: f32,
    launch_anim_active: bool,
    #[cfg(test)]
    pub(crate) splice_count: usize,
    #[cfg(test)]
    spliced_ranges: Vec<(std::ops::Range<usize>, usize)>,
    #[cfg(test)]
    pub(crate) notify_count: usize,
    #[cfg(test)]
    render_count: usize,
    image_cache: HashMap<String, PreviewImageData>,
    workspace_image_cache: BoundedMediaImageCache<Result<DecodedMediaImage, String>>,
    workspace_image_inflight: HashSet<String>,
    workspace_image_root: Option<String>,
    workspace_image_session_id: Option<String>,
    workspace_image_tree_rev: u64,
    copied_key: Option<String>,
    question_cards: HashMap<String, Entity<QuestionCardView>>,
    search_open: bool,
    search_query: String,
    search_matches: Vec<usize>,
    search_active: usize,
    search_input: Entity<StudioTextInput>,
    search_focus_handle: FocusHandle,
    focus_handle: FocusHandle,
    selection: Option<TranscriptSelection>,
    is_dragging_selection: bool,
    drag_origin: Option<Point<Pixels>>,
    shared_is_dragging: Rc<Cell<bool>>,
    selectable_registry: SelectableBlockRegistry,
    on_search_dismiss: Option<SearchDismissCallback>,
    context_menu: Option<Entity<StudioContextMenu>>,
    tail_pacer: StreamPacer,
    active_tail_block_id: Option<String>,
    thinking_pacer: StreamPacer,
    active_thinking_turn_id: Option<String>,
    block_entrance_ages: HashMap<String, f32>,
    seen_block_ids: HashSet<String>,
    wheel_scroll_spring: SpringValue,
    last_wheel_applied: f32,
    wheel_pending_tail_reengage: bool,
    tool_group_springs: HashMap<String, SpringValue>,
    motion_clock: FrameTickClock,
    motion_reduce: bool,
    _copy_reset_task: Task<()>,
}

fn should_show_tool_outside_collapsed_drawer(
    tool: &ToolWorkItem,
    _work: &TurnWorkSummaryData,
) -> bool {
    !tool.finished && !tool.is_err && !tool.policy_blocked
}

/// Normalize a workspace-relative artifact path into a canonical dedup key so
/// `./apps/skarn-gpui/src/updates.rs`, `apps\skarn-gpui\src\updates.rs:42`,
/// and `apps/skarn-gpui/src/updates.rs` always collapse to one entry.
fn canonical_artifact_key(rel_path: &str) -> String {
    let norm = rel_path.trim().replace('\\', "/");
    let norm = norm.strip_prefix("//?/").unwrap_or(&norm);
    let norm = norm.strip_prefix("./").unwrap_or(norm);
    let norm = crate::runtime_bridge::strip_line_col_suffix(norm).trim();
    norm.to_ascii_lowercase()
}

/// Collapse file/PDF artifact lists by default whenever code/text files are present
/// or more than 3 PDFs are referenced (inline image thumbnail cards remain visible).
fn should_collapse_artifact_files_by_default(files: &[ResolvedWorkspaceFile]) -> bool {
    let has_non_pdf = files.iter().any(|(rel, _, _)| !is_pdf_path(rel));
    has_non_pdf || files.len() > 3
}

/// Return display titles for artifact file rows, showing the full relative path
/// when two distinct files share the same basename (e.g. `apps/skarn-gpui/src/updates.rs`
/// vs `crates/skarn-ai/src/updates.rs`).
fn disambiguated_artifact_titles(files: &[ResolvedWorkspaceFile]) -> Vec<String> {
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
    #[cfg(test)]
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_inner(bridge, false, None, cx)
    }

    pub fn new_with_options(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_search_dismiss: Option<SearchDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_inner(bridge, in_editor, on_search_dismiss, cx)
    }

    fn new_inner(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_search_dismiss: Option<SearchDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let weak_self = cx.entity().downgrade();
        let search_input = cx.new(|cx| {
            StudioTextInput::new("transcript-search-input", "Search transcript…", t, cx)
                .with_compact(true)
                .on_change({
                    let weak = weak_self.clone();
                    move |val, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.set_search_query(val.to_string(), cx);
                        });
                    }
                })
                .on_submit({
                    let weak = weak_self.clone();
                    move |_, _, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.next_search_match(cx);
                        });
                    }
                })
                .on_cancel({
                    let weak = weak_self.clone();
                    move |window, cx| {
                        let _ = weak.update(cx, |view, cx| {
                            view.close_search(window, cx);
                        });
                    }
                })
        });

        let initial_mode = bridge.read(cx).view_mode;
        let initial_has_provider = bridge.read(cx).has_configured_provider();
        cx.observe(&bridge, |this, b, cx| {
            let (t, mode, has_provider, answered_count) = b.read_with(cx, |br, _| {
                let answered = br
                    .active_session_id
                    .as_ref()
                    .map(|sid| br.answered_questions_for_session(sid).len())
                    .unwrap_or(0);
                (
                    br.theme(),
                    br.view_mode,
                    br.has_configured_provider(),
                    answered,
                )
            });
            let mut should_notify = false;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.search_input.update(cx, |inp, cx| inp.set_theme(t, cx));
                should_notify = true;
            }
            let mode_changed = mode != this.last_view_mode;
            if mode_changed {
                this.last_view_mode = mode;
                should_notify = true;
            }
            if has_provider != this.last_has_provider {
                this.last_has_provider = has_provider;
                should_notify = true;
            }
            if answered_count != this.last_answered_count {
                this.last_answered_count = answered_count;
                should_notify = true;
            }
            if this.sync_list_state(mode_changed, cx) {
                should_notify = true;
            }
            if this.search_open && should_notify {
                this.recompute_search_matches(cx);
            }
            if should_notify {
                #[cfg(test)]
                {
                    this.notify_count += 1;
                }
                cx.notify();
            }
        })
        .detach();

        let list_state = ListState::new(0, ListAlignment::Bottom, px(400.0));
        list_state.set_follow_mode(FollowMode::Tail);
        let last_scroll_was_down = std::rc::Rc::new(std::cell::Cell::new(false));
        let scroll_was_down_for_handler = last_scroll_was_down.clone();
        let weak_self = cx.entity().downgrade();
        list_state.set_scroll_handler(move |ev, window, cx| {
            // Re-engage Tail follow only when an explicit downward scroll
            // reaches the exact bottom (`!ev.is_scrolled`).
            // Defer out of `scroll_handler` because `gpui-0.3.0/src/elements/list.rs`
            // invokes it while still holding `RefCell::borrow_mut()` on `ListState.0`;
            // calling `set_follow_mode` synchronously panics with `RefCell already borrowed`.
            if !ev.is_scrolled && scroll_was_down_for_handler.get() {
                scroll_was_down_for_handler.set(false);
                let weak_deferred = weak_self.clone();
                window.defer(cx, move |_, cx| {
                    let _ = weak_deferred.update(cx, |this, cx| {
                        if !this.live_follow && this.distance_from_bottom() <= 24.0 {
                            this.live_follow = true;
                            this.list_state.set_follow_mode(FollowMode::Tail);
                            #[cfg(test)]
                            {
                                this.notify_count += 1;
                            }
                            cx.notify();
                        }
                    });
                });
            }
        });

        let weak_copy = cx.weak_entity();
        let md_on_copy_code: crate::markdown::CopyCodeCallback = std::sync::Arc::new(
            move |key: String, code: String, _win: &mut Window, app: &mut gpui::App| {
                let _ = weak_copy.update(app, |view, cx| {
                    view.copy_with_feedback(key, code, cx);
                });
            },
        );
        let bridge_run = bridge.clone();
        let md_on_run_code: RunCodeCallback = std::sync::Arc::new(
            move |command: String, _win: &mut Window, app: &mut gpui::App| {
                bridge_run.update(app, |b, cx| {
                    b.run_command_in_terminal(&command, cx);
                });
            },
        );
        let weak_wrap = cx.weak_entity();
        let md_on_toggle_wrap: ToggleWrapCallback =
            std::sync::Arc::new(move |key: String, _win: &mut Window, app: &mut gpui::App| {
                let _ = weak_wrap.update(app, |view, cx| {
                    if !view.wrapped_code_blocks.insert(key.clone()) {
                        view.wrapped_code_blocks.remove(&key);
                    }
                    cx.notify();
                });
            });
        let file_resolve_cache =
            std::sync::Arc::new(std::sync::Mutex::new(FileResolveCache::new()));
        let md_resolve_file_path: ResolveFileChipCallback = {
            let cache = file_resolve_cache.clone();
            std::sync::Arc::new(move |raw: &str| {
                cache.lock().unwrap_or_else(|e| e.into_inner()).resolve(raw)
            })
        };
        let bridge_open = bridge.clone();
        let md_on_open_file: OpenFileChipCallback = std::sync::Arc::new(
            move |rel_path: String, _win: &mut Window, app: &mut gpui::App| {
                bridge_open.update(app, |b, cx| {
                    if in_editor {
                        b.open_file_tab(&rel_path, cx);
                    } else {
                        b.open_file_preview(&rel_path, false, FilePreviewMode::Preview, cx);
                    }
                });
            },
        );
        let weak_code_menu = cx.weak_entity();
        let md_on_code_menu: crate::markdown::CodeBlockContextMenuCallback = std::sync::Arc::new(
            move |lang: Option<String>,
                  code: String,
                  pos: gpui::Point<gpui::Pixels>,
                  win: &mut Window,
                  app: &mut gpui::App| {
                let _ = weak_code_menu.update(app, |view, cx| {
                    let c_sel = view.selected_text().unwrap_or_else(|| code.clone());
                    let c_plain = code.clone();
                    let fence_lang = lang.clone().unwrap_or_default();
                    let fenced = format!("```{fence_lang}\n{code}\n```");
                    let p_code = code.clone();
                    let p_lang = lang.clone();
                    let bridge = view.bridge.clone();
                    let entries = vec![
                        ContextMenuEntry::Action(
                            ContextMenuItem::new("code-copy-sel", "Copy", move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(c_sel.clone()));
                            })
                            .with_shortcut("Ctrl+C")
                            .with_icon(StudioIcon::Copy),
                        ),
                        ContextMenuEntry::Action(
                            ContextMenuItem::new("code-copy", "Copy Code", move |_, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(c_plain.clone()));
                            })
                            .with_icon(StudioIcon::Copy),
                        ),
                        ContextMenuEntry::Action(
                            ContextMenuItem::new(
                                "code-copy-fenced",
                                "Copy Block with Fence",
                                move |_, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        fenced.clone(),
                                    ));
                                },
                            )
                            .with_icon(StudioIcon::Code),
                        ),
                        ContextMenuEntry::Separator,
                        ContextMenuEntry::Action(
                            ContextMenuItem::new(
                                "code-open-preview",
                                "Open in Preview",
                                move |_, cx| {
                                    let title = p_lang
                                        .as_deref()
                                        .map(|l| format!("snippet.{l}"))
                                        .unwrap_or_else(|| "snippet.txt".into());
                                    bridge.update(cx, |b, cx| {
                                        b.open_inline_preview(
                                            title,
                                            p_code.clone(),
                                            p_lang.clone(),
                                            cx,
                                        );
                                    });
                                },
                            )
                            .with_icon(StudioIcon::File),
                        ),
                    ];
                    view.show_context_menu(pos, entries, win, cx);
                });
            },
        );

        let mut view = Self {
            bridge,
            in_editor,
            list_state,
            last_session_id: None,
            last_transcript_epoch: u64::MAX,
            last_delta_seq: u64::MAX,
            last_theme_variant: t.variant,
            last_view_mode: initial_mode,
            last_has_provider: initial_has_provider,
            last_answered_count: 0,
            last_timer_whole_secs: None,
            cached_items: Rc::new(Vec::new()),
            last_item_count: 0,
            live_follow: true,
            live_follow_shared: Rc::new(Cell::new(true)),
            last_scrollbar_state: Rc::new(Cell::new((0.0, 0.0))),
            last_painted_scrollbar: Rc::new(Cell::new(ScrollbarThumbGeometry::default())),
            file_resolve_cache,
            md_on_copy_code,
            md_on_run_code,
            md_on_toggle_wrap,
            md_resolve_file_path,
            md_on_open_file,
            md_on_code_menu,
            last_scroll_was_down,
            md_cache: MarkdownBlockCache::new(),
            wrapped_code_blocks: HashSet::new(),
            expanded_turns: HashSet::new(),
            expanded_tool_groups: HashSet::new(),
            expanded_user_prompts: HashSet::new(),
            expanded_artifact_strips: HashSet::new(),
            confirming_undo_turn: None,
            live_thinking_modes: HashMap::new(),
            expanded_thinking_scroll: gpui::ScrollHandle::new(),
            expanded_thinking_follow_tail: true,
            status_sweep_phase: 0.0,
            status_sweep_active: false,
            launch_phase_secs: 0.0,
            launch_anim_active: false,
            #[cfg(test)]
            splice_count: 0,
            #[cfg(test)]
            spliced_ranges: Vec::new(),
            #[cfg(test)]
            notify_count: 0,
            #[cfg(test)]
            render_count: 0,
            image_cache: HashMap::new(),
            workspace_image_cache: BoundedMediaImageCache::new(TRANSCRIPT_THUMB_CACHE_CAPACITY),
            workspace_image_inflight: HashSet::new(),
            workspace_image_root: None,
            workspace_image_session_id: None,
            workspace_image_tree_rev: u64::MAX,
            copied_key: None,
            question_cards: HashMap::new(),
            search_open: false,
            search_query: String::new(),
            search_matches: Vec::new(),
            search_active: 0,
            search_input,
            search_focus_handle: cx.focus_handle(),
            focus_handle: cx.focus_handle(),
            selection: None,
            is_dragging_selection: false,
            drag_origin: None,
            shared_is_dragging: Rc::new(Cell::new(false)),
            selectable_registry: SelectableBlockRegistry::new(),
            on_search_dismiss,
            context_menu: None,
            tail_pacer: StreamPacer::new_markdown(),
            active_tail_block_id: None,
            thinking_pacer: StreamPacer::new_plain(),
            active_thinking_turn_id: None,
            block_entrance_ages: HashMap::new(),
            seen_block_ids: HashSet::new(),
            wheel_scroll_spring: SpringValue::new(0.0, SpringConfig::SCROLL),
            last_wheel_applied: 0.0,
            wheel_pending_tail_reengage: false,
            tool_group_springs: HashMap::new(),
            motion_clock: FrameTickClock::new(),
            motion_reduce: false,
            _copy_reset_task: Task::ready(()),
        };
        view.sync_list_state(false, cx);
        view
    }

    pub fn is_search_open(&self) -> bool {
        self.search_open
    }

    pub fn search_status(&self) -> (usize, usize) {
        if self.search_matches.is_empty() {
            (0, 0)
        } else {
            (self.search_active + 1, self.search_matches.len())
        }
    }

    pub fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_open = true;
        self.recompute_search_matches(cx);
        self.search_input
            .update(cx, |inp, cx| inp.select_all_and_focus(window, cx));
        cx.notify();
    }

    pub fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_open {
            return;
        }
        self.search_open = false;
        self.search_matches.clear();
        self.search_active = 0;
        if let Some(cb) = &self.on_search_dismiss {
            cb(window, cx);
        }
        cx.notify();
    }

    pub fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.search_query = query.clone();
        self.search_active = 0;
        self.search_input.update(cx, |inp, cx| {
            if inp.value() != query {
                inp.set_value(query, cx);
            }
        });
        self.recompute_search_matches(cx);
        if let Some(&item_ix) = self.search_matches.first() {
            self.list_state.scroll_to_reveal_item(item_ix);
        }
        cx.notify();
    }

    fn recompute_search_matches(&mut self, cx: &gpui::App) {
        let _ = cx;
        self.search_matches = find_transcript_matches(&self.cached_items, &self.search_query);
        if self.search_active >= self.search_matches.len() {
            self.search_active = 0;
        }
    }

    pub fn next_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = (self.search_active + 1) % self.search_matches.len();
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    pub fn prev_search_match(&mut self, cx: &mut Context<Self>) {
        if self.search_matches.is_empty() {
            return;
        }
        self.search_active = if self.search_active == 0 {
            self.search_matches.len() - 1
        } else {
            self.search_active - 1
        };
        let target = self.search_matches[self.search_active];
        self.list_state.scroll_to_reveal_item(target);
        cx.notify();
    }

    fn on_search_prev(&mut self, _: &SearchPrev, _: &mut Window, cx: &mut Context<Self>) {
        self.prev_search_match(cx);
    }

    fn on_search_next(&mut self, _: &SearchNext, _: &mut Window, cx: &mut Context<Self>) {
        self.next_search_match(cx);
    }

    fn on_search_close(&mut self, _: &SearchClose, window: &mut Window, cx: &mut Context<Self>) {
        self.close_search(window, cx);
    }

    #[allow(dead_code)]
    pub fn selection(&self) -> Option<TranscriptSelection> {
        self.selection
    }

    pub fn clear_selection(&mut self, cx: &mut Context<Self>) {
        let had = self.selection.take().is_some();
        self.is_dragging_selection = false;
        self.drag_origin = None;
        self.shared_is_dragging.set(false);
        if had {
            #[cfg(test)]
            {
                self.notify_count += 1;
            }
            cx.notify();
        }
    }

    fn selected_range_for_item(&self, item_ix: usize) -> Option<Range<usize>> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.normalized();
        if item_ix < start.item_ix || item_ix > end.item_ix {
            return None;
        }
        let range_start = if item_ix == start.item_ix {
            start.byte_offset
        } else {
            0
        };
        let range_end = if item_ix == end.item_ix {
            end.byte_offset
        } else {
            usize::MAX
        };
        (range_start < range_end).then_some(range_start..range_end)
    }

    fn make_selection_context(&self, item_ix: usize, t: StudioTheme) -> SelectionContext {
        SelectionContext::new(
            item_ix,
            self.selected_range_for_item(item_ix),
            t.editor_selection.into(),
            self.selectable_registry.clone(),
            self.shared_is_dragging.clone(),
        )
    }

    fn item_text_for_extraction(&self, item_ix: usize) -> Option<String> {
        let geos = self.selectable_registry.borrow();
        let mut matched: Vec<&SelectableBlockGeometry> =
            geos.iter().filter(|g| g.item_ix == item_ix).collect();
        if !matched.is_empty() {
            matched.sort_by_key(|g| g.base_offset);
            let mut out = String::new();
            for (idx, geo) in matched.iter().enumerate() {
                if idx > 0 {
                    out.push('\n');
                }
                out.push_str(geo.text.as_ref());
            }
            return (!out.is_empty()).then_some(out);
        }
        drop(geos);
        self.extract_item_plain_text(item_ix)
    }

    fn extract_item_plain_text(&self, item_ix: usize) -> Option<String> {
        let item = self.cached_items.get(item_ix)?;
        match item {
            TranscriptItem::UserMessage { text, .. } => {
                (!text.trim().is_empty()).then(|| text.clone())
            }
            TranscriptItem::AssistantReasoningStep { text, .. } => Some(text.clone()),
            TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                let blocks = crate::markdown::parse_markdown(raw_markdown);
                let plain = extract_markdown_blocks_plain_text(&blocks);
                (!plain.is_empty()).then_some(plain)
            }
            TranscriptItem::AssistantWork { work, .. } => {
                if !work.steps.is_empty() {
                    Some(work.steps.join("\n"))
                } else {
                    None
                }
            }
            TranscriptItem::AssistantTurn { prose, .. } => {
                let blocks = crate::markdown::parse_markdown(prose);
                let plain = extract_markdown_blocks_plain_text(&blocks);
                (!plain.is_empty()).then_some(plain)
            }
            _ => None,
        }
    }

    /// Extract the exact selected text across single or multiple transcript items.
    pub fn selected_text(&self) -> Option<String> {
        let sel = self.selection?;
        if sel.is_empty() {
            return None;
        }
        let (start, end) = sel.normalized();
        if start.item_ix == end.item_ix {
            let text = self.item_text_for_extraction(start.item_ix)?;
            let s = clamp_to_char_boundary(&text, start.byte_offset);
            let e = clamp_to_char_boundary(&text, end.byte_offset);
            if s >= e {
                return None;
            }
            let slice = text[s..e].replace('\u{00A0}', "");
            return (!slice.is_empty()).then_some(slice);
        }

        let mut parts: Vec<String> = Vec::new();
        if let Some(first) = self.item_text_for_extraction(start.item_ix) {
            let s = clamp_to_char_boundary(&first, start.byte_offset);
            let tail = first[s..].replace('\u{00A0}', "");
            if !tail.is_empty() {
                parts.push(tail);
            }
        }
        for ix in (start.item_ix + 1)..end.item_ix {
            if let Some(mid) = self.item_text_for_extraction(ix) {
                let clean = mid.replace('\u{00A0}', "");
                if !clean.is_empty() {
                    parts.push(clean);
                }
            }
        }
        if let Some(last) = self.item_text_for_extraction(end.item_ix) {
            let e = clamp_to_char_boundary(&last, end.byte_offset);
            let head = last[..e].replace('\u{00A0}', "");
            if !head.is_empty() {
                parts.push(head);
            }
        }

        (!parts.is_empty()).then(|| parts.join("\n\n"))
    }

    fn resolve_index_in_geometry(geo: &SelectableBlockGeometry, pos: Point<Pixels>) -> usize {
        let raw = match geo.layout.index_for_position(pos) {
            Ok(ix) | Err(ix) => ix,
        };
        clamp_to_char_boundary(geo.text.as_ref(), raw)
    }

    fn hit_test_selectable(
        &self,
        pos: Point<Pixels>,
    ) -> Option<(TranscriptSelectionPoint, usize, SharedString, usize)> {
        let geos = self.selectable_registry.borrow();
        let hit = geos.iter().find(|g| g.bounds.contains(&pos))?;
        let local_ix = Self::resolve_index_in_geometry(hit, pos);
        Some((
            TranscriptSelectionPoint {
                item_ix: hit.item_ix,
                byte_offset: hit.base_offset + local_ix,
            },
            hit.base_offset,
            hit.text.clone(),
            local_ix,
        ))
    }

    fn resolve_selection_point_for_drag(
        &self,
        pos: Point<Pixels>,
    ) -> Option<TranscriptSelectionPoint> {
        let geos = self.selectable_registry.borrow();
        if geos.is_empty() {
            return None;
        }
        let mut sorted: Vec<&SelectableBlockGeometry> = geos.iter().collect();
        sorted.sort_by_key(|g| (g.item_ix, g.base_offset));

        // 1. Direct hit inside a geometry's bounds.
        if let Some(hit) = sorted.iter().find(|g| g.bounds.contains(&pos)) {
            let local_ix = Self::resolve_index_in_geometry(hit, pos);
            return Some(TranscriptSelectionPoint {
                item_ix: hit.item_ix,
                byte_offset: hit.base_offset + local_ix,
            });
        }

        // 2. Vertically inside a band of one or more geometries (e.g., margins or table row).
        let band: Vec<&&SelectableBlockGeometry> = sorted
            .iter()
            .filter(|g| pos.y >= g.bounds.top() && pos.y <= g.bounds.bottom())
            .collect();
        if !band.is_empty() {
            let best = band
                .into_iter()
                .min_by(|a, b| {
                    let da = if pos.x < a.bounds.left() {
                        f32::from(a.bounds.left() - pos.x)
                    } else {
                        f32::from(pos.x - a.bounds.right())
                    };
                    let db = if pos.x < b.bounds.left() {
                        f32::from(b.bounds.left() - pos.x)
                    } else {
                        f32::from(pos.x - b.bounds.right())
                    };
                    da.partial_cmp(&db).unwrap_or(std::cmp::Ordering::Equal)
                })
                .copied()?;
            let local_ix = if pos.x < best.bounds.left() {
                0
            } else if pos.x > best.bounds.right() {
                best.text.len()
            } else {
                Self::resolve_index_in_geometry(best, pos)
            };
            return Some(TranscriptSelectionPoint {
                item_ix: best.item_ix,
                byte_offset: best.base_offset + local_ix,
            });
        }

        // 3. Above the first visible geometry.
        let first = sorted.first()?;
        if pos.y < first.bounds.top() {
            return Some(TranscriptSelectionPoint {
                item_ix: first.item_ix,
                byte_offset: first.base_offset,
            });
        }

        // 4. Below the last visible geometry.
        let last = sorted.last()?;
        if pos.y > last.bounds.bottom() {
            return Some(TranscriptSelectionPoint {
                item_ix: last.item_ix,
                byte_offset: last.base_offset + last.text.len(),
            });
        }

        // 5. Inside a vertical gap between consecutive geometries: snap to closer boundary.
        let prev = sorted.iter().rev().find(|g| g.bounds.bottom() < pos.y);
        let next = sorted.iter().find(|g| g.bounds.top() > pos.y);
        match (prev, next) {
            (Some(p), Some(n)) => {
                let d_prev = f32::from(pos.y - p.bounds.bottom());
                let d_next = f32::from(n.bounds.top() - pos.y);
                if d_prev <= d_next {
                    Some(TranscriptSelectionPoint {
                        item_ix: p.item_ix,
                        byte_offset: p.base_offset + p.text.len(),
                    })
                } else {
                    Some(TranscriptSelectionPoint {
                        item_ix: n.item_ix,
                        byte_offset: n.base_offset,
                    })
                }
            }
            (Some(p), None) => Some(TranscriptSelectionPoint {
                item_ix: p.item_ix,
                byte_offset: p.base_offset + p.text.len(),
            }),
            (None, Some(n)) => Some(TranscriptSelectionPoint {
                item_ix: n.item_ix,
                byte_offset: n.base_offset,
            }),
            (None, None) => None,
        }
    }

    fn item_total_selectable_len(&self, item_ix: usize) -> usize {
        let geos = self.selectable_registry.borrow();
        if let Some(max_end) = geos
            .iter()
            .filter(|g| g.item_ix == item_ix)
            .map(|g| g.base_offset + g.text.len())
            .max()
        {
            return max_end;
        }
        drop(geos);
        self.extract_item_plain_text(item_ix).map_or(0, |s| s.len())
    }

    fn on_transcript_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        window.focus(&self.focus_handle, cx);
        let Some((hit, base_offset, text, local_ix)) = self.hit_test_selectable(ev.position) else {
            self.clear_selection(cx);
            return;
        };

        if ev.click_count == 2 {
            let range = word_bounds_around(text.as_ref(), local_ix);
            let next = TranscriptSelection {
                anchor: TranscriptSelectionPoint {
                    item_ix: hit.item_ix,
                    byte_offset: base_offset + range.start,
                },
                head: TranscriptSelectionPoint {
                    item_ix: hit.item_ix,
                    byte_offset: base_offset + range.end,
                },
            };
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            if self.selection != Some(next) {
                self.selection = Some(next);
                #[cfg(test)]
                {
                    self.notify_count += 1;
                }
                cx.notify();
            }
            return;
        }

        if ev.click_count >= 3 {
            let total_len = self.item_total_selectable_len(hit.item_ix);
            let next = TranscriptSelection {
                anchor: TranscriptSelectionPoint {
                    item_ix: hit.item_ix,
                    byte_offset: 0,
                },
                head: TranscriptSelectionPoint {
                    item_ix: hit.item_ix,
                    byte_offset: total_len,
                },
            };
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            if self.selection != Some(next) {
                self.selection = Some(next);
                #[cfg(test)]
                {
                    self.notify_count += 1;
                }
                cx.notify();
            }
            return;
        }

        let had_visible_selection = self.selection.is_some_and(|s| !s.is_empty());
        self.selection = Some(TranscriptSelection {
            anchor: hit,
            head: hit,
        });
        self.is_dragging_selection = true;
        self.drag_origin = Some(ev.position);
        self.shared_is_dragging.set(false);
        if had_visible_selection {
            #[cfg(test)]
            {
                self.notify_count += 1;
            }
            cx.notify();
        }
    }

    fn on_transcript_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dragging_selection {
            return;
        }
        if ev.pressed_button != Some(MouseButton::Left) {
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            if self.selection.is_some_and(|s| s.is_empty()) {
                self.selection = None;
            }
            return;
        }
        if let Some(origin) = self.drag_origin {
            if point_distance_px(origin, ev.position) <= SELECTION_DRAG_THRESHOLD_PX
                && !self.shared_is_dragging.get()
            {
                return;
            }
        }

        self.shared_is_dragging.set(true);
        if self.live_follow {
            self.live_follow = false;
            self.last_scroll_was_down.set(false);
            self.list_state.set_follow_mode(FollowMode::Normal);
        }
        let Some(new_head) = self.resolve_selection_point_for_drag(ev.position) else {
            return;
        };
        if let Some(sel) = self.selection.as_mut() {
            if sel.head != new_head {
                sel.head = new_head;
                #[cfg(test)]
                {
                    self.notify_count += 1;
                }
                cx.notify();
            }
        }
    }

    fn on_transcript_mouse_up(
        &mut self,
        ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.is_dragging_selection {
            return;
        }
        let dragged = self
            .drag_origin
            .is_some_and(|orig| point_distance_px(orig, ev.position) > SELECTION_DRAG_THRESHOLD_PX)
            || self.shared_is_dragging.get();
        self.is_dragging_selection = false;
        self.drag_origin = None;
        self.shared_is_dragging.set(false);

        if dragged {
            if let Some(new_head) = self.resolve_selection_point_for_drag(ev.position) {
                if let Some(sel) = self.selection.as_mut() {
                    if sel.head != new_head {
                        sel.head = new_head;
                        #[cfg(test)]
                        {
                            self.notify_count += 1;
                        }
                        cx.notify();
                    }
                }
            }
        } else if self.selection.is_some_and(|s| s.is_empty()) {
            self.selection = None;
        }
    }

    fn on_copy(&mut self, _: &TranscriptCopy, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            self.copy_with_feedback("selection".to_string(), text, cx);
        } else {
            cx.propagate();
        }
    }

    fn on_clear_selection(
        &mut self,
        _: &TranscriptClearSelection,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(turn_id) = self.confirming_undo_turn.take() {
            let _ = turn_id;
            cx.notify();
        } else if self.selection.is_some_and(|s| !s.is_empty()) {
            self.clear_selection(cx);
        } else {
            cx.propagate();
        }
    }

    fn theme(&self, cx: &gpui::App) -> StudioTheme {
        self.bridge.read(cx).theme()
    }

    fn show_context_menu(
        &mut self,
        position: gpui::Point<gpui::Pixels>,
        entries: Vec<ContextMenuEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let theme = self.bridge.read(cx).theme();
        let this = cx.entity().clone();
        let menu = cx.new(|cx| {
            StudioContextMenu::open(
                theme,
                position,
                entries,
                None,
                move |_, cx| {
                    this.update(cx, |v, cx| {
                        v.context_menu = None;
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

    fn copy_with_feedback(&mut self, key: String, text: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(text));
        self.copied_key = Some(key.clone());
        cx.notify();
        self._copy_reset_task = cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(1500))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.copied_key.as_deref() == Some(key.as_str()) {
                    view.copied_key = None;
                    cx.notify();
                }
            });
        });
    }

    fn current_items(
        &self,
        cx: &gpui::App,
    ) -> (
        Option<SessionId>,
        TranscriptViewMode,
        Rc<Vec<TranscriptItem>>,
    ) {
        let mode = self.bridge.read(cx).view_mode;
        (
            self.last_session_id.clone(),
            mode,
            Rc::clone(&self.cached_items),
        )
    }

    fn flatten_turn_items(
        &self,
        raw_items: Vec<TranscriptItem>,
        mode: TranscriptViewMode,
    ) -> Vec<TranscriptItem> {
        let mut flat = Vec::with_capacity(raw_items.len() * 2);
        for item in raw_items {
            match item {
                TranscriptItem::AssistantTurn {
                    id,
                    turn_id,
                    work,
                    prose,
                    is_streaming,
                    error,
                } => {
                    let has_work = work.is_some();
                    let is_expanded = self.expanded_turns.contains(&turn_id);
                    let show_flat_reasoning = match work.as_deref() {
                        Some(w) if !w.steps.is_empty() => {
                            let is_live_thinking = w.is_streaming
                                && !w.has_visible_prose
                                && !w.thought.trim().is_empty();
                            if is_live_thinking {
                                // Live thinking stays inside a single bounded card in `AssistantWork`
                                // (never exploded into hundreds of outer `ListState` rows).
                                false
                            } else {
                                is_expanded
                                    || matches!(
                                        mode,
                                        TranscriptViewMode::Thinking | TranscriptViewMode::Verbose
                                    )
                            }
                        }
                        _ => false,
                    };

                    if let Some(w) = &work {
                        flat.push(TranscriptItem::AssistantWork {
                            id: format!("{id}-work"),
                            turn_id: turn_id.clone(),
                            work: w.clone(),
                        });
                        if show_flat_reasoning {
                            for (si, step) in w.steps.iter().enumerate() {
                                flat.push(TranscriptItem::AssistantReasoningStep {
                                    id: format!("{id}-reason-{si}"),
                                    turn_id: turn_id.clone(),
                                    step_index: si,
                                    text: step.clone(),
                                });
                            }
                        }
                    }

                    let trimmed_prose = prose.trim();
                    let raw_blocks = if trimmed_prose.is_empty() {
                        Vec::new()
                    } else {
                        split_top_level_blocks(trimmed_prose)
                    };
                    let block_count = raw_blocks.len();
                    for (bi, raw) in raw_blocks.into_iter().enumerate() {
                        let is_last = bi + 1 == block_count;
                        let is_unclosed_fence =
                            is_last && unclosed_code_fence_marker(raw).is_some();
                        flat.push(TranscriptItem::AssistantBlock {
                            id: format!("{id}-b{bi}"),
                            turn_id: turn_id.clone(),
                            block_index: bi,
                            raw_markdown: raw.to_string(),
                            is_unclosed_fence,
                            is_streaming_tail: is_streaming && is_last,
                            is_first_in_turn: bi == 0 && !has_work,
                            turn_finished: !is_streaming,
                        });
                    }

                    let has_file_changes =
                        work.as_deref().is_some_and(|w| !w.file_changes.is_empty());
                    let has_plan = !is_streaming
                        && !trimmed_prose.is_empty()
                        && extract_structured_plan(&id, trimmed_prose).is_some();
                    let needs_footer = if is_streaming {
                        error.is_some() || (block_count == 0 && !has_work)
                    } else {
                        !trimmed_prose.is_empty() || has_file_changes || has_plan || error.is_some()
                    };
                    if needs_footer {
                        flat.push(TranscriptItem::AssistantFooter {
                            id: format!("{id}-footer"),
                            turn_id,
                            full_prose: Arc::from(trimmed_prose),
                            work: has_file_changes.then_some(work).flatten(),
                            is_streaming,
                            error,
                            has_work,
                        });
                    }
                }
                other => flat.push(other),
            }
        }
        flat
    }

    fn rebuild_cached_items(&mut self, cx: &gpui::App) -> (Option<SessionId>, Vec<TranscriptItem>) {
        let (sid, mode, raw) = self.bridge.read_with(cx, |b, _| {
            let sid = b.active_session_id.clone();
            let mode = b.view_mode;
            let timings = b.active_turn_timings();
            let now = now_unix_ms();
            let items = b
                .active_session()
                .map(|session| build_transcript_items_with_timings(session, &timings, now))
                .unwrap_or_default();
            (sid, mode, items)
        });
        (sid, self.flatten_turn_items(raw, mode))
    }

    /// Collect the full concatenated markdown prose for a turn across its flattened `AssistantBlock`s.
    fn collect_turn_prose(&self, turn_id: &str) -> String {
        let mut parts: Vec<&str> = Vec::new();
        for item in self.cached_items.iter() {
            if let TranscriptItem::AssistantBlock {
                turn_id: tid,
                raw_markdown,
                ..
            } = item
            {
                if tid == turn_id {
                    parts.push(raw_markdown.as_str());
                }
            }
        }
        parts.join("\n\n")
    }

    /// Return the nearest preceding non-empty user prompt for an assistant item at `item_idx`.
    fn trigger_user_prompt_for_item(&self, item_idx: usize) -> Option<String> {
        self.cached_items[..item_idx.min(self.cached_items.len())]
            .iter()
            .rev()
            .find_map(|item| match item {
                TranscriptItem::UserMessage { text, .. } if !text.trim().is_empty() => {
                    Some(text.clone())
                }
                _ => None,
            })
    }

    /// Return the turn ID of the latest settled/failed assistant response when no newer turn is streaming.
    fn latest_settled_assistant_turn_id(&self) -> Option<&str> {
        for item in self.cached_items.iter().rev() {
            match item {
                TranscriptItem::AssistantWork { work, .. } if work.is_streaming => return None,
                TranscriptItem::AssistantBlock { turn_finished, .. } if !*turn_finished => {
                    return None;
                }
                TranscriptItem::AssistantFooter {
                    turn_id,
                    is_streaming,
                    ..
                }
                | TranscriptItem::AssistantTurn {
                    turn_id,
                    is_streaming,
                    ..
                } => {
                    return (!*is_streaming).then_some(turn_id.as_str());
                }
                _ => {}
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn render_assistant_action_strip(
        &self,
        id: &str,
        turn_id: &str,
        full_markdown: String,
        trigger_prompt: Option<String>,
        is_latest: bool,
        group_name: SharedString,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let has_text = !full_markdown.trim().is_empty();
        let has_retry = trigger_prompt.is_some();
        if !has_text && !has_retry {
            return None;
        }
        let copy_key = format!("asst-{id}");
        let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
        let is_running = self.bridge.read(cx).is_active_turn_running();
        let always_visible = is_latest || is_copied;
        let copy_text = full_markdown.clone();
        let reply_text = full_markdown;
        let reply_turn_id = turn_id.to_string();

        Some(
            div()
                .id(SharedString::from(format!("asst-actions-{id}")))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(SPACE_1))
                .opacity(if always_visible { 1.0 } else { 0.72 })
                .when(!always_visible, |el| {
                    el.group_hover(group_name, |s| s.opacity(1.0))
                        .focus_visible(|s| s.opacity(1.0))
                })
                .when(has_text, |row| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("copy-asst-{id}")))
                            .debug_selector(|| "transcript-action-copy".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(if is_copied { t.ok } else { t.ink_muted })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.copy_with_feedback(copy_key.clone(), copy_text.clone(), cx);
                            }))
                            .child(icon(
                                if is_copied {
                                    StudioIcon::Check
                                } else {
                                    StudioIcon::Copy
                                },
                                ICON_SM,
                                if is_copied { t.ok } else { t.ink_muted },
                            ))
                            .child(if is_copied { "Copied" } else { "Copy" }),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!("reply-asst-{id}")))
                            .debug_selector(|| "transcript-action-reply".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    b.set_reply_target(
                                        reply_turn_id.clone(),
                                        reply_text.clone(),
                                        cx,
                                    );
                                });
                            }))
                            .child(icon(StudioIcon::Undo, ICON_SM, t.ink_muted))
                            .child("Reply"),
                    )
                })
                .when_some(trigger_prompt, |row, retry_prompt| {
                    row.child(
                        div()
                            .id(SharedString::from(format!("retry-asst-{id}")))
                            .debug_selector(|| "transcript-action-retry".to_string())
                            .h(px(22.0))
                            .px(px(SPACE_2))
                            .rounded(px(RADIUS_2))
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_META))
                            .text_color(if is_running {
                                t.ink_disabled
                            } else {
                                t.ink_muted
                            })
                            .when(!is_running, |btn| {
                                btn.hover(|s| s.bg(t.surface.alpha(0.55)).text_color(t.ink_primary))
                                    .cursor_pointer()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let dispatched = this.bridge.update(cx, |b, cx| {
                                            b.retry_prompt_for_turn(retry_prompt.clone(), cx)
                                        });
                                        if dispatched {
                                            this.live_follow = true;
                                            this.list_state.set_follow_mode(FollowMode::Tail);
                                            this.list_state.scroll_to_end();
                                            cx.notify();
                                        }
                                    }))
                            })
                            .child(icon(
                                StudioIcon::Refresh,
                                ICON_SM,
                                if is_running {
                                    t.ink_disabled
                                } else {
                                    t.ink_muted
                                },
                            ))
                            .child("Retry"),
                    )
                })
                .into_any_element(),
        )
    }

    /// O(1) tail-only streaming updater:
    /// - Updates ONLY the active `AssistantWork` (including `timeline_steps`) when thinking advances.
    /// - Updates/splices ONLY the final `AssistantBlock` while streaming inside a block.
    /// - Seals the previous block once and appends a new `AssistantBlock` when a new top-level block opens.
    /// - Prefix blocks remain completely immutable and are NEVER spliced or re-shaped.
    ///
    /// Returns `None` on structural transitions (tool calls, multi-message turn, turn completion,
    /// new `<think>` drawer insertion, or shrinking block count) so callers fall back to full rebuild.
    fn patch_streaming_tail(&mut self, cx: &gpui::App) -> Option<bool> {
        if self.list_state.item_count() != self.cached_items.len() || self.cached_items.is_empty() {
            return None;
        }

        // Identify the active tail turn slice in `cached_items`.
        let tail_turn_id = match self.cached_items.last()? {
            TranscriptItem::AssistantBlock {
                turn_id,
                turn_finished,
                ..
            } if !*turn_finished => turn_id.clone(),
            TranscriptItem::AssistantWork { turn_id, work, .. } if work.is_streaming => {
                turn_id.clone()
            }
            TranscriptItem::AssistantFooter {
                turn_id,
                is_streaming: true,
                ..
            } => turn_id.clone(),
            _ => return None,
        };

        let mut turn_start = self.cached_items.len();
        while turn_start > 0 {
            let matches_turn = match &self.cached_items[turn_start - 1] {
                TranscriptItem::AssistantWork { turn_id, .. }
                | TranscriptItem::AssistantReasoningStep { turn_id, .. }
                | TranscriptItem::AssistantBlock { turn_id, .. }
                | TranscriptItem::AssistantFooter { turn_id, .. } => turn_id == &tail_turn_id,
                _ => false,
            };
            if matches_turn {
                turn_start -= 1;
            } else {
                break;
            }
        }

        let mut work_idx: Option<usize> = None;
        let mut reasoning_indices: Vec<usize> = Vec::new();
        let mut block_indices: Vec<usize> = Vec::new();
        let mut footer_idx: Option<usize> = None;
        for (idx, item) in self.cached_items.iter().enumerate().skip(turn_start) {
            match item {
                TranscriptItem::AssistantWork { .. } => work_idx = Some(idx),
                TranscriptItem::AssistantReasoningStep { .. } => reasoning_indices.push(idx),
                TranscriptItem::AssistantBlock { .. } => block_indices.push(idx),
                TranscriptItem::AssistantFooter { .. } => footer_idx = Some(idx),
                _ => return None,
            }
        }

        let patched = self.bridge.read_with(cx, |b, _| {
            let session = b.active_session()?;
            // Bail out if turn is no longer running.
            let still_running = session.active_request_id.is_some()
                || matches!(
                    session.state.as_ref().map(|s| s.state),
                    Some(
                        skarn_protocol::AgentPhase::Thinking
                            | skarn_protocol::AgentPhase::RunningTool
                            | skarn_protocol::AgentPhase::AwaitingApproval
                    )
                );
            if !still_running {
                return None;
            }
            // Bail out to full rebuild if the active turn has tools, multiple messages, or completed.
            let mut single_msg_text: Option<&str> = None;
            let mut msg_count = 0usize;
            for entry in &session.timeline {
                match &entry.event {
                    skarn_protocol::AgentTimelineEventDto::ToolCallStarted(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ToolResult(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ChatCompleted(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::ChatFailed(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::AgentTurnDone(ev)
                        if ev.turn_id.as_str() == tail_turn_id =>
                    {
                        return None;
                    }
                    skarn_protocol::AgentTimelineEventDto::Message(delta)
                        if delta.turn_id.as_str() == tail_turn_id =>
                    {
                        msg_count += 1;
                        if msg_count > 1 {
                            return None;
                        }
                        single_msg_text = Some(delta.text.as_str());
                    }
                    _ => {}
                }
            }
            let text = single_msg_text?;
            let (thought, visible) =
                crate::runtime_bridge::split_thinking_blocks_for_turn(text, true);
            let elapsed_s = b
                .active_turn_timings()
                .get(&tail_turn_id)
                .map(|t| t.elapsed_seconds(now_unix_ms()));
            Some((thought, visible.trim().to_string(), elapsed_s))
        })?;

        let (thought, visible, elapsed_s) = patched;
        let is_thinking_turn = !thought.trim().is_empty();
        let hold_narration_in_well = is_thinking_turn
            && (visible.is_empty()
                || crate::runtime_bridge::is_transient_pre_tool_narration(&visible));
        // Keep short transitional pre-tool narration inside the live work state
        // while `is_streaming` is true so it never flashes transient prose before
        // the next tool call / reasoning delta.
        // Multi-block responses (paragraphs, headings, code fences) still stream live.
        let has_visible_prose = !hold_narration_in_well && !visible.is_empty();

        // Transition from no work header to `<think>` reasoning needs a rebuild once.
        if hold_narration_in_well && work_idx.is_none() {
            return None;
        }
        // Transition out of live thinking (`Expanded` / `Collapsed`) into visible prose
        // needs a clean full rebuild once.
        if has_visible_prose && !reasoning_indices.is_empty() {
            return None;
        }
        // Placeholder `Thinking…` footer transitioning to real prose needs a rebuild once.
        if footer_idx.is_some() && has_visible_prose && block_indices.is_empty() {
            return None;
        }
        let live_mode = self
            .live_thinking_modes
            .get(&tail_turn_id)
            .copied()
            .unwrap_or_default();
        let mut any_visual_change = false;
        let mut work_secs_changed = false;

        // 1. Surgically update `AssistantWork` (including `timeline_steps` so live thinking advances!).
        if let Some(wi) = work_idx {
            let mut work_content_changed = false;
            if let Some(TranscriptItem::AssistantWork { work: w, .. }) =
                Rc::make_mut(&mut self.cached_items).get_mut(wi)
            {
                let trimmed_thought = thought.trim();
                let trimmed_narration = if hold_narration_in_well {
                    visible.trim()
                } else {
                    ""
                };
                let thought_changed = !trimmed_thought.is_empty() && w.thought != trimmed_thought;
                let next_narration = (!trimmed_narration.is_empty()).then_some(trimmed_narration);
                let narration_changed = hold_narration_in_well
                    && w.latest_interim_narration.as_deref() != next_narration;
                if thought_changed || narration_changed {
                    if !trimmed_thought.is_empty() {
                        w.thought = trimmed_thought.to_string();
                        w.steps = crate::runtime_bridge::extract_reasoning_steps(&w.thought);
                    }
                    let mut next_timeline: Vec<WorkStep> =
                        w.steps.iter().cloned().map(WorkStep::Reasoning).collect();
                    if let Some(narr) = next_narration {
                        let narr_str = narr.to_string();
                        w.interim_narrations = vec![narr_str.clone()];
                        w.latest_interim_narration = Some(narr_str.clone());
                        next_timeline.push(WorkStep::InterimNarration(narr_str));
                    } else if hold_narration_in_well {
                        w.interim_narrations.clear();
                        w.latest_interim_narration = None;
                    }
                    w.timeline_steps = next_timeline;
                    w.active_tool_label = Some("thinking".to_string());
                    work_content_changed = true;
                }
                if w.has_visible_prose != has_visible_prose {
                    w.has_visible_prose = has_visible_prose;
                    work_content_changed = true;
                }
                if let Some(secs) = elapsed_s {
                    let prev_whole = w.duration_seconds.max(0.0).floor() as u64;
                    let next_whole = secs.max(0.0).floor() as u64;
                    w.duration_seconds = secs.max(0.0);
                    if prev_whole != next_whole {
                        work_secs_changed = true;
                        self.last_timer_whole_secs = Some(next_whole);
                    }
                }
                w.is_streaming = true;
            }
            let in_collapsed_live = !has_visible_prose && live_mode == LiveThinkingMode::Collapsed;
            if work_content_changed && !in_collapsed_live {
                // Single bounded `AssistantWork` card updates in place with zero outer
                // `ListState` row-count mutation, preventing scroll teleporting.
                self.splice_preserving_scroll(wi..wi + 1, 1);
                any_visual_change = true;
            } else if work_secs_changed {
                // Whole-second label tick only — repaint without calling `splice`.
                any_visual_change = true;
            }
        }

        // 2. Surgically update/append `AssistantBlock`s (prefix blocks stay completely immutable!).
        // During an active thinking turn, short transitional text stays inside the work well.
        if hold_narration_in_well {
            return Some(any_visual_change);
        }
        let raw_blocks = if visible.is_empty() {
            Vec::new()
        } else {
            split_top_level_blocks(&visible)
        };
        let prev_block_count = block_indices.len();

        if raw_blocks.len() < prev_block_count {
            return None;
        }

        if raw_blocks.is_empty() {
            return Some(any_visual_change);
        }

        let has_work = work_idx.is_some();
        let insert_base = block_indices
            .first()
            .copied()
            .unwrap_or(self.cached_items.len());

        if raw_blocks.len() == prev_block_count {
            // Common case: tokens appended to the single active tail block.
            let tail_pos = prev_block_count - 1;
            let tail_idx = block_indices[tail_pos];
            let last_raw = raw_blocks[tail_pos];
            let last_unclosed = unclosed_code_fence_marker(last_raw).is_some();
            let mut changed = false;
            if let Some(TranscriptItem::AssistantBlock {
                raw_markdown,
                is_unclosed_fence,
                is_streaming_tail,
                ..
            }) = Rc::make_mut(&mut self.cached_items).get_mut(tail_idx)
            {
                if raw_markdown != last_raw
                    || *is_unclosed_fence != last_unclosed
                    || !*is_streaming_tail
                {
                    *raw_markdown = last_raw.to_string();
                    *is_unclosed_fence = last_unclosed;
                    *is_streaming_tail = true;
                    changed = true;
                }
            }
            if changed {
                self.splice_preserving_scroll(tail_idx..tail_idx + 1, 1);
                any_visual_change = true;
            }
        } else {
            // New top-level block(s) started: seal the previous tail block once, then append new block(s).
            if prev_block_count > 0 {
                let prev_pos = prev_block_count - 1;
                let prev_idx = block_indices[prev_pos];
                let prev_raw = raw_blocks[prev_pos];
                let mut sealed_changed = false;
                if let Some(TranscriptItem::AssistantBlock {
                    raw_markdown,
                    is_unclosed_fence,
                    is_streaming_tail,
                    ..
                }) = Rc::make_mut(&mut self.cached_items).get_mut(prev_idx)
                {
                    if raw_markdown != prev_raw || *is_unclosed_fence || *is_streaming_tail {
                        *raw_markdown = prev_raw.to_string();
                        *is_unclosed_fence = false;
                        *is_streaming_tail = false;
                        sealed_changed = true;
                    }
                }
                if sealed_changed {
                    self.splice_preserving_scroll(prev_idx..prev_idx + 1, 1);
                }
            }

            let insert_idx = insert_base + prev_block_count;
            let new_count = raw_blocks.len();
            let added = new_count - prev_block_count;
            let mut new_items = Vec::with_capacity(added);
            for (offset, raw) in raw_blocks[prev_block_count..].iter().enumerate() {
                let bi = prev_block_count + offset;
                let is_last = bi + 1 == new_count;
                let is_unclosed_fence = is_last && unclosed_code_fence_marker(raw).is_some();
                let block_id = format!("turn-{tail_turn_id}-b{bi}");
                if is_last && !self.motion_reduce && self.seen_block_ids.insert(block_id.clone()) {
                    self.block_entrance_ages.insert(block_id.clone(), 0.0);
                }
                new_items.push(TranscriptItem::AssistantBlock {
                    id: block_id,
                    turn_id: tail_turn_id.clone(),
                    block_index: bi,
                    raw_markdown: (*raw).to_string(),
                    is_unclosed_fence,
                    is_streaming_tail: is_last,
                    is_first_in_turn: bi == 0 && !has_work,
                    turn_finished: false,
                });
            }
            Rc::make_mut(&mut self.cached_items).splice(insert_idx..insert_idx, new_items);
            self.splice_preserving_scroll(insert_idx..insert_idx, added);
            self.last_item_count = self.cached_items.len();
            any_visual_change = true;
        }

        Some(any_visual_change)
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.live_follow = true;
        self.last_scroll_was_down.set(true);
        self.list_state.set_follow_mode(FollowMode::Tail);
        self.list_state.scroll_to_end();
        cx.notify();
    }

    fn distance_from_bottom(&self) -> f32 {
        let max_y = f32::from(self.list_state.max_offset_for_scrollbar().y).max(0.0);
        let cur_y = f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y).max(0.0);
        (max_y - cur_y).max(0.0)
    }

    #[cfg(test)]
    pub(crate) fn scroll_state_snapshot(&self) -> (f32, f32, bool, bool) {
        let offset_y = f32::from(self.list_state.scroll_px_offset_for_scrollbar().y);
        let dist = self.distance_from_bottom();
        (
            offset_y,
            dist,
            self.live_follow,
            self.list_state.is_following_tail(),
        )
    }

    #[cfg(test)]
    pub(crate) fn painted_scrollbar_snapshot(&self) -> ScrollbarThumbGeometry {
        self.last_painted_scrollbar.get()
    }

    #[cfg(test)]
    pub(crate) fn list_state_for_test(&self) -> ListState {
        self.list_state.clone()
    }

    fn get_or_decode_image(&mut self, dto: &MessageImageAttachmentDto) -> Option<PreviewImageData> {
        if let Some(cached) = self.image_cache.get(&dto.id) {
            return Some(cached.clone());
        }
        let decoded = preview_from_message_dto(dto).ok()?;
        // Bound cache softly if an unusually huge session loads hundreds of images.
        if self.image_cache.len() >= 128 {
            if let Some(first_key) = self.image_cache.keys().next().cloned() {
                self.image_cache.remove(&first_key);
            }
        }
        self.image_cache.insert(dto.id.clone(), decoded.clone());
        Some(decoded)
    }

    fn render_user_images(
        &mut self,
        images: &[MessageImageAttachmentDto],
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if images.is_empty() {
            return None;
        }
        let mut decoded_items = Vec::with_capacity(images.len());
        for dto in images {
            if let Some(preview) = self.get_or_decode_image(dto) {
                decoded_items.push(preview);
            }
        }
        if decoded_items.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_row()
                .flex_wrap()
                .justify_end()
                .gap(px(SPACE_2))
                .children(decoded_items.into_iter().map(|preview| {
                    let id = preview.id.clone();
                    let click_data = preview.clone();
                    let popout_data = preview.clone();
                    let meta_lbl = format!(
                        "{}×{} · {}",
                        preview.width,
                        preview.height,
                        format_byte_size(preview.byte_size)
                    );
                    let group_name = SharedString::from(format!("tx-img-{id}"));

                    div()
                        .group(group_name.clone())
                        .flex()
                        .flex_col()
                        .items_end()
                        .gap(px(SPACE_HALF))
                        .child(
                            div()
                                .id(SharedString::from(format!("tx-thumb-{id}")))
                                .relative()
                                .w(px(88.0))
                                .h(px(66.0))
                                .rounded(px(RADIUS_SM))
                                .bg(t.well)
                                .border_1()
                                .border_color(t.grid_minor)
                                .hover(|s| s.border_color(t.pyrite))
                                .overflow_hidden()
                                .cursor_pointer()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let data = click_data.clone();
                                    this.bridge.update(cx, |b, cx| b.open_lightbox(data, cx));
                                }))
                                .child(
                                    img(preview.image_source())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .child(
                                    div()
                                        .id(SharedString::from(format!("tx-popout-{id}")))
                                        .opacity(0.75)
                                        .group_hover(group_name, |s| s.opacity(1.0))
                                        .focus_visible(|s| s.opacity(1.0).border_color(t.pyrite))
                                        .absolute()
                                        .top(px(3.0))
                                        .right(px(3.0))
                                        .w(px(20.0))
                                        .h(px(20.0))
                                        .rounded(px(RADIUS_2))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                        .active(|s| s.bg(t.surface_active))
                                        .tooltip(studio_tooltip(t, "Pop out image preview"))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let bridge = this.bridge.clone();
                                            let data = popout_data.clone();
                                            open_image_preview_window(data, bridge, cx);
                                        }))
                                        .child(icon(StudioIcon::PopOut, ICON_XS, t.ink_bright)),
                                ),
                        )
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(meta_lbl),
                        )
                }))
                .into_any_element(),
        )
    }

    fn splice_preserving_scroll(&mut self, range: std::ops::Range<usize>, count: usize) {
        #[cfg(test)]
        {
            self.splice_count += 1;
            self.spliced_ranges.push((range.clone(), count));
        }
        if self.live_follow {
            // `ListAlignment::Bottom` + `FollowMode::Tail` anchors the bottom edge during layout
            // itself — zero post-layout `scroll_to_reveal_item` bounce on line wraps.
            self.list_state.splice(range, count);
        } else {
            let prev_offset = self.list_state.logical_scroll_top();
            let range_start = range.start;
            self.list_state.splice(range, count);
            if range_start <= prev_offset.item_ix {
                self.list_state.scroll_to(prev_offset);
            }
        }
    }

    fn toggle_tool_group(&mut self, turn_id: &str, group_id: String, cx: &mut Context<Self>) {
        let expanding = if self.expanded_tool_groups.remove(&group_id) {
            false
        } else {
            self.expanded_tool_groups.insert(group_id.clone());
            true
        };
        let reduce_motion = cx.reduce_motion();
        let entry = self.tool_group_springs.entry(group_id).or_insert_with(|| {
            SpringValue::new(if expanding { 0.0 } else { 1.0 }, SpringConfig::SNAPPY)
        });
        entry.set_target(if expanding { 1.0 } else { 0.0 }, reduce_motion);
        if let Some(work_idx) = self.cached_items.iter().position(
            |it| matches!(it, TranscriptItem::AssistantWork { turn_id: tid, .. } if tid == turn_id),
        ) {
            self.splice_preserving_scroll(work_idx..work_idx + 1, 1);
        }
        cx.notify();
    }

    fn push_wheel_impulse(&mut self, delta_down_px: f32, cx: &mut Context<Self>) {
        if !delta_down_px.is_finite() || delta_down_px.abs() < 0.1 {
            return;
        }
        if delta_down_px < 0.0 {
            self.last_scroll_was_down.set(false);
            self.wheel_pending_tail_reengage = false;
            if self.live_follow {
                self.live_follow = false;
                self.list_state.set_follow_mode(FollowMode::Normal);
            }
        } else {
            self.last_scroll_was_down.set(true);
            self.wheel_pending_tail_reengage = true;
        }

        // Accumulate a residual delta instead of pre-clamping against a potentially
        // stale `[0, max_y]` bound (virtualized `ListState` bounds can lag behind
        // `FollowMode::Tail` or unmeasured items above the viewport).
        if self.wheel_scroll_spring.is_settled() {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
        }
        let remaining = self.wheel_scroll_spring.target - self.last_wheel_applied;
        self.wheel_scroll_spring.target = self.last_wheel_applied + remaining + delta_down_px;
        let _ = self.motion_clock.tick(cx.background_executor());
        // Do NOT call `window.request_animation_frame()` inside a mouse event listener:
        // GPUI 0.3.0 requires `current_view()` during render/layout/prepaint/paint.
        // `cx.notify()` triggers `render()` -> `advance_motion()`, which schedules the frame.
        cx.notify();
    }

    fn advance_motion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reduce_motion = cx.reduce_motion();
        self.motion_reduce = reduce_motion;
        let dt_secs = self.motion_clock.tick(cx.background_executor());

        // 1. Sync & advance active streaming tail block pacer.
        //    When a streaming block completes while unrevealed text remains, run a short
        //    capped finish-drain glide (<= 350ms) instead of snapping the full page in 1 frame.
        let last_block_info = self.cached_items.last().and_then(|item| match item {
            TranscriptItem::AssistantBlock {
                id,
                raw_markdown,
                is_streaming_tail,
                turn_finished,
                ..
            } => Some((
                id.clone(),
                raw_markdown.clone(),
                *is_streaming_tail && !*turn_finished,
            )),
            _ => None,
        });
        let tail_active = if let Some((id, raw, is_live_stream)) = last_block_info {
            if is_live_stream {
                if self.active_tail_block_id.as_deref() != Some(id.as_str()) {
                    self.tail_pacer
                        .reset_for_new_block(&raw, true, reduce_motion);
                    self.active_tail_block_id = Some(id);
                } else {
                    self.tail_pacer.sync_target(&raw, true, reduce_motion);
                }
                if reduce_motion {
                    false
                } else if dt_secs > 0.0 {
                    self.tail_pacer.step_dt(&raw, dt_secs)
                } else {
                    !self.tail_pacer.is_settled()
                }
            } else if !reduce_motion
                && self.active_tail_block_id.as_deref() == Some(id.as_str())
                && !self.tail_pacer.is_settled()
            {
                if !self.tail_pacer.is_finish_draining() {
                    self.tail_pacer
                        .start_finish_drain(&raw, FINISH_DRAIN_MAX_SECS);
                }
                let active = if dt_secs > 0.0 {
                    self.tail_pacer.step_dt(&raw, dt_secs)
                } else {
                    !self.tail_pacer.is_settled()
                };
                if !active {
                    self.active_tail_block_id = None;
                    self.tail_pacer.flush(raw.len());
                    self.block_entrance_ages.clear();
                }
                active
            } else {
                self.active_tail_block_id = None;
                self.tail_pacer.flush(0);
                self.block_entrance_ages.clear();
                false
            }
        } else {
            self.active_tail_block_id = None;
            self.tail_pacer.flush(0);
            self.block_entrance_ages.clear();
            false
        };

        // 2. Sync & advance bounded expanded live thinking card pacer.
        let think_info = self.cached_items.iter().rev().find_map(|item| match item {
            TranscriptItem::AssistantWork { turn_id, work, .. }
                if work.is_streaming
                    && !work.has_visible_prose
                    && !work.thought.trim().is_empty()
                    && self
                        .live_thinking_modes
                        .get(turn_id)
                        .copied()
                        .unwrap_or_default()
                        == LiveThinkingMode::Expanded =>
            {
                Some((turn_id.clone(), work.thought.clone()))
            }
            _ => None,
        });
        let think_active = if let Some((tid, thought)) = think_info {
            if self.active_thinking_turn_id.as_deref() != Some(tid.as_str()) {
                self.thinking_pacer
                    .reset_for_new_block(&thought, true, reduce_motion);
                self.active_thinking_turn_id = Some(tid);
            } else {
                self.thinking_pacer
                    .sync_target(&thought, true, reduce_motion);
            }
            if reduce_motion {
                false
            } else if dt_secs > 0.0 {
                self.thinking_pacer.step_dt(&thought, dt_secs)
            } else {
                !self.thinking_pacer.is_settled()
            }
        } else {
            self.active_thinking_turn_id = None;
            self.thinking_pacer.flush(0);
            false
        };

        // 3. Advance discrete mouse-wheel spring safely outside `scroll_handler`.
        let wheel_active = if reduce_motion {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            self.wheel_pending_tail_reengage = false;
            false
        } else if !self.wheel_scroll_spring.is_settled() {
            let running = if dt_secs > 0.0 {
                self.wheel_scroll_spring.step_dt(dt_secs)
            } else {
                true
            };
            let desired_delta = self.wheel_scroll_spring.value - self.last_wheel_applied;
            if desired_delta.abs() > 0.01 {
                let viewport_h = f32::from(self.list_state.viewport_bounds().size.height);
                let max_y = f32::from(self.list_state.max_offset_for_scrollbar().y).max(0.0);
                let logical_top = self.list_state.logical_scroll_top();
                let is_bottom_sentinel = logical_top.item_ix >= self.list_state.item_count();
                if viewport_h <= 0.0 || max_y <= 0.5 {
                    self.wheel_scroll_spring.snap_to(0.0);
                    self.last_wheel_applied = 0.0;
                    self.wheel_pending_tail_reengage = false;
                    false
                } else {
                    let cur_y = if is_bottom_sentinel {
                        max_y
                    } else {
                        f32::from(-self.list_state.scroll_px_offset_for_scrollbar().y)
                            .clamp(0.0, max_y)
                    };
                    let clamped_next = (cur_y + desired_delta).clamp(0.0, max_y);
                    let actual_delta = clamped_next - cur_y;
                    if actual_delta.abs() > 0.01 {
                        if is_bottom_sentinel && actual_delta < 0.0 {
                            // `ListState::scroll_by` reads `logical_scroll_top()`, which
                            // returns `(item_count, 0)` (offset = total_content_height)
                            // when `scroll_anchor` is `None` in `ListAlignment::Bottom`.
                            // Small negative steps get clamped back to `None` during layout.
                            // Anchor relative to `max_y` via `set_offset_from_scrollbar`
                            // so upward scrolling from the bottom detaches cleanly on frame 1.
                            self.list_state
                                .set_offset_from_scrollbar(gpui::point(px(0.0), px(-clamped_next)));
                        } else {
                            self.list_state.scroll_by(px(actual_delta));
                        }
                        self.last_wheel_applied += actual_delta;
                    }
                    let at_true_top =
                        logical_top.item_ix == 0 && f32::from(logical_top.offset_in_item) <= 0.01;
                    if (clamped_next <= 0.01 && desired_delta < 0.0 && at_true_top)
                        || (max_y - clamped_next <= 0.5 && desired_delta > 0.0)
                    {
                        self.wheel_scroll_spring.snap_to(0.0);
                        self.last_wheel_applied = 0.0;
                        if desired_delta > 0.0
                            && self.wheel_pending_tail_reengage
                            && !self.live_follow
                        {
                            self.wheel_pending_tail_reengage = false;
                            self.live_follow = true;
                            self.list_state.set_follow_mode(FollowMode::Tail);
                        }
                        false
                    } else if !running {
                        self.wheel_scroll_spring.snap_to(0.0);
                        self.last_wheel_applied = 0.0;
                        if self.wheel_pending_tail_reengage
                            && !self.live_follow
                            && self.distance_from_bottom() <= 24.0
                        {
                            self.wheel_pending_tail_reengage = false;
                            self.live_follow = true;
                            self.list_state.set_follow_mode(FollowMode::Tail);
                        }
                        false
                    } else {
                        true
                    }
                }
            } else if !running {
                self.wheel_scroll_spring.snap_to(0.0);
                self.last_wheel_applied = 0.0;
                if self.wheel_pending_tail_reengage
                    && !self.live_follow
                    && self.distance_from_bottom() <= 24.0
                {
                    self.wheel_pending_tail_reengage = false;
                    self.live_follow = true;
                    self.list_state.set_follow_mode(FollowMode::Tail);
                }
                false
            } else {
                true
            }
        } else {
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            false
        };

        // 4. Advance grouped transcript tool row chevron/opacity springs.
        let mut group_active_count = 0usize;
        for (gid, spring) in self.tool_group_springs.iter_mut() {
            let tgt = if self.expanded_tool_groups.contains(gid) {
                1.0
            } else {
                0.0
            };
            spring.set_target(tgt, reduce_motion);
            if dt_secs > 0.0 {
                if spring.step_dt(dt_secs) {
                    group_active_count += 1;
                }
            } else if !spring.is_settled() {
                group_active_count += 1;
            }
        }

        // 5. Advance one-shot 160ms new-block entrance animations (never re-triggers).
        const BLOCK_ENTRANCE_DURATION_SECS: f32 = 0.160;
        if reduce_motion {
            self.block_entrance_ages.clear();
        } else if dt_secs > 0.0 && !self.block_entrance_ages.is_empty() {
            let clamped_dt = dt_secs.clamp(
                crate::ui::motion::MIN_DT_SECS,
                crate::ui::motion::MAX_DT_SECS,
            );
            self.block_entrance_ages.retain(|_, age| {
                *age += clamped_dt;
                *age < BLOCK_ENTRANCE_DURATION_SECS
            });
        }

        // 6. Advance quiet active-status luminance sweep strictly while a turn is working
        //    and `!reduce_motion`. Drops immediately to 0 idle once work finishes.
        let has_active_work = self.cached_items.iter().rev().any(|it| match it {
            TranscriptItem::AssistantWork { work, .. } => work.is_streaming,
            TranscriptItem::AssistantFooter {
                is_streaming: true,
                full_prose,
                has_work: false,
                ..
            } => full_prose.is_empty(),
            TranscriptItem::AssistantTurn {
                is_streaming: true,
                work,
                prose,
                ..
            } => work.as_deref().is_some_and(|w| w.is_streaming) || prose.is_empty(),
            _ => false,
        });
        let status_sweep_active = has_active_work && !reduce_motion;
        if status_sweep_active {
            if dt_secs > 0.0 {
                let clamped_dt = dt_secs.clamp(
                    crate::ui::motion::MIN_DT_SECS,
                    crate::ui::motion::MAX_DT_SECS,
                );
                self.status_sweep_phase =
                    (self.status_sweep_phase + clamped_dt).rem_euclid(STATUS_SWEEP_PERIOD_SECS);
            }
        } else {
            self.status_sweep_phase = 0.0;
        }
        self.status_sweep_active = status_sweep_active;

        // 7. Advance per-agent cold-start launch emblem strictly while `launch_state.is_some()`
        //    and `!reduce_motion`. Drops strictly to 0 idle once launch clears or reduce_motion is on.
        let is_launching = self.bridge.read(cx).active_session_launch_state().is_some();
        let launch_anim_active = is_launching && !reduce_motion;
        if launch_anim_active {
            if dt_secs > 0.0 {
                let clamped_dt = dt_secs.clamp(
                    crate::ui::motion::MIN_DT_SECS,
                    crate::ui::motion::MAX_DT_SECS,
                );
                self.launch_phase_secs = (self.launch_phase_secs + clamped_dt)
                    .rem_euclid(crate::ui::launch_emblem::LAUNCH_EMBLEM_PERIOD_SECS);
            }
        } else {
            self.launch_phase_secs = 0.0;
        }
        self.launch_anim_active = launch_anim_active;

        // Keep expanded live reasoning well scrolled to tail outside render pass.
        if self.expanded_thinking_follow_tail && self.active_thinking_turn_id.is_some() {
            let max_y = f32::from(self.expanded_thinking_scroll.max_offset().y).max(0.0);
            if max_y > 0.0 {
                self.expanded_thinking_scroll
                    .set_offset(gpui::point(px(0.0), px(-max_y)));
            }
        }

        let active_count = usize::from(tail_active)
            + usize::from(think_active)
            + usize::from(wheel_active)
            + group_active_count
            + self.block_entrance_ages.len()
            + usize::from(status_sweep_active)
            + usize::from(launch_anim_active);
        self.bridge
            .read(cx)
            .frame_telemetry
            .set_transcript_active(active_count);
        if active_count > 0 {
            window.request_animation_frame();
        } else {
            self.motion_clock.reset();
        }
    }

    fn active_status_color(&self, t: StudioTheme) -> gpui::Rgba {
        if self.status_sweep_active && !self.motion_reduce {
            status_sweep_color(t, self.status_sweep_phase)
        } else {
            t.ink_muted
        }
    }

    fn render_active_status_label(&self, label: &str, t: StudioTheme) -> AnyElement {
        let (prefix, verb) = split_active_status_label(label);
        let active_color = self.active_status_color(t);
        div()
            .debug_selector(|| "transcript-active-status-label".to_string())
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .items_center()
            .font_features(tabular_nums())
            .text_size(px(TYPE_UI))
            .when(!prefix.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(t.ink_muted)
                        .child(prefix.to_string()),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .truncate()
                    .text_color(active_color)
                    .child(single_line_tool_hint(verb)),
            )
            .into_any_element()
    }

    fn toggle_user_prompt_expanded(&mut self, msg_id: String, cx: &mut Context<Self>) {
        if !self.expanded_user_prompts.remove(&msg_id) {
            self.expanded_user_prompts.insert(msg_id.clone());
        }
        if let Some(idx) = self
            .cached_items
            .iter()
            .position(|it| matches!(it, TranscriptItem::UserMessage { id, .. } if id == &msg_id))
        {
            self.splice_preserving_scroll(idx..idx + 1, 1);
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn active_animation_count(&self) -> usize {
        usize::from(!self.tail_pacer.is_settled())
            + usize::from(!self.thinking_pacer.is_settled())
            + usize::from(!self.wheel_scroll_spring.is_settled())
            + self
                .tool_group_springs
                .values()
                .filter(|s| !s.is_settled())
                .count()
            + self.block_entrance_ages.len()
            + usize::from(self.status_sweep_active)
            + usize::from(self.launch_anim_active)
    }

    #[cfg(test)]
    pub(crate) fn launch_anim_snapshot(&self) -> (bool, f32) {
        (self.launch_anim_active, self.launch_phase_secs)
    }

    #[cfg(test)]
    pub(crate) fn status_sweep_snapshot(&self) -> (bool, f32) {
        (self.status_sweep_active, self.status_sweep_phase)
    }

    #[cfg(test)]
    pub(crate) fn tail_pacer_snapshot(&self) -> (usize, usize, bool, usize) {
        (
            self.tail_pacer.revealed_byte_len(),
            self.tail_pacer.target_byte_len(),
            self.tail_pacer.is_settled(),
            self.tail_pacer.active_rendered_fade_alphas().len(),
        )
    }

    #[cfg(test)]
    pub(crate) fn wheel_spring_snapshot(&self) -> (f32, f32, bool) {
        (
            self.wheel_scroll_spring.value,
            self.wheel_scroll_spring.target,
            self.wheel_scroll_spring.is_settled(),
        )
    }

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

    fn toggle_turn_expanded(&mut self, turn_id: String, cx: &mut Context<Self>) {
        let is_live_thinking = self.cached_items.iter().any(|it| {
            matches!(
                it,
                TranscriptItem::AssistantWork {
                    turn_id: tid,
                    work,
                    ..
                } if tid == &turn_id
                    && work.is_streaming
                    && !work.has_visible_prose
                    && !work.thought.trim().is_empty()
            )
        });
        if is_live_thinking {
            let current = self
                .live_thinking_modes
                .get(&turn_id)
                .copied()
                .unwrap_or_default();
            let next = current.next();
            if next == LiveThinkingMode::Expanded {
                self.expanded_thinking_follow_tail = true;
            }
            self.live_thinking_modes.insert(turn_id, next);
        } else if !self.expanded_turns.remove(&turn_id) {
            self.expanded_turns.insert(turn_id);
        }
        let (_, items) = self.rebuild_cached_items(cx);
        let new_count = items.len();
        let prev_offset = self.list_state.logical_scroll_top();
        self.cached_items = Rc::new(items);
        self.last_scrollbar_state.set((0.0, 0.0));
        self.last_item_count = new_count;
        if self.live_follow {
            self.list_state.reset(new_count);
            self.list_state.set_follow_mode(FollowMode::Tail);
        } else {
            self.list_state.reset(new_count);
            self.list_state.scroll_to(prev_offset);
        }
        cx.notify();
    }

    /// Returns `true` when `TranscriptView` should schedule a repaint (`cx.notify()`).
    fn sync_list_state(&mut self, force_rebuild: bool, cx: &gpui::App) -> bool {
        let (sid, epoch, delta_seq, delta_sid) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_session_id.clone(),
                b.transcript_epoch,
                b.streaming_delta_seq,
                b.last_delta_only_session_id.clone(),
            )
        });

        let session_changed = sid != self.last_session_id;
        let can_fast_patch = !force_rebuild
            && !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq != self.last_delta_seq
            && delta_sid == sid
            && !self.cached_items.is_empty();

        if can_fast_patch {
            if let Some(changed) = self.patch_streaming_tail(cx) {
                self.last_delta_seq = delta_seq;
                return changed;
            }
        }

        // Only rebuild the full transcript list when session/epoch/mode changed (never on pure timer ticks).
        if !force_rebuild
            && !session_changed
            && epoch == self.last_transcript_epoch
            && delta_seq == self.last_delta_seq
            && self.last_transcript_epoch != u64::MAX
        {
            // Update `Working · Xs` elapsed time in place on whole-second changes only;
            // CommitMono `tabular-nums` never changes row height, so do NOT call `list_state.splice`.
            let mut timer_changed = false;
            let streaming_work_pos = self.cached_items.iter().rposition(|it| {
                matches!(
                    it,
                    TranscriptItem::AssistantWork { work, .. } if work.is_streaming
                )
            });
            if let Some(wi) = streaming_work_pos {
                let (turn_id, prev_whole) = match &self.cached_items[wi] {
                    TranscriptItem::AssistantWork { turn_id, work, .. } => (
                        turn_id.clone(),
                        work.duration_seconds.max(0.0).floor() as u64,
                    ),
                    _ => unreachable!(),
                };
                let elapsed_opt = self.bridge.read_with(cx, |b, _| {
                    b.active_turn_timings()
                        .get(&turn_id)
                        .map(|t| t.elapsed_seconds(now_unix_ms()))
                });
                if let Some(secs) = elapsed_opt {
                    let next_whole = secs.max(0.0).floor() as u64;
                    if prev_whole != next_whole {
                        if let Some(TranscriptItem::AssistantWork { work: w, .. }) =
                            Rc::make_mut(&mut self.cached_items).get_mut(wi)
                        {
                            w.duration_seconds = secs.max(0.0);
                        }
                        self.last_timer_whole_secs = Some(next_whole);
                        timer_changed = true;
                    }
                }
            }
            return timer_changed;
        }

        let (_, items) = self.rebuild_cached_items(cx);
        let new_count = items.len();
        let prev_user_count = self
            .cached_items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();
        let next_user_count = items
            .iter()
            .filter(|i| matches!(i, TranscriptItem::UserMessage { .. }))
            .count();

        // Find the first index that changed so prefix items remain untouched when possible.
        let common_prefix = self
            .cached_items
            .iter()
            .zip(items.iter())
            .take_while(|(a, b)| a == b)
            .count();
        let old_len = self.cached_items.len();

        self.cached_items = Rc::new(items);
        self.last_transcript_epoch = epoch;
        self.last_delta_seq = delta_seq;

        if session_changed {
            self.last_scrollbar_state.set((0.0, 0.0));
            self.selection = None;
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            self.active_tail_block_id = None;
            self.tail_pacer.flush(0);
            self.active_thinking_turn_id = None;
            self.thinking_pacer.flush(0);
            self.block_entrance_ages.clear();
            self.seen_block_ids.clear();
            // Seed historic/settled block ids so switching sessions never animates prior blocks.
            for it in self.cached_items.iter() {
                if let TranscriptItem::AssistantBlock { id, .. } = it {
                    self.seen_block_ids.insert(id.clone());
                }
            }
            self.wheel_scroll_spring.snap_to(0.0);
            self.last_wheel_applied = 0.0;
            self.wheel_pending_tail_reengage = false;
            self.tool_group_springs.clear();
            self.expanded_user_prompts.clear();
            self.copied_key = None;
            self._copy_reset_task = Task::ready(());
            self.status_sweep_phase = 0.0;
            self.status_sweep_active = false;
            self.launch_phase_secs = 0.0;
            self.launch_anim_active = false;
            self.list_state.reset(new_count);
            self.list_state.set_follow_mode(FollowMode::Tail);
            self.last_session_id = sid;
            self.last_item_count = new_count;
            self.last_timer_whole_secs = None;
            self.live_follow = true;
            return true;
        }

        if next_user_count > prev_user_count {
            self.live_follow = true;
            self.list_state.set_follow_mode(FollowMode::Tail);
        }

        if force_rebuild {
            self.selection = None;
            self.is_dragging_selection = false;
            self.drag_origin = None;
            self.shared_is_dragging.set(false);
            let prev_offset = self.list_state.logical_scroll_top();
            self.list_state.reset(new_count);
            if self.live_follow {
                self.list_state.set_follow_mode(FollowMode::Tail);
            } else {
                self.list_state.scroll_to(prev_offset);
            }
            self.last_item_count = new_count;
            return true;
        }

        if common_prefix == old_len && old_len == new_count {
            return false;
        }

        if old_len == 0 || new_count == 0 {
            self.list_state.reset(new_count);
            if self.live_follow && new_count > 0 {
                self.list_state.set_follow_mode(FollowMode::Tail);
            }
        } else {
            self.splice_preserving_scroll(common_prefix..old_len, new_count - common_prefix);
        }
        self.last_item_count = new_count;
        true
    }

    fn render_tool_row(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if tool.tool_name == "spawn_subagent" {
            return self.render_subagent_chip(tool, t, cx);
        }
        let is_error = tool.policy_blocked || tool.is_err;
        let is_running = !tool.finished && !is_error;
        let status_color = if is_error {
            t.err
        } else if is_running {
            self.active_status_color(t)
        } else {
            t.ink_muted
        };
        let status_label = if tool.policy_blocked {
            "blocked"
        } else if tool.is_err {
            "error"
        } else if tool.finished {
            "done"
        } else {
            "running"
        };
        let row_icon = tool_row_icon(tool);
        let group_name = SharedString::from(format!("tool-row-grp-{}", tool.call_id));

        div()
            .id(SharedString::from(format!(
                "transcript-tool-row-{}",
                tool.call_id
            )))
            .debug_selector({
                let cid = tool.call_id.clone();
                move || format!("transcript-tool-row-{cid}")
            })
            .group(group_name.clone())
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_SM))
            .hover(|s| s.bg(t.surface.alpha(0.45)))
            .when(is_error, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(2.0))
                        .bottom(px(2.0))
                        .w(px(2.0))
                        .bg(t.err.alpha(0.55)),
                )
            })
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(
                                row_icon,
                                ICON_SM,
                                if is_error {
                                    t.err
                                } else if is_running {
                                    status_color
                                } else {
                                    t.ink_muted
                                },
                            ))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(gpui::relative(0.62))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_error {
                                        t.err
                                    } else if is_running {
                                        t.ink_primary
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(tool.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector({
                                        let cid = tool.call_id.clone();
                                        move || format!("transcript-tool-row-hint-{cid}")
                                    })
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_muted)
                                    .child(single_line_tool_hint(&tool.target_hint())),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector({
                                let cid = tool.call_id.clone();
                                move || format!("transcript-tool-row-status-{cid}")
                            })
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(status_color)
                            .when(tool.finished && !is_error, |el| {
                                el.opacity(0.72).group_hover(group_name, |s| s.opacity(1.0))
                            })
                            .child(status_label),
                    ),
            )
            .when_some(
                tool.result_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                |el, summary| {
                    let preview = if summary.chars().count() > 240 {
                        let clipped: String = summary.chars().take(240).collect();
                        format!("{clipped}…")
                    } else {
                        summary.to_string()
                    };
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .pl(px(SPACE_4))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_META))
                            .text_color(if is_error {
                                t.err.alpha(0.9)
                            } else {
                                t.ink_muted
                            })
                            .child(preview),
                    )
                },
            )
            .into_any_element()
    }

    fn render_subagent_chip(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (parsed_mission, parsed_policy) = parse_spawn_subagent_args(&tool.args_summary);
        let live: Option<SubagentCardState> = self
            .bridge
            .read_with(cx, |b, _| b.find_subagent_for_tool(tool).cloned());
        let extracted_id = tool
            .result_summary
            .as_deref()
            .and_then(extract_subagent_id_from_tool_result);

        let mission = live
            .as_ref()
            .map(|s| s.mission.clone())
            .unwrap_or(parsed_mission);
        let policy = live.as_ref().map(|s| s.policy).unwrap_or(parsed_policy);
        let policy_label = match policy {
            SubagentPolicyDto::ReadOnly => "Read-Only",
            SubagentPolicyDto::Full => "Write",
        };

        // Determine honest terminal/live status matching SubagentTerminalStatus.
        let status_opt: Option<SubagentTerminalStatus> = if let Some(state) = live.as_ref() {
            state.status
        } else if tool.is_err || tool.policy_blocked {
            Some(SubagentTerminalStatus::Failed)
        } else if let Some(summary) = tool.result_summary.as_deref() {
            let lower = summary.to_ascii_lowercase();
            if lower.contains("iteration cap") {
                Some(SubagentTerminalStatus::IterationCapReached)
            } else if lower.contains("ended without completing") {
                Some(SubagentTerminalStatus::Failed)
            } else if lower.contains("started in the background") {
                None
            } else if tool.finished {
                Some(SubagentTerminalStatus::Completed)
            } else {
                None
            }
        } else if tool.finished {
            Some(SubagentTerminalStatus::Completed)
        } else {
            None
        };

        let (status_icon, status_label, status_color, status_bg) = match status_opt {
            None => (StudioIcon::Spinner, "Running", t.pyrite, t.faint),
            Some(SubagentTerminalStatus::Completed) => {
                (StudioIcon::Check, "Done", t.ink_muted, t.surface.alpha(0.5))
            }
            Some(SubagentTerminalStatus::IterationCapReached) => {
                (StudioIcon::Warning, "Cap Reached", t.warn, t.warn_well)
            }
            Some(SubagentTerminalStatus::Failed) => {
                (StudioIcon::Error, "Failed", t.err, t.err_well)
            }
            Some(SubagentTerminalStatus::Cancelled) => {
                (StudioIcon::Minus, "Cancelled", t.ink_muted, t.faint)
            }
        };

        let step_ratio = live
            .as_ref()
            .filter(|s| s.step > 0 || s.max_steps > 0)
            .map(SubagentCardState::step_ratio);
        let focus_target = live.as_ref().map(|s| s.id.clone()).or(extracted_id);

        div()
            .id(SharedString::from(format!(
                "subagent-chip-{}",
                tool.call_id
            )))
            .debug_selector({
                let cid = tool.call_id.clone();
                move || format!("subagent-chip-{cid}")
            })
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_SM))
            .hover(|s| s.bg(t.surface.alpha(0.45)))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = focus_target.clone();
                this.bridge.update(cx, |b, cx| {
                    if let Some(id) = target {
                        b.focus_subagent(&id, cx);
                    } else {
                        b.set_inspector_tab(crate::runtime_bridge::InspectorTab::Agents, cx);
                    }
                });
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(
                        StudioIcon::Spark,
                        ICON_SM,
                        if status_opt.is_none() {
                            t.pyrite
                        } else {
                            t.ink_muted
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_secondary)
                            .child(single_line_tool_hint(&mission)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_1))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.surface.alpha(0.55))
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(policy_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .flex_shrink_0()
                    .when_some(step_ratio, |row, ratio| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(ratio),
                        )
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_2))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_PILL))
                            .bg(status_bg)
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color)
                            .child(if status_opt.is_none() {
                                crate::ui::spinner_icon(
                                    SharedString::from(format!("subagent-spin-{}", tool.call_id)),
                                    10.0,
                                    status_color,
                                    true,
                                    self.motion_reduce,
                                )
                            } else {
                                icon(status_icon, ICON_XS, status_color).into_any_element()
                            })
                            .child(status_label),
                    ),
            )
            .into_any_element()
    }

    /// Render expanded live reasoning as a single height-bounded (`max_h(320px)`)
    /// matte card with a sticky non-scrolling header and an internal scrollable prose well.
    /// Keeps the outer transcript `ListState` at one stable item so streaming never
    /// explodes into hundreds of numbered rows or teleports `FollowMode::Tail`.
    fn render_expanded_live_thinking_card(
        &self,
        work: &TurnWorkSummaryData,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let turn_id = work.turn_id.clone();
        let toggle_id = turn_id.clone();
        let collapse_id = turn_id.clone();
        let selector_id = turn_id.clone();
        let label = work.collapsed_label();

        let visible_thought = if work.is_streaming
            && !self.motion_reduce
            && self.active_thinking_turn_id.as_deref() == Some(turn_id.as_str())
        {
            self.thinking_pacer.revealed_slice(&work.thought)
        } else {
            work.thought.as_str()
        };
        let paragraphs: Vec<String> = visible_thought
            .split("\n\n")
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| p.to_string())
            .collect();
        let body_paragraphs = if paragraphs.is_empty() {
            vec![visible_thought.trim().to_string()]
        } else {
            paragraphs
        };

        div()
            .id(SharedString::from(format!(
                "live-thinking-expanded-card-{turn_id}"
            )))
            .debug_selector(|| "live-thinking-expanded-card".to_string())
            .w_full()
            .max_h(px(320.0))
            .rounded(px(RADIUS_SM))
            .border_1()
            .border_color(t.grid_major)
            .bg(t.surface)
            .overflow_hidden()
            .flex()
            .flex_col()
            // Sticky non-scrolling header pinned to top of the bounded card.
            .child(
                div()
                    .id(SharedString::from(format!("turn-work-trigger-{turn_id}")))
                    .debug_selector(move || format!("turn-work-trigger-{selector_id}"))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(30.0))
                    .px(px(SPACE_3))
                    .flex_shrink_0()
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .bg(t.surface)
                    .hover(|s| s.bg(t.faint))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_turn_expanded(toggle_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::ChevronDown, ICON_SM, t.ink_muted))
                            .child(MonolithIndicator::render(
                                format!("work-monolith-{turn_id}"),
                                t,
                                16.0,
                                MonolithState::Working,
                                self.motion_reduce,
                            ))
                            .child(self.render_active_status_label(&label, t)),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "live-thinking-collapse-btn-{turn_id}"
                            )))
                            .debug_selector(|| "live-thinking-collapse-btn".to_string())
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_2))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_1))
                            .hover(|s| s.bg(t.surface_hover))
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.live_thinking_modes
                                    .insert(collapse_id.clone(), LiveThinkingMode::Collapsed);
                                let (_, items) = this.rebuild_cached_items(cx);
                                let new_count = items.len();
                                let prev_offset = this.list_state.logical_scroll_top();
                                this.cached_items = Rc::new(items);
                                this.last_scrollbar_state.set((0.0, 0.0));
                                this.last_item_count = new_count;
                                this.list_state.reset(new_count);
                                if this.live_follow {
                                    this.list_state.set_follow_mode(FollowMode::Tail);
                                } else {
                                    this.list_state.scroll_to(prev_offset);
                                }
                                cx.notify();
                            }))
                            .child("Collapse"),
                    ),
            )
            // Internal vertically scrollable body with bottom-follow semantics.
            .child(
                div()
                    .id(SharedString::from(format!(
                        "live-thinking-expanded-scroll-{turn_id}"
                    )))
                    .debug_selector(|| "live-thinking-expanded-scroll".to_string())
                    .flex_1()
                    .min_h_0()
                    .max_h(px(288.0))
                    .overflow_y_scroll()
                    .track_scroll(&self.expanded_thinking_scroll)
                    .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _, cx| {
                        let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                        let max_y =
                            f32::from(this.expanded_thinking_scroll.max_offset().y).max(0.0);
                        let cur_y = f32::from(-this.expanded_thinking_scroll.offset().y).max(0.0);
                        let dist = (max_y - cur_y).max(0.0);
                        // Stop propagation while scrolling inside the bounded reasoning well
                        // so reading long reasoning chains never drags the outer transcript.
                        if max_y > 0.5 {
                            cx.stop_propagation();
                        }
                        if dy > 0.5 {
                            this.expanded_thinking_follow_tail = false;
                        } else if dy < -0.5 && dist <= 24.0 {
                            this.expanded_thinking_follow_tail = true;
                        }
                    }))
                    .bg(t.faint)
                    .px(px(SPACE_3))
                    .py(px(SPACE_3))
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .children(body_paragraphs.into_iter().enumerate().map(|(pi, para)| {
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .text_size(px(TYPE_UI))
                            .line_height(lh_ui(TYPE_UI))
                            .text_color(t.ink_muted)
                            .child(SelectableText::plain(
                                SharedString::from(format!("live-think-para-{turn_id}-{pi}")),
                                para,
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_muted,
                                selection,
                            ))
                    })),
            )
            .into_any_element()
    }

    /// Render reasoning steps as flat, borderless canvas rows with ZERO nested `overflow_y_scroll()`.
    #[allow(clippy::too_many_arguments)]
    fn render_reasoning_steps(
        &mut self,
        turn_id: &str,
        batch_ix: usize,
        steps: &[String],
        _is_streaming: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(SharedString::from(format!(
                "thinking-steps-{turn_id}-{batch_ix}"
            )))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_HALF))
            .flex()
            .flex_col()
            .gap(px(SPACE_1))
            .children(steps.iter().enumerate().map(|(si, step)| {
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_muted)
                    .child(div().flex_shrink_0().text_color(t.ink_disabled).child("·"))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(SelectableText::plain(
                                SharedString::from(format!("think-step-{turn_id}-{batch_ix}-{si}")),
                                step.clone(),
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_muted,
                                selection,
                            )),
                    )
            }))
            .into_any_element()
    }

    fn render_interim_narration(&self, text: &str, t: StudioTheme) -> AnyElement {
        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .relative()
            .pl(px(SPACE_3))
            .pr(px(SPACE_2))
            .py(px(SPACE_1))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(2.0))
                    .bottom(px(2.0))
                    .w(px(2.0))
                    .bg(t.grid_major),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_muted)
                    .child(text.to_string()),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_tool_group_row(
        &self,
        turn_id: &str,
        group_ix: usize,
        tools: &[&ToolWorkItem],
        is_edit_group: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group_id = format!("{turn_id}-g{group_ix}");
        let is_expanded = self.expanded_tool_groups.contains(&group_id);
        let group_progress = self
            .tool_group_springs
            .get(&group_id)
            .map(|s| s.value.clamp(0.0, 1.0))
            .unwrap_or(if is_expanded { 1.0 } else { 0.0 });
        let toggle_turn_id = turn_id.to_string();
        let toggle_group_id = group_id.clone();
        let selector_group_id = group_id.clone();
        let (summary_text, edit_totals) = if is_edit_group {
            summarize_completed_edit_group(tools)
        } else {
            (summarize_completed_activity_group(tools), None)
        };
        let group_icon = tool_group_icon(tools, is_edit_group);

        div()
            .id(SharedString::from(format!(
                "transcript-tool-group-{group_id}"
            )))
            .debug_selector(move || format!("transcript-tool-group-{selector_group_id}"))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "transcript-tool-group-toggle-{group_id}"
                    )))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(26.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface.alpha(0.45)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_tool_group(&toggle_turn_id, toggle_group_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted)
                                    .with_transformation(Transformation::rotate(radians(
                                        group_progress * std::f32::consts::FRAC_PI_2,
                                    ))),
                            )
                            .child(icon(group_icon, ICON_SM, t.ink_muted))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(if is_edit_group { FONT_MONO } else { FONT_UI })
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.ink_muted)
                                    .child(summary_text),
                            ),
                    )
                    .when_some(edit_totals, |hdr, (add, del)| {
                        hdr.when(add > 0 || del > 0, |h| {
                            h.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .child(div().text_color(t.ok).child(format!("+{add}")))
                                    .child(div().text_color(t.err).child(format!("-{del}"))),
                            )
                        })
                    })
                    .when(edit_totals.is_none(), |hdr| {
                        hdr.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(format!("{} steps", tools.len())),
                        )
                    }),
            )
            .when(is_expanded, |el| {
                el.child(
                    div()
                        .relative()
                        .top(px(3.0 * (1.0 - group_progress)))
                        .opacity(group_progress)
                        .min_w_0()
                        .overflow_hidden()
                        .ml(px(SPACE_3))
                        .pl(px(SPACE_3))
                        .py(px(SPACE_HALF))
                        .border_l_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_HALF))
                        .children(tools.iter().map(|tool| self.render_tool_row(tool, t, cx))),
                )
            })
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_chronological_work_steps(
        &mut self,
        turn_id: &str,
        steps: &[WorkStep],
        include_reasoning: bool,
        include_interim: bool,
        include_tools: bool,
        is_streaming: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let mut out = Vec::new();
        let mut reasoning_batch: Vec<String> = Vec::new();
        let mut tool_batch: Vec<&ToolWorkItem> = Vec::new();
        let mut tool_batch_is_edit = false;
        let mut batch_ix = 0usize;
        let mut group_ix = 0usize;

        let flush_reasoning = |this: &mut Self,
                               batch: &mut Vec<String>,
                               b_ix: &mut usize,
                               out: &mut Vec<AnyElement>,
                               cx: &mut Context<Self>| {
            if !batch.is_empty() {
                if include_reasoning {
                    out.push(this.render_reasoning_steps(
                        turn_id,
                        *b_ix,
                        batch,
                        is_streaming,
                        selection,
                        t,
                        cx,
                    ));
                    *b_ix += 1;
                }
                batch.clear();
            }
        };

        let flush_tools = |this: &Self,
                           batch: &mut Vec<&ToolWorkItem>,
                           is_edit: bool,
                           g_ix: &mut usize,
                           out: &mut Vec<AnyElement>,
                           cx: &mut Context<Self>| {
            if batch.is_empty() {
                return;
            }
            if is_edit || batch.len() >= 2 {
                out.push(this.render_tool_group_row(turn_id, *g_ix, batch, is_edit, t, cx));
                *g_ix += 1;
            } else {
                out.push(this.render_tool_row(batch[0], t, cx));
            }
            batch.clear();
        };

        for step in steps {
            match step {
                WorkStep::Reasoning(s) => {
                    flush_tools(
                        self,
                        &mut tool_batch,
                        tool_batch_is_edit,
                        &mut group_ix,
                        &mut out,
                        cx,
                    );
                    reasoning_batch.push(s.clone());
                }
                WorkStep::InterimNarration(text) => {
                    flush_tools(
                        self,
                        &mut tool_batch,
                        tool_batch_is_edit,
                        &mut group_ix,
                        &mut out,
                        cx,
                    );
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if include_interim {
                        out.push(self.render_interim_narration(text, t));
                    }
                }
                WorkStep::Tool(tool) => {
                    flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
                    if !include_tools {
                        continue;
                    }
                    match classify_completed_tool(tool) {
                        None => {
                            // Active/running, errored/blocked, or subagent/control tools
                            // MUST ALWAYS remain ungrouped and directly visible.
                            flush_tools(
                                self,
                                &mut tool_batch,
                                tool_batch_is_edit,
                                &mut group_ix,
                                &mut out,
                                cx,
                            );
                            out.push(self.render_tool_row(tool, t, cx));
                        }
                        Some(ToolActivityCategory::Edit) => {
                            if !tool_batch.is_empty() && !tool_batch_is_edit {
                                flush_tools(
                                    self,
                                    &mut tool_batch,
                                    false,
                                    &mut group_ix,
                                    &mut out,
                                    cx,
                                );
                            }
                            tool_batch_is_edit = true;
                            tool_batch.push(tool);
                        }
                        Some(_) => {
                            if !tool_batch.is_empty() && tool_batch_is_edit {
                                flush_tools(
                                    self,
                                    &mut tool_batch,
                                    true,
                                    &mut group_ix,
                                    &mut out,
                                    cx,
                                );
                            }
                            tool_batch_is_edit = false;
                            tool_batch.push(tool);
                        }
                    }
                }
            }
        }
        flush_tools(
            self,
            &mut tool_batch,
            tool_batch_is_edit,
            &mut group_ix,
            &mut out,
            cx,
        );
        flush_reasoning(self, &mut reasoning_batch, &mut batch_ix, &mut out, cx);
        out
    }

    fn render_work_summary(
        &mut self,
        work: &TurnWorkSummaryData,
        mode: TranscriptViewMode,
        flatten_reasoning: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_expanded = self.expanded_turns.contains(&work.turn_id);
        let turn_id = work.turn_id.clone();
        let is_live_thinking =
            work.is_streaming && !work.has_visible_prose && !work.thought.trim().is_empty();

        // Live thinking before visible prose toggles strictly between 2 states:
        // Collapsed (default 1-line header) <-> Expanded (single bounded matte card
        // with sticky header + internal scrollable prose well).
        if is_live_thinking {
            let live_mode = self
                .live_thinking_modes
                .get(&turn_id)
                .copied()
                .unwrap_or_default();
            return match live_mode {
                LiveThinkingMode::Collapsed => self.render_disclosure_drawer(
                    &turn_id,
                    &work.collapsed_label(),
                    work,
                    false,
                    false,
                    true,
                    selection,
                    t,
                    cx,
                ),
                LiveThinkingMode::Expanded => {
                    self.render_expanded_live_thinking_card(work, selection, t, cx)
                }
            };
        }

        if mode == TranscriptViewMode::Verbose {
            let children = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                !flatten_reasoning,
                true,
                true,
                work.is_streaming,
                selection,
                t,
                cx,
            );
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(children)
                .into_any_element();
        }

        if mode == TranscriptViewMode::Thinking {
            let thought_and_interim = self.render_chronological_work_steps(
                &turn_id,
                &work.timeline_steps,
                !flatten_reasoning,
                true,
                false,
                work.is_streaming,
                selection,
                t,
                cx,
            );
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .children(thought_and_interim)
                .when(!work.tools.is_empty(), |el| {
                    let label = if work.is_streaming {
                        work.collapsed_label()
                    } else {
                        format!(
                            "Worked for {:.1}s · {} {}",
                            work.duration_seconds,
                            work.calls_count(),
                            if work.calls_count() == 1 {
                                "call"
                            } else {
                                "calls"
                            }
                        )
                    };
                    el.child(self.render_disclosure_drawer(
                        &turn_id,
                        &label,
                        work,
                        is_expanded,
                        false,
                        false,
                        selection,
                        t,
                        cx,
                    ))
                })
                .into_any_element();
        }

        if mode == TranscriptViewMode::Summary {
            let in_editor = self.in_editor;
            return div()
                .w_full()
                .min_w_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(SPACE_2))
                .when(!work.modified_files.is_empty(), |el| {
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .gap(px(SPACE_2))
                            .children(work.modified_files.iter().enumerate().map(|(i, path)| {
                                let target_path = path.clone();
                                div()
                                    .id(SharedString::from(format!(
                                        "summary-file-pill-{turn_id}-{i}"
                                    )))
                                    .max_w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_1))
                                    .rounded(px(RADIUS_2))
                                    .bg(t.elevated)
                                    .border_1()
                                    .border_color(t.grid_minor)
                                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                                    .active(|s| s.bg(t.surface_active))
                                    .cursor_pointer()
                                    .tooltip(studio_tooltip(t, format!("View diff for {path}")))
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_primary)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_turn_file_diff(&target_path, in_editor, cx);
                                        });
                                    }))
                                    .child(div().min_w_0().truncate().child(path.clone()))
                            })),
                    )
                })
                .child(self.render_disclosure_drawer(
                    &turn_id,
                    &work.summary_toggle_label(),
                    work,
                    is_expanded,
                    !flatten_reasoning,
                    false,
                    selection,
                    t,
                    cx,
                ))
                .into_any_element();
        }

        self.render_disclosure_drawer(
            &turn_id,
            &work.collapsed_label(),
            work,
            is_expanded,
            !flatten_reasoning,
            false,
            selection,
            t,
            cx,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_disclosure_drawer(
        &mut self,
        turn_id: &str,
        label: &str,
        work: &TurnWorkSummaryData,
        is_expanded: bool,
        include_reasoning: bool,
        hide_body: bool,
        selection: Option<&SelectionContext>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let toggle_id = turn_id.to_string();
        let selector_id = turn_id.to_string();

        div()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!("turn-work-trigger-{turn_id}")))
                    .debug_selector(move || format!("turn-work-trigger-{selector_id}"))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(28.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface.alpha(0.45)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_turn_expanded(toggle_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(
                                if is_expanded {
                                    StudioIcon::ChevronDown
                                } else {
                                    StudioIcon::ChevronRight
                                },
                                ICON_SM,
                                t.ink_muted,
                            ))
                            .when(work.is_streaming, |el| {
                                el.child(MonolithIndicator::render(
                                    format!("work-monolith-{turn_id}"),
                                    t,
                                    14.0,
                                    MonolithState::Working,
                                    self.motion_reduce,
                                ))
                            })
                            .when(!work.is_streaming, |el| {
                                let (ic, color) = if work.unresolved_issues > 0 {
                                    (StudioIcon::Warning, t.warn)
                                } else {
                                    (StudioIcon::Check, t.ink_muted)
                                };
                                el.child(icon(ic, ICON_SM, color))
                            })
                            .child(if work.is_streaming {
                                self.render_active_status_label(label, t)
                            } else {
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.prose_muted)
                                    .child(label.to_string())
                                    .into_any_element()
                            }),
                    )
                    .when(!work.is_streaming && work.unresolved_issues > 0, |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .px(px(SPACE_2))
                                .py(px(SPACE_HALF))
                                .rounded(px(RADIUS_2))
                                .bg(t.err_well)
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.err)
                                .child(format!(
                                    "{} {}",
                                    work.unresolved_issues,
                                    if work.unresolved_issues == 1 {
                                        "issue"
                                    } else {
                                        "issues"
                                    }
                                )),
                        )
                    }),
            )
            .when(!is_expanded && !hide_body, |el| {
                // Keep only actively running (non-failed, non-blocked) tool calls visible
                // outside collapsed drawers. Failed, denied, and canceled tool rows stay
                // strictly inside the expandable `>` drawer both while streaming and after completion.
                let visible_tools: Vec<AnyElement> = work
                    .tools
                    .iter()
                    .filter(|tool| should_show_tool_outside_collapsed_drawer(tool, work))
                    .map(|tool| self.render_tool_row(tool, t, cx))
                    .collect();
                if visible_tools.is_empty() {
                    el
                } else {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .ml(px(SPACE_3))
                            .pl(px(SPACE_3))
                            .pt(px(SPACE_HALF))
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_HALF))
                            .children(visible_tools),
                    )
                }
            })
            .when(is_expanded && !hide_body, |el| {
                let body_items = self.render_chronological_work_steps(
                    turn_id,
                    &work.timeline_steps,
                    include_reasoning,
                    include_reasoning,
                    true,
                    work.is_streaming,
                    selection,
                    t,
                    cx,
                );
                if body_items.is_empty() {
                    el
                } else {
                    el.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .ml(px(SPACE_3))
                            .pl(px(SPACE_3))
                            .py(px(SPACE_1))
                            .border_l_1()
                            .border_color(t.grid_minor)
                            .flex()
                            .flex_col()
                            .gap(px(SPACE_1))
                            .children(body_items),
                    )
                }
            })
            .into_any_element()
    }

    fn render_plan_card(
        &self,
        plan: &PlanCardData,
        approved: bool,
        approval_payload: Option<ApprovalNeededDto>,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let stripe = if approved { t.ok } else { t.pyrite };
        let plan_id = plan.id.clone();
        let steps_for_build = plan.steps.clone();
        let deny_approval = approval_payload.clone();

        div()
            .id(SharedString::from(format!("plan-card-{}", plan.id)))
            .relative()
            .w_full()
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if approved {
                t.ok.alpha(0.5)
            } else {
                t.grid_major
            })
            .overflow_hidden()
            .pl(px(SPACE_3))
            .pr(px(SPACE_3))
            .py(px(SPACE_3))
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .bottom_0()
                    .w(px(2.0))
                    .bg(stripe),
            )
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(StudioIcon::Shield, ICON_MD, stripe))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(plan.title.clone()),
                            )
                            .child(
                                div()
                                    .px(px(SPACE_1))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .bg(if approved { t.ok_well } else { t.tint_accent })
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(stripe)
                                    .child(if approved {
                                        "APPROVED".to_string()
                                    } else {
                                        format!("{} STEPS", plan.steps.len())
                                    }),
                            ),
                    )
                    .when(!approved, |hdr| {
                        hdr.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_2))
                                .when_some(deny_approval, |actions, payload| {
                                    actions.child(
                                        StudioButton::new(
                                            SharedString::from(format!("plan-revise-{}", plan.id)),
                                            "Revise",
                                            t,
                                            ButtonVariant::Ghost,
                                            None,
                                            false,
                                        )
                                        .h(px(24.0))
                                        .px(px(SPACE_2))
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.bridge.update(cx, |b, cx| {
                                                    b.resolve_approval(
                                                        &payload,
                                                        DecisionDto::Deny,
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    StudioButton::new(
                                        SharedString::from(format!(
                                            "plan-approve-build-{}",
                                            plan.id
                                        )),
                                        "Approve & Build",
                                        t,
                                        ButtonVariant::Accent,
                                        Some(StudioIcon::Check),
                                        false,
                                    )
                                    .h(px(24.0))
                                    .px(px(SPACE_2))
                                    .on_click(cx.listener(
                                        move |this, _, _, cx| {
                                            this.bridge.update(cx, |b, cx| {
                                                if let Some(payload) = &approval_payload {
                                                    b.approved_plan_ids.insert(plan_id.clone());
                                                    b.set_work_mode(ComposerWorkMode::Build, cx);
                                                    b.resolve_approval(
                                                        payload,
                                                        DecisionDto::Approve,
                                                        cx,
                                                    );
                                                } else {
                                                    b.approve_plan_and_build(
                                                        plan_id.clone(),
                                                        steps_for_build.clone(),
                                                        cx,
                                                    );
                                                }
                                            });
                                        },
                                    )),
                                ),
                        )
                    }),
            )
            .when_some(plan.summary.clone(), |el, summary| {
                el.child(
                    div()
                        .text_size(px(TYPE_UI))
                        .text_color(t.ink_secondary)
                        .child(summary),
                )
            })
            .child(div().flex().flex_col().gap(px(SPACE_1)).children(
                plan.steps.iter().enumerate().map(|(i, step)| {
                    div()
                        .flex()
                        .items_start()
                        .gap(px(SPACE_2))
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(if approved { t.ok } else { t.pyrite })
                                .child(format!("{:02}", i + 1)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(px(TYPE_UI))
                                .text_color(t.ink_primary)
                                .child(step.clone()),
                        )
                }),
            ))
            .into_any_element()
    }

    fn sync_workspace_image_cache(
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

    fn collect_referenced_artifacts(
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

    fn render_referenced_artifacts_strip(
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

    fn render_turn_checkpoint_card(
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

    fn render_question_card(
        &mut self,
        question_dto: &ApprovalNeededDto,
        step_index: usize,
        step_total: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let qid = question_dto.approval_id.as_str().to_string();
        let card = self
            .question_cards
            .entry(qid)
            .or_insert_with(|| {
                let bridge = self.bridge.clone();
                let dto = question_dto.clone();
                cx.new(|cx| QuestionCardView::new(bridge, dto, step_index, step_total, cx))
            })
            .clone();
        card.update(cx, |view, _| view.set_step_position(step_index, step_total));
        card.into_any_element()
    }

    fn render_approval_card(
        &mut self,
        approval: &ApprovalNeededDto,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if approval.prompt.is_some() {
            return self.render_question_card(approval, 0, 1, cx);
        }
        if let Some(plan) = &approval.plan {
            let card = PlanCardData {
                id: format!("approval-{}", approval.approval_id.as_str()),
                title: "Proposed Plan".into(),
                summary: plan.summary.clone(),
                steps: plan.steps.clone(),
            };
            let approved = self.bridge.read(cx).approved_plan_ids.contains(&card.id);
            return self.render_plan_card(&card, approved, Some(approval.clone()), t, cx);
        }
        let is_high_risk = matches!(
            approval.risk,
            Some(RiskLevelDto::High | RiskLevelDto::Critical)
        );
        let risk_label = match approval.risk {
            Some(RiskLevelDto::Low) => "LOW RISK",
            Some(RiskLevelDto::Medium) => "MEDIUM RISK",
            Some(RiskLevelDto::High) => "HIGH RISK",
            Some(RiskLevelDto::Critical) => "CRITICAL RISK",
            None => "APPROVAL",
        };
        let approve_payload = approval.clone();
        let deny_payload = approval.clone();

        div()
            .id(SharedString::from(format!(
                "approval-card-{}",
                approval.approval_id.as_str()
            )))
            .debug_selector(|| "transcript-approval-card".to_string())
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .p(px(SPACE_3))
            .rounded(px(RADIUS_MD))
            .bg(t.elevated)
            .border_1()
            .border_color(if is_high_risk { t.err } else { t.warn })
            .flex()
            .flex_col()
            .gap(px(SPACE_2))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(
                                StudioIcon::Shield,
                                ICON_MD,
                                if is_high_risk { t.err } else { t.warn },
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_UI))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_bright)
                                    .child(approval.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .px(px(SPACE_2))
                                    .py(px(SPACE_HALF))
                                    .rounded(px(RADIUS_2))
                                    .bg(if is_high_risk {
                                        t.err_well
                                    } else {
                                        t.warn_well
                                    })
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_BADGE))
                                    .text_color(if is_high_risk { t.err } else { t.warn })
                                    .child(risk_label),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(TYPE_META))
                            .text_color(t.ink_muted)
                            .child("Action required"),
                    ),
            )
            .when(!approval.risk_reasons.is_empty(), |el| {
                let reason_text = approval.risk_reasons.join(" · ");
                let strip_fg = if is_high_risk {
                    t.warn
                } else {
                    t.ink_secondary
                };
                let strip_bg = if is_high_risk { t.warn_well } else { t.surface };
                el.child(
                    div()
                        .id(SharedString::from(format!(
                            "approval-risk-reasons-{}",
                            approval.approval_id.as_str()
                        )))
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px(px(SPACE_2))
                        .py(px(SPACE_1))
                        .rounded(px(concentric_radius(RADIUS_MD, SPACE_3)))
                        .bg(strip_bg)
                        .flex()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(icon(StudioIcon::Warning, ICON_XS, strip_fg))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(TYPE_BADGE))
                                .line_height(lh_ui(TYPE_BADGE))
                                .text_color(strip_fg)
                                .child(reason_text),
                        ),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_3))
                    .py(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .bg(t.well)
                    .font_family(FONT_MONO)
                    .text_size(px(TYPE_UI))
                    .text_color(t.ink_primary)
                    .child(approval.path_or_command.clone()),
            )
            .when_some(approval.diff_or_input.clone(), |el, diff| {
                let preview = if diff.chars().count() > 400 {
                    let clipped: String = diff.chars().take(400).collect();
                    format!("{clipped}\n…")
                } else {
                    diff
                };
                el.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .overflow_hidden()
                        .px(px(SPACE_3))
                        .py(px(SPACE_2))
                        .rounded(px(RADIUS_SM))
                        .bg(t.surface)
                        .font_family(FONT_MONO)
                        .text_size(px(TYPE_META))
                        .text_color(t.ink_secondary)
                        .child(preview),
                )
            })
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(SPACE_2))
                    .child(
                        StudioButton::new(
                            SharedString::from(format!(
                                "approval-deny-{}",
                                approval.approval_id.as_str()
                            )),
                            "Deny",
                            t,
                            ButtonVariant::Danger,
                            None,
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.resolve_approval(&deny_payload, DecisionDto::Deny, cx);
                            });
                        })),
                    )
                    .child(
                        StudioButton::new(
                            SharedString::from(format!(
                                "approval-approve-{}",
                                approval.approval_id.as_str()
                            )),
                            "Approve",
                            t,
                            ButtonVariant::Accent,
                            Some(StudioIcon::Check),
                            false,
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.bridge.update(cx, |b, cx| {
                                b.resolve_approval(&approve_payload, DecisionDto::Approve, cx);
                            });
                        })),
                    ),
            )
            .into_any_element()
    }

    fn render_item(
        &mut self,
        idx: usize,
        item: &TranscriptItem,
        mode: TranscriptViewMode,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_search_match = self.search_open && self.search_matches.contains(&idx);
        let is_active_search_match =
            self.search_open && self.search_matches.get(self.search_active).copied() == Some(idx);
        let inner: AnyElement = match item {
            TranscriptItem::UserMessage { id, text, images } => {
                let copy_key = format!("user-{id}");
                let is_copied = self.copied_key.as_deref() == Some(copy_key.as_str());
                let copy_text = text.clone();
                let menu_copy_text = text.clone();
                let menu_reuse_text = text.clone();
                let edit_msg_id = id.clone();
                let edit_text = text.clone();
                let is_turn_running = self.bridge.read(cx).is_active_turn_running();
                let group_name = SharedString::from(format!("user-msg-{id}"));
                let rendered_images = self.render_user_images(images, t, cx);
                let clamped_preview = clamp_user_prompt_preview(text);
                let is_clamped = clamped_preview.is_some();
                let is_prompt_expanded = self.expanded_user_prompts.contains(id);
                let display_text = if !is_prompt_expanded {
                    clamped_preview.unwrap_or_else(|| text.clone())
                } else {
                    text.clone()
                };
                let toggle_prompt_id = id.clone();
                let bubble_sel_id = id.clone();

                div()
                    .w_full()
                    .flex()
                    .justify_end()
                    .child(
                        div()
                            .group(group_name.clone())
                            .max_w(px(560.0))
                            .flex()
                            .flex_col()
                            .items_end()
                            .gap(px(SPACE_1))
                            .when_some(rendered_images, |el, strip| el.child(strip))
                            .when(!text.trim().is_empty(), |el| {
                                let text_sel_id = id.clone();
                                el.child(
                                    div()
                                        .debug_selector(move || {
                                            format!("user-prompt-bubble-{bubble_sel_id}")
                                        })
                                        .max_w_full()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .flex_col()
                                        .items_start()
                                        .justify_start()
                                        .px(px(SPACE_3))
                                        .py(px(SPACE_3))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_minor)
                                        .text_size(px(TYPE_BODY))
                                        .line_height(lh_prose(TYPE_BODY))
                                        .text_color(t.ink_bright)
                                        .on_mouse_down(
                                            MouseButton::Right,
                                            cx.listener(
                                                move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                                    cx.stop_propagation();
                                                    let c_text = this
                                                        .selected_text()
                                                        .unwrap_or_else(|| menu_copy_text.clone());
                                                    let r_text = menu_reuse_text.clone();
                                                    let bridge = this.bridge.clone();
                                                    let entries = vec![
                                                        ContextMenuEntry::Action(
                                                            ContextMenuItem::new(
                                                                "user-copy-msg",
                                                                "Copy",
                                                                move |_, cx| {
                                                                    cx.write_to_clipboard(
                                                                        ClipboardItem::new_string(
                                                                            c_text.clone(),
                                                                        ),
                                                                    );
                                                                },
                                                            )
                                                            .with_shortcut("Ctrl+C")
                                                            .with_icon(StudioIcon::Copy),
                                                        ),
                                                        ContextMenuEntry::Action(
                                                            ContextMenuItem::new(
                                                                "user-reuse-composer",
                                                                "Reuse in Composer",
                                                                move |_, cx| {
                                                                    bridge.update(cx, |b, cx| {
                                                                        b.queue_composer_mention(
                                                                            r_text.clone(),
                                                                            "Inserted into composer",
                                                                            cx,
                                                                        );
                                                                    });
                                                                },
                                                            )
                                                            .with_icon(StudioIcon::Undo),
                                                        ),
                                                    ];
                                                    this.show_context_menu(
                                                        ev.position,
                                                        entries,
                                                        window,
                                                        cx,
                                                    );
                                                },
                                            ),
                                        )
                                        .child(
                                            div()
                                                .debug_selector(move || {
                                                    format!("user-prompt-text-{text_sel_id}")
                                                })
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .child(SelectableText::plain(
                                                    SharedString::from(format!("user-text-{id}")),
                                                    display_text,
                                                    FONT_UI,
                                                    FontWeight::NORMAL,
                                                    t.ink_bright,
                                                    Some(&self.make_selection_context(idx, t)),
                                                )),
                                        ),
                                )
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(SPACE_1))
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("edit-user-{id}")))
                                            .debug_selector(|| "transcript-action-edit".to_string())
                                            .opacity(if is_turn_running { 0.45 } else { 0.72 })
                                            .when(!is_turn_running, |btn| {
                                                btn.group_hover(group_name.clone(), |s| {
                                                    s.opacity(1.0)
                                                })
                                                .focus_visible(|s| s.opacity(1.0))
                                                .hover(|s| {
                                                    s.bg(t.surface.alpha(0.55))
                                                        .text_color(t.ink_primary)
                                                })
                                                .cursor_pointer()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.begin_edit_prompt(
                                                            edit_msg_id.clone(),
                                                            edit_text.clone(),
                                                            cx,
                                                        );
                                                    });
                                                }))
                                            })
                                            .when(is_turn_running, |btn| btn.cursor_not_allowed())
                                            .tooltip(studio_tooltip(
                                                t,
                                                if is_turn_running {
                                                    "Stop the current run before editing an earlier prompt"
                                                } else {
                                                    "Edit prompt & rewind"
                                                },
                                            ))
                                            .h(px(22.0))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .text_size(px(TYPE_META))
                                            .text_color(t.ink_muted)
                                            .child(icon(StudioIcon::Edit, ICON_SM, t.ink_muted))
                                            .child("Edit"),
                                    )
                                    .child(
                                        div()
                                            .id(SharedString::from(format!("copy-user-{id}")))
                                            .debug_selector(|| "transcript-action-copy".to_string())
                                            .opacity(if is_copied { 1.0 } else { 0.72 })
                                            .group_hover(group_name, |s| s.opacity(1.0))
                                            .focus_visible(|s| s.opacity(1.0))
                                            .tooltip(studio_tooltip(t, "Copy prompt"))
                                            .h(px(22.0))
                                            .px(px(SPACE_2))
                                            .rounded(px(RADIUS_2))
                                            .hover(|s| {
                                                s.bg(t.surface.alpha(0.55))
                                                    .text_color(t.ink_primary)
                                            })
                                            .cursor_pointer()
                                            .flex()
                                            .items_center()
                                            .gap(px(SPACE_1))
                                            .text_size(px(TYPE_META))
                                            .text_color(if is_copied { t.ok } else { t.ink_muted })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_with_feedback(
                                                    copy_key.clone(),
                                                    copy_text.clone(),
                                                    cx,
                                                );
                                            }))
                                            .child(icon(
                                                if is_copied {
                                                    StudioIcon::Check
                                                } else {
                                                    StudioIcon::Copy
                                                },
                                                ICON_SM,
                                                if is_copied { t.ok } else { t.ink_muted },
                                            ))
                                            .child(if is_copied { "Copied" } else { "Copy" }),
                                    )
                                    .when(is_clamped, |row| {
                                        row.child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "user-prompt-toggle-{id}"
                                                )))
                                                .debug_selector(|| {
                                                    "user-prompt-toggle-expand".to_string()
                                                })
                                                .h(px(20.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .hover(|s| {
                                                    s.bg(t.surface.alpha(0.55))
                                                        .text_color(t.ink_primary)
                                                })
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_META))
                                                .text_color(t.ink_muted)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_user_prompt_expanded(
                                                        toggle_prompt_id.clone(),
                                                        cx,
                                                    );
                                                }))
                                                .child(icon(
                                                    if is_prompt_expanded {
                                                        StudioIcon::ChevronUp
                                                    } else {
                                                        StudioIcon::ChevronDown
                                                    },
                                                    ICON_XS,
                                                    t.ink_muted,
                                                ))
                                                .child(if is_prompt_expanded {
                                                    "Show less"
                                                } else {
                                                    "Show full message"
                                                }),
                                        )
                                    }),
                            ),
                    )
                    .into_any_element()
            }
            TranscriptItem::AssistantWork { work, .. } => {
                let sel_ctx = self.make_selection_context(idx, t);
                self.render_work_summary(work, mode, true, Some(&sel_ctx), t, cx)
            }
            TranscriptItem::AssistantReasoningStep {
                id,
                step_index,
                text,
                ..
            } => {
                let sel_ctx = self.make_selection_context(idx, t);
                let step_copy_text = text.clone();
                div()
                    .id(SharedString::from(format!("flat-reason-{id}")))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .px(px(SPACE_3))
                    .py(px(SPACE_1))
                    .rounded(px(RADIUS_1))
                    .bg(t.faint)
                    .border_l_2()
                    .border_color(t.pyrite.alpha(0.55))
                    .flex()
                    .items_start()
                    .gap(px(SPACE_2))
                    .text_size(px(TYPE_UI))
                    .line_height(lh_ui(TYPE_UI))
                    .text_color(t.ink_secondary)
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let c_text = this
                                .selected_text()
                                .unwrap_or_else(|| step_copy_text.clone());
                            let entries = vec![ContextMenuEntry::Action(
                                ContextMenuItem::new("reason-copy", "Copy", move |_, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        c_text.clone(),
                                    ));
                                })
                                .with_shortcut("Ctrl+C")
                                .with_icon(StudioIcon::Copy),
                            )];
                            this.show_context_menu(ev.position, entries, window, cx);
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(format!("{:02}", step_index + 1)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .child(SelectableText::plain(
                                SharedString::from(format!("flat-reason-text-{id}")),
                                text.clone(),
                                FONT_UI,
                                FontWeight::NORMAL,
                                t.ink_secondary,
                                Some(&sel_ctx),
                            )),
                    )
                    .into_any_element()
            }
            TranscriptItem::AssistantBlock {
                id,
                turn_id,
                block_index,
                raw_markdown,
                is_unclosed_fence,
                is_streaming_tail,
                turn_finished,
                ..
            } => {
                let block_turn_id = turn_id.clone();
                let on_copy_code = &self.md_on_copy_code;
                let on_run_code = &self.md_on_run_code;
                let on_toggle_wrap = &self.md_on_toggle_wrap;
                let resolve_file_path = &self.md_resolve_file_path;
                let on_open_file = &self.md_on_open_file;
                let on_code_menu = &self.md_on_code_menu;

                let use_pacer = !self.motion_reduce
                    && self.active_tail_block_id.as_deref() == Some(id.as_str())
                    && ((*is_streaming_tail && !*turn_finished) || !self.tail_pacer.is_settled());
                let (cached_block, fade_spans) = if use_pacer {
                    let revealed_md = self.tail_pacer.revealed_slice(raw_markdown);
                    let revealed_unclosed = unclosed_code_fence_marker(revealed_md).is_some();
                    let block = self
                        .md_cache
                        .parse_single_block(revealed_md, revealed_unclosed, t);
                    let rendered_len = estimate_rendered_block_byte_len(&block.blocks);
                    self.tail_pacer.record_rendered_len(rendered_len);
                    let fades = self.tail_pacer.active_rendered_fade_alphas();
                    (block, fades)
                } else {
                    (
                        self.md_cache
                            .parse_single_block(raw_markdown, *is_unclosed_fence, t),
                        Vec::new(),
                    )
                };
                let sel_ctx = self.make_selection_context(idx, t);
                let tail_fade = (!fade_spans.is_empty()).then(|| TailFadeContext::new(&fade_spans));
                let opts = MarkdownRenderOptions {
                    copied_key: self.copied_key.as_deref(),
                    wrapped_keys: Some(&self.wrapped_code_blocks),
                    on_copy_code,
                    on_run_code: Some(on_run_code),
                    on_toggle_wrap: Some(on_toggle_wrap),
                    on_code_context_menu: Some(on_code_menu),
                    resolve_file_path: Some(resolve_file_path),
                    on_open_file: Some(on_open_file),
                    selection: Some(&sel_ctx),
                    tail_fade,
                };
                let clicked_block_md = raw_markdown.clone();
                let scope_id = format!("{id}-blk-{block_index}");
                let entrance_style = if !self.motion_reduce {
                    self.block_entrance_ages.get(id).map(|&age| {
                        let p = crate::ui::motion::ease_out_cubic((age / 0.160).clamp(0.0, 1.0));
                        (p, 3.0 * (1.0 - p))
                    })
                } else {
                    None
                };
                div()
                    .w_full()
                    .when_some(entrance_style, |el, (opacity, y_off)| {
                        el.relative().top(px(y_off)).opacity(opacity)
                    })
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                            cx.stop_propagation();
                            let full_md = this.collect_turn_prose(&block_turn_id);
                            if full_md.is_empty() && clicked_block_md.is_empty() {
                                return;
                            }
                            let c_copy = this
                                .selected_text()
                                .unwrap_or_else(|| clicked_block_md.clone());
                            let c_resp = full_md.clone();
                            let c_md = full_md.clone();
                            let c_prev = full_md.clone();
                            let has_artifact = full_md.contains("```") || full_md.len() > 240;
                            let bridge_prev = this.bridge.clone();
                            let mut entries = vec![
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new("asst-copy", "Copy", move |_, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            c_copy.clone(),
                                        ));
                                    })
                                    .with_shortcut("Ctrl+C")
                                    .with_icon(StudioIcon::Copy),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-copy-response",
                                        "Copy Response",
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_resp.clone(),
                                            ));
                                        },
                                    )
                                    .with_icon(StudioIcon::Copy),
                                ),
                                ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-copy-md",
                                        "Copy as Markdown",
                                        move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_md.clone(),
                                            ));
                                        },
                                    )
                                    .with_icon(StudioIcon::Code),
                                ),
                            ];
                            if has_artifact {
                                entries.push(ContextMenuEntry::Separator);
                                entries.push(ContextMenuEntry::Action(
                                    ContextMenuItem::new(
                                        "asst-open-preview",
                                        "Open in Preview",
                                        move |_, cx| {
                                            bridge_prev.update(cx, |b, cx| {
                                                b.open_inline_preview(
                                                    "response.md".into(),
                                                    c_prev.clone(),
                                                    Some("markdown".into()),
                                                    cx,
                                                );
                                            });
                                        },
                                    )
                                    .with_icon(StudioIcon::File),
                                ));
                            }
                            this.show_context_menu(ev.position, entries, window, cx);
                        }),
                    )
                    .child(render_single_cached_markdown_block(
                        &scope_id,
                        &cached_block,
                        t,
                        &opts,
                    ))
                    .into_any_element()
            }
            TranscriptItem::AssistantFooter {
                id,
                turn_id,
                full_prose,
                work,
                is_streaming,
                error,
                has_work,
            } => {
                let copy_md = if !full_prose.is_empty() {
                    full_prose.to_string()
                } else {
                    self.collect_turn_prose(turn_id)
                };
                let group_name = SharedString::from(format!("asst-footer-{id}"));
                let is_latest = !*is_streaming
                    && self.latest_settled_assistant_turn_id() == Some(turn_id.as_str());
                let trigger_prompt = if !*is_streaming {
                    self.trigger_user_prompt_for_item(idx)
                } else {
                    None
                };
                let retry_prompt_for_error = trigger_prompt.clone();
                let is_turn_running_for_footer = self.bridge.read(cx).is_active_turn_running();
                let extracted_plan = if !*is_streaming && !full_prose.is_empty() {
                    extract_structured_plan(id, full_prose)
                } else {
                    None
                };
                let plan_approved = extracted_plan
                    .as_ref()
                    .is_some_and(|p| self.bridge.read(cx).approved_plan_ids.contains(&p.id));
                let file_change_strip = if !*is_streaming {
                    work.as_deref()
                        .filter(|w| !w.file_changes.is_empty())
                        .map(|w| self.render_turn_checkpoint_card(turn_id, w, t, cx))
                } else {
                    None
                };
                let artifacts_strip = if !*is_streaming {
                    self.render_referenced_artifacts_strip(id, &copy_md, work.as_deref(), t, cx)
                } else {
                    None
                };
                let action_strip = if !*is_streaming {
                    self.render_assistant_action_strip(
                        id,
                        turn_id,
                        copy_md,
                        trigger_prompt,
                        is_latest,
                        group_name.clone(),
                        t,
                        cx,
                    )
                } else {
                    None
                };
                div()
                    .group(group_name)
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .when_some(extracted_plan, |el, plan| {
                        el.child(self.render_plan_card(&plan, plan_approved, None, t, cx))
                    })
                    .when_some(file_change_strip, |el, strip| el.child(strip))
                    .when_some(artifacts_strip, |el, strip| el.child(strip))
                    .when(
                        *is_streaming
                            && full_prose.is_empty()
                            && !*has_work
                            && self.bridge.read(cx).active_session_launch_state().is_none(),
                        |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .text_color(self.active_status_color(t))
                                    .child(MonolithIndicator::render(
                                        format!("footer-monolith-{id}"),
                                        t,
                                        16.0,
                                        MonolithState::Working,
                                        self.motion_reduce,
                                    ))
                                    .child("Thinking…"),
                            )
                        },
                    )
                    .when_some(error.as_ref(), |el, err| {
                        let retry_el = retry_prompt_for_error.clone().map(|rp| {
                            let btn_id = SharedString::from(format!("footer-error-retry-{id}"));
                            StudioButton::new(
                                btn_id,
                                "Retry",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Refresh),
                                is_turn_running_for_footer,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.retry_prompt_for_turn(rp.clone(), cx);
                                });
                            }))
                            .into_any_element()
                        });
                        el.child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            "Turn failed",
                            Some(err.clone().into()),
                            retry_el,
                        ))
                    })
                    .when_some(action_strip, |el, strip| el.child(strip))
                    .into_any_element()
            }
            TranscriptItem::AssistantTurn {
                id,
                turn_id,
                work,
                prose,
                is_streaming,
                error,
            } => {
                let full_prose = prose.clone();
                let menu_prose = prose.clone();
                let menu_md = prose.clone();
                let menu_preview = prose.clone();
                let group_name = SharedString::from(format!("asst-msg-{id}"));
                let is_latest = !*is_streaming
                    && self.latest_settled_assistant_turn_id() == Some(turn_id.as_str());
                let trigger_prompt = if !*is_streaming {
                    self.trigger_user_prompt_for_item(idx)
                } else {
                    None
                };
                let retry_prompt_for_turn = trigger_prompt.clone();
                let is_turn_running_for_turn = self.bridge.read(cx).is_active_turn_running();
                let action_strip = if !*is_streaming {
                    self.render_assistant_action_strip(
                        id,
                        turn_id,
                        full_prose,
                        trigger_prompt,
                        is_latest,
                        group_name.clone(),
                        t,
                        cx,
                    )
                } else {
                    None
                };
                let cached_blocks = if prose.is_empty() {
                    Vec::new()
                } else {
                    self.md_cache.parse_incremental(prose, t).blocks
                };
                let work_el = work.as_deref().map(|w| {
                    let sel_ctx = self.make_selection_context(idx, t);
                    self.render_work_summary(w, mode, false, Some(&sel_ctx), t, cx)
                });
                let md_el = if !cached_blocks.is_empty() {
                    let sel_ctx = self.make_selection_context(idx, t);
                    let opts = MarkdownRenderOptions {
                        copied_key: self.copied_key.as_deref(),
                        wrapped_keys: Some(&self.wrapped_code_blocks),
                        on_copy_code: &self.md_on_copy_code,
                        on_run_code: Some(&self.md_on_run_code),
                        on_toggle_wrap: Some(&self.md_on_toggle_wrap),
                        on_code_context_menu: Some(&self.md_on_code_menu),
                        resolve_file_path: Some(&self.md_resolve_file_path),
                        on_open_file: Some(&self.md_on_open_file),
                        selection: Some(&sel_ctx),
                        tail_fade: None,
                    };
                    Some(render_cached_markdown_blocks(id, &cached_blocks, t, &opts))
                } else {
                    None
                };
                let has_code_or_artifact = cached_blocks.iter().any(|cb| {
                    cb.blocks
                        .iter()
                        .any(|b| matches!(b, crate::markdown::MdBlock::CodeBlock { .. }))
                }) || prose.len() > 240;
                let extracted_plan = if !*is_streaming {
                    extract_structured_plan(id, prose)
                } else {
                    None
                };
                let plan_approved = extracted_plan
                    .as_ref()
                    .is_some_and(|p| self.bridge.read(cx).approved_plan_ids.contains(&p.id));
                let file_change_strip = if !*is_streaming {
                    work.as_deref()
                        .filter(|w| !w.file_changes.is_empty())
                        .map(|w| self.render_turn_checkpoint_card(turn_id, w, t, cx))
                } else {
                    None
                };
                let artifacts_strip = if !*is_streaming {
                    self.render_referenced_artifacts_strip(id, prose, work.as_deref(), t, cx)
                } else {
                    None
                };

                div()
                    .group(group_name.clone())
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(SPACE_2))
                    .when(!menu_prose.is_empty(), |el| {
                        el.on_mouse_down(
                            MouseButton::Right,
                            cx.listener(move |this, ev: &gpui::MouseDownEvent, window, cx| {
                                cx.stop_propagation();
                                let c_copy =
                                    this.selected_text().unwrap_or_else(|| menu_prose.clone());
                                let c_resp = menu_prose.clone();
                                let c_md = menu_md.clone();
                                let c_prev = menu_preview.clone();
                                let bridge_prev = this.bridge.clone();
                                let mut entries = vec![
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new("asst-copy", "Copy", move |_, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                c_copy.clone(),
                                            ));
                                        })
                                        .with_shortcut("Ctrl+C")
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-response",
                                            "Copy Response",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_resp.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Copy),
                                    ),
                                    ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-copy-md",
                                            "Copy as Markdown",
                                            move |_, cx| {
                                                cx.write_to_clipboard(ClipboardItem::new_string(
                                                    c_md.clone(),
                                                ));
                                            },
                                        )
                                        .with_icon(StudioIcon::Code),
                                    ),
                                ];
                                if has_code_or_artifact {
                                    entries.push(ContextMenuEntry::Separator);
                                    entries.push(ContextMenuEntry::Action(
                                        ContextMenuItem::new(
                                            "asst-open-preview",
                                            "Open in Preview",
                                            move |_, cx| {
                                                bridge_prev.update(cx, |b, cx| {
                                                    b.open_inline_preview(
                                                        "response.md".into(),
                                                        c_prev.clone(),
                                                        Some("markdown".into()),
                                                        cx,
                                                    );
                                                });
                                            },
                                        )
                                        .with_icon(StudioIcon::File),
                                    ));
                                }
                                this.show_context_menu(ev.position, entries, window, cx);
                            }),
                        )
                    })
                    .when_some(work_el, |el, w_el| el.child(w_el))
                    .when_some(md_el, |el, m_el| el.child(m_el))
                    .when_some(extracted_plan, |el, plan| {
                        el.child(self.render_plan_card(&plan, plan_approved, None, t, cx))
                    })
                    .when_some(file_change_strip, |el, strip| el.child(strip))
                    .when_some(artifacts_strip, |el, strip| el.child(strip))
                    .when(
                        *is_streaming
                            && prose.is_empty()
                            && work.is_none()
                            && self.bridge.read(cx).active_session_launch_state().is_none(),
                        |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_2))
                                    .text_size(px(TYPE_UI))
                                    .text_color(self.active_status_color(t))
                                    .child(MonolithIndicator::render(
                                        format!("turn-monolith-{id}"),
                                        t,
                                        16.0,
                                        MonolithState::Working,
                                        self.motion_reduce,
                                    ))
                                    .child("Thinking…"),
                            )
                        },
                    )
                    .when_some(error.as_ref(), |el, err| {
                        let retry_el = retry_prompt_for_turn.clone().map(|rp| {
                            let btn_id = SharedString::from(format!("turn-error-retry-{id}"));
                            StudioButton::new(
                                btn_id,
                                "Retry",
                                t,
                                ButtonVariant::Hairline,
                                Some(StudioIcon::Refresh),
                                is_turn_running_for_turn,
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.bridge.update(cx, |b, cx| {
                                    let _ = b.retry_prompt_for_turn(rp.clone(), cx);
                                });
                            }))
                            .into_any_element()
                        });
                        el.child(StudioCallout::render(
                            t,
                            CalloutTone::Error,
                            "Turn failed",
                            Some(err.clone().into()),
                            retry_el,
                        ))
                    })
                    .when_some(action_strip, |el, strip| el.child(strip))
                    .into_any_element()
            }
            TranscriptItem::ApprovalCard { approval, .. } => {
                self.render_approval_card(approval, t, cx)
            }
            TranscriptItem::UserQuestionCard { question, .. } => {
                let (step_idx, step_total) = self
                    .current_items(cx)
                    .2
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::UserQuestionCard { question: q, .. } => {
                            Some(q.approval_id.as_str().to_string())
                        }
                        _ => None,
                    })
                    .enumerate()
                    .fold((0, 0), |(found, count), (i, id)| {
                        let next_found = if id == question.approval_id.as_str() {
                            i
                        } else {
                            found
                        };
                        (next_found, count + 1)
                    });
                self.render_question_card(question, step_idx, step_total.max(1), cx)
            }
        };

        let is_last_item = idx + 1 == self.cached_items.len();
        let (pt_px, pb_px) = match item {
            TranscriptItem::UserMessage { .. } => (16.0, if is_last_item { 28.0 } else { 10.0 }),
            TranscriptItem::AssistantBlock {
                is_first_in_turn, ..
            } => (
                if *is_first_in_turn { 10.0 } else { 5.5 },
                if is_last_item { 28.0 } else { 5.5 },
            ),
            TranscriptItem::AssistantWork { .. } => (8.0, if is_last_item { 28.0 } else { 4.0 }),
            TranscriptItem::AssistantReasoningStep { .. } => {
                (2.0, if is_last_item { 28.0 } else { 2.0 })
            }
            TranscriptItem::AssistantFooter { .. } => (4.0, if is_last_item { 28.0 } else { 10.0 }),
            _ => (8.0, if is_last_item { 28.0 } else { 8.0 }),
        };
        div()
            .w_full()
            .px(px(SPACE_6))
            .pt(px(pt_px))
            .pb(px(pb_px))
            .flex()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(760.0))
                    .min_w_0()
                    .when(is_search_match, |el| {
                        el.rounded(px(RADIUS_SM)).bg(if is_active_search_match {
                            t.tint_accent
                        } else {
                            t.surface
                        })
                    })
                    .child(inner),
            )
            .into_any_element()
    }

    fn render_search_bar(&self, t: StudioTheme, cx: &mut Context<Self>) -> AnyElement {
        let (active, total) = self.search_status();
        let counter = format!("{active} / {total}");

        div()
            .absolute()
            .top(px(10.0))
            .left(px(12.0))
            .right(px(12.0))
            .flex()
            .justify_end()
            .child(
                div()
                    .id("transcript-search-bar")
                    .debug_selector(|| "transcript-search-bar".to_string())
                    .key_context("TranscriptSearch")
                    .track_focus(&self.search_focus_handle)
                    .on_action(cx.listener(Self::on_search_prev))
                    .on_action(cx.listener(Self::on_search_next))
                    .on_action(cx.listener(Self::on_search_close))
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .w(px(320.0))
                    .max_w_full()
                    .min_w_0()
                    .h(px(34.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_MD))
                    .bg(t.surface_floating)
                    .border_1()
                    .border_color(t.grid_major)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_SM, t.ink_muted))
                    .child(div().flex_1().min_w_0().child(self.search_input.clone()))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(TYPE_BADGE))
                            .text_color(if total > 0 {
                                t.ink_secondary
                            } else {
                                t.ink_muted
                            })
                            .flex_shrink_0()
                            .child(counter),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-prev",
                            t,
                            StudioIcon::ChevronUp,
                            22.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Previous match (Shift+Enter)"))
                        .on_click(cx.listener(|this, _, _, cx| this.prev_search_match(cx))),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-next",
                            t,
                            StudioIcon::ChevronDown,
                            22.0,
                            t.ink_secondary,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Next match (Enter)"))
                        .on_click(cx.listener(|this, _, _, cx| this.next_search_match(cx))),
                    )
                    .child(
                        StudioButton::icon_only(
                            "transcript-search-close",
                            t,
                            StudioIcon::Close,
                            22.0,
                            t.ink_muted,
                            t.surface_hover,
                        )
                        .tooltip(studio_tooltip(t, "Close search (Esc)"))
                        .on_click(cx.listener(|this, _, window, cx| this.close_search(window, cx))),
                    ),
            )
            .into_any_element()
    }
}

impl Render for TranscriptView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render_scope(crate::perf::PerfView::Transcript);
        #[cfg(test)]
        {
            self.render_count += 1;
        }
        self.advance_motion(window, cx);
        let t = self.theme(cx);
        let (_, mode, items) = self.current_items(cx);
        let (has_provider, launch_info, ws_root, tree_rev, session_id) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.has_configured_provider(),
                    b.active_session_launch_state(),
                    b.bootstrap.workspace.root.clone(),
                    b.file_tree_revision,
                    b.active_session_id.as_ref().map(|s| s.as_str().to_string()),
                )
            });
        self.file_resolve_cache
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .sync_root(ws_root.clone(), tree_rev);
        self.sync_workspace_image_cache(ws_root, tree_rev, session_id, window);
        self.live_follow_shared.set(self.live_follow);
        let reduce_motion = self.motion_reduce;

        if items.is_empty() && launch_info.is_none() {
            return div()
                .flex_1()
                .min_h_0()
                .w_full()
                .bg(t.ground)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(SPACE_3))
                .px(px(SPACE_6))
                .child(icon(StudioIcon::Emblem, ICON_XL, t.pyrite))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(SPACE_1))
                        .child(
                            div()
                                .text_size(px(TYPE_HEADING))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.ink_bright)
                                .child("Skarn"),
                        )
                        .child(
                            div()
                                .text_size(px(TYPE_COMPACT))
                                .text_color(t.ink_secondary)
                                .child(
                                    "Ask anything or start an agent task in the composer below.",
                                ),
                        ),
                )
                .when(!has_provider, |el| {
                    el.child(
                        div().w_full().max_w(px(540.0)).child(StudioCallout::render(
                            t,
                            CalloutTone::Accent,
                            "No AI provider configured",
                            Some(crate::settings_modal::SETTINGS_PROVIDERS_KEY_NOTE.into()),
                            Some(
                                StudioButton::new(
                                    "onboarding-configure-provider",
                                    "Configure Provider",
                                    t,
                                    ButtonVariant::Accent,
                                    Some(StudioIcon::Settings),
                                    false,
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.bridge.update(cx, |b, cx| {
                                        b.open_settings(SettingsTab::Providers, cx);
                                    });
                                }))
                                .into_any_element(),
                            ),
                        )),
                    )
                })
                .into_any_element();
        }

        let max_offset = self.list_state.max_offset_for_scrollbar().y;
        let current_offset = -self.list_state.scroll_px_offset_for_scrollbar().y;
        let viewport_height = self.list_state.viewport_bounds().size.height;
        let show_scrollbar = max_offset > px(1.0) && viewport_height > px(0.0);
        let dist_from_bottom = (f32::from(max_offset) - f32::from(current_offset)).max(0.0);
        // Never auto-re-engage `FollowMode::Tail` inside `render()`: streaming
        // deltas, timer ticks, and pre-layout scroll offsets can momentarily
        // report `dist_from_bottom <= 24.0` after the user scrolled upward.
        let show_jump_pill = show_scrollbar && !self.live_follow && dist_from_bottom > 24.0;
        let list_for_scrollbar = self.list_state.clone();
        let live_follow_for_scrollbar = self.live_follow_shared.clone();
        let last_sb_state = self.last_scrollbar_state.clone();
        let last_sb_geom = self.last_painted_scrollbar.clone();

        let list_entity = cx.entity().clone();
        let items_for_render = items;

        let search_open = self.search_open;
        let search_bar = search_open.then(|| self.render_search_bar(t, cx));
        let answered_receipts = self.bridge.read_with(cx, |b, _| {
            b.active_session_id
                .as_ref()
                .map(|sid| b.answered_questions_for_session(sid).to_vec())
                .unwrap_or_default()
        });

        let menu_el = self.context_menu.clone();
        let show_copied_selection = self.copied_key.as_deref() == Some("selection");
        self.selectable_registry.clear();
        div()
            .id("transcript-viewport-root")
            .key_context("Transcript")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_copy))
            .on_action(cx.listener(Self::on_clear_selection))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(Self::on_transcript_mouse_down),
            )
            .on_mouse_move(cx.listener(Self::on_transcript_mouse_move))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_transcript_mouse_up))
            .relative()
            .flex_1()
            .min_h_0()
            .w_full()
            .bg(t.ground)
            .flex()
            .flex_row()
            .overflow_hidden()
            .on_scroll(cx.listener(|this, ev: &gpui::ScrollEvent, _window, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(20.0)).y);
                if dy > 0.5 {
                    // User manually scrolled upward: detach permanently from tail
                    // (`FollowMode::Normal`) until they explicitly scroll back down,
                    // click Jump to latest, switch sessions, or send a new message.
                    this.last_scroll_was_down.set(false);
                    this.wheel_pending_tail_reengage = false;
                    if !this.wheel_scroll_spring.is_settled() {
                        this.wheel_scroll_spring.snap_to(0.0);
                        this.last_wheel_applied = 0.0;
                    }
                    if this.live_follow {
                        this.live_follow = false;
                        this.list_state.set_follow_mode(FollowMode::Normal);
                        #[cfg(test)]
                        {
                            this.notify_count += 1;
                        }
                        cx.notify();
                    }
                } else if dy < -0.5 {
                    this.last_scroll_was_down.set(true);
                    if this.distance_from_bottom() <= 24.0 && !this.live_follow {
                        this.live_follow = true;
                        this.list_state.set_follow_mode(FollowMode::Tail);
                        #[cfg(test)]
                        {
                            this.notify_count += 1;
                        }
                        cx.notify();
                    }
                }
            }))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .child(
                        list(self.list_state.clone(), move |ix, _window, cx| {
                            let Some(item) = items_for_render.get(ix) else {
                                return div().into_any_element();
                            };
                            list_entity
                                .update(cx, |view, cx| view.render_item(ix, item, mode, t, cx))
                        })
                        .flex_1()
                        .min_h_0()
                        .w_full(),
                    )
                    .when_some(launch_info.clone(), |col, (plane, launch)| {
                        let now_ms = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map(|d| d.as_millis() as u64)
                            .unwrap_or(launch.started_at_ms);
                        let elapsed = elapsed_secs_since_ms(launch.started_at_ms, now_ms);
                        let title = launch_title(&plane);
                        let meta = format_launch_meta(launch.stage, elapsed);
                        let phase_secs = self.launch_phase_secs;
                        col.child(
                            div()
                                .id("transcript-agent-launch-row")
                                .debug_selector(|| "transcript-agent-launch-row".into())
                                .w_full()
                                .flex_shrink_0()
                                .px(px(SPACE_5))
                                .py(px(SPACE_1))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(px(760.0))
                                        .min_w_0()
                                        .overflow_hidden()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .child(AgentLaunchEmblem::render(
                                                    "transcript-launch",
                                                    plane.kind,
                                                    t,
                                                    14.0,
                                                    phase_secs,
                                                    reduce_motion,
                                                ))
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .overflow_hidden()
                                                        .flex()
                                                        .items_center()
                                                        .gap(px(SPACE_2))
                                                        .child(
                                                            div()
                                                                .flex_1()
                                                                .min_w_0()
                                                                .overflow_hidden()
                                                                .text_size(px(TYPE_META))
                                                                .font_weight(FontWeight::NORMAL)
                                                                .text_color(t.ink_secondary)
                                                                .truncate()
                                                                .child(title),
                                                        )
                                                        .child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .whitespace_nowrap()
                                                                .font_family(FONT_MONO)
                                                                .font_features(tabular_nums())
                                                                .text_size(px(TYPE_BADGE))
                                                                .text_color(t.ink_muted)
                                                                .child(meta),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .id("transcript-launch-stop-btn")
                                                .debug_selector(|| {
                                                    "transcript-launch-stop-btn".into()
                                                })
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .h(px(20.0))
                                                .px(px(SPACE_2))
                                                .rounded(px(RADIUS_2))
                                                .hover(|s| {
                                                    s.bg(t.surface_hover).text_color(t.ink_primary)
                                                })
                                                .active(|s| s.bg(t.surface_active))
                                                .tooltip(studio_tooltip(t, "Stop (Esc)"))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_1))
                                                .text_size(px(TYPE_BADGE))
                                                .text_color(t.ink_muted)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.stop_active_turn(cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Stop, ICON_XS, t.ink_muted))
                                                .child("Stop"),
                                        ),
                                ),
                        )
                    })
                    // Discrete mouse-wheel (`ScrollDelta::Lines`) smoothing interceptor.
                    // Painted immediately after `list(...)` so in reverse Bubble order it runs
                    // BEFORE `list`'s own scroll handler, while running AFTER overlays/receipts
                    // painted later. Trackpad `ScrollDelta::Pixels` gestures pass straight through.
                    .child({
                        let weak_wheel = cx.weak_entity();
                        let think_scroll = self.expanded_thinking_scroll.clone();
                        canvas(
                            |bounds, window, _| {
                                window.insert_hitbox(bounds, gpui::HitboxBehavior::Normal)
                            },
                            move |_bounds, hitbox, window, _cx| {
                                let weak = weak_wheel.clone();
                                let think_scroll = think_scroll.clone();
                                window.on_mouse_event(
                                    move |ev: &ScrollEvent, phase, window, cx| {
                                        if phase != DispatchPhase::Bubble
                                            || !hitbox.should_handle_scroll(window)
                                            || cx.reduce_motion()
                                            || ev.modifiers.control
                                            || ev.modifiers.platform
                                        {
                                            return;
                                        }
                                        let ScrollDelta::Lines(pt) = ev.delta else {
                                            return;
                                        };
                                        if pt.y.abs() <= f32::EPSILON || pt.x.abs() > pt.y.abs() {
                                            return;
                                        }
                                        if f32::from(think_scroll.max_offset().y) > 0.5
                                            && think_scroll.bounds().contains(&ev.position)
                                        {
                                            return;
                                        }
                                        cx.stop_propagation();
                                        let impulse_down_px = -pt.y * 20.0;
                                        let _ = weak.update(cx, |this, cx| {
                                            this.push_wheel_impulse(impulse_down_px, cx);
                                        });
                                    },
                                );
                            },
                        )
                        .absolute()
                        .inset_0()
                        .size_full()
                    })
                    .when(!answered_receipts.is_empty(), |col| {
                        col.child(
                            div()
                                .id("transcript-question-receipts")
                                .w_full()
                                .flex_shrink_0()
                                .max_h(px(160.0))
                                .overflow_y_scroll()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .px(px(SPACE_6))
                                .py(px(SPACE_2))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(px(SPACE_1))
                                .children(answered_receipts.into_iter().map(|receipt| {
                                    div()
                                        .w_full()
                                        .max_w(px(760.0))
                                        .child(render_answered_receipt(&receipt, t))
                                })),
                        )
                    }),
            )
            .when_some(search_bar, |el, bar| el.child(bar))
            .when(show_copied_selection, |el| {
                let bottom_px = if show_jump_pill { 42.0 } else { SPACE_2 };
                el.child(
                    div()
                        .absolute()
                        .bottom(px(bottom_px))
                        .right(px(SPACE_4))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id("transcript-copied-selection-pill")
                                .h(px(26.0))
                                .px(px(SPACE_3))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.ok.alpha(0.55))
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ok)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .child(icon(StudioIcon::Check, ICON_SM, t.ok))
                                .child("Copied selection"),
                        ),
                )
            })
            .when(show_jump_pill, |el| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(SPACE_2))
                        .right(px(SPACE_4))
                        .flex()
                        .justify_end()
                        .child(
                            div()
                                .id("transcript-jump-to-latest")
                                .h(px(26.0))
                                .px(px(SPACE_3))
                                .rounded(px(RADIUS_PILL))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(SPACE_1))
                                .text_size(px(TYPE_META))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.ink_bright)
                                .occlude()
                                .on_scroll(|_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.jump_to_latest(cx);
                                }))
                                .child(icon(StudioIcon::ChevronDown, ICON_SM, t.pyrite))
                                .child("Jump to latest"),
                        ),
                )
            })
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _cx| {
                        let vp_h = f32::from(list_for_scrollbar.viewport_bounds().size.height);
                        let raw_max = f32::from(list_for_scrollbar.max_offset_for_scrollbar().y);
                        let cur_off =
                            f32::from(-list_for_scrollbar.scroll_px_offset_for_scrollbar().y);
                        let live = live_follow_for_scrollbar.get();
                        let (prev_vp_h, prev_max) = last_sb_state.get();
                        let (geom, next_max) = compute_scrollbar_thumb(
                            vp_h, raw_max, cur_off, live, prev_vp_h, prev_max,
                        );
                        last_sb_state.set((vp_h, next_max));
                        last_sb_geom.set(geom);
                        if !geom.show {
                            return;
                        }
                        let track_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x, bounds.origin.y),
                            gpui::size(px(6.0), bounds.size.height),
                        );
                        window.paint_quad(gpui::fill(track_bounds, t.ground));
                        let border_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x, bounds.origin.y),
                            gpui::size(px(1.0), bounds.size.height),
                        );
                        window.paint_quad(gpui::fill(border_bounds, t.grid_minor));
                        let thumb_bounds = gpui::Bounds::new(
                            gpui::point(bounds.origin.x + px(1.0), bounds.origin.y + px(geom.top)),
                            gpui::size(px(4.0), px(geom.height)),
                        );
                        window.paint_quad(
                            gpui::fill(thumb_bounds, t.grid_intersect)
                                .corner_radii(gpui::Corners::all(px(RADIUS_PILL))),
                        );
                    },
                )
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .w(px(6.0)),
            )
            .when_some(menu_el, |el, menu| el.child(menu))
            .into_any_element()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ToolActivityCategory {
    Read,
    Search,
    Command,
    Edit,
    Other,
}

fn classify_completed_tool(tool: &ToolWorkItem) -> Option<ToolActivityCategory> {
    if !tool.finished || tool.is_err || tool.policy_blocked {
        return None;
    }
    match tool.tool_name.as_str() {
        "spawn_subagent" | "ask_user_question" | "ask_user" | "todo_write" | "exit_plan_mode"
        | "plan" => None,
        "edit_file" | "write_file" | "apply_patch" => Some(ToolActivityCategory::Edit),
        "read_file" | "read" | "view_file" | "list_dir" | "list_directory" | "find_files"
        | "glob" | "read_dir" => Some(ToolActivityCategory::Read),
        "search" | "grep" | "grep_search" | "search_files" | "ripgrep" | "web_search"
        | "search_web" | "fetch_url" | "web_fetch" => Some(ToolActivityCategory::Search),
        "bash" | "run_command" | "shell" | "execute" | "exec" | "terminal" => {
            Some(ToolActivityCategory::Command)
        }
        _ => Some(ToolActivityCategory::Other),
    }
}

fn summarize_completed_activity_group(tools: &[&ToolWorkItem]) -> String {
    let mut searches = 0usize;
    let mut reads = 0usize;
    let mut commands = 0usize;
    let mut others = 0usize;
    for tool in tools {
        match classify_completed_tool(tool) {
            Some(ToolActivityCategory::Search) => searches += 1,
            Some(ToolActivityCategory::Read) => reads += 1,
            Some(ToolActivityCategory::Command) => commands += 1,
            Some(ToolActivityCategory::Other) => others += 1,
            Some(ToolActivityCategory::Edit) | None => {}
        }
    }
    let mut parts = Vec::new();
    if searches > 0 {
        parts.push(format!(
            "Searched {searches} {}",
            if searches == 1 { "query" } else { "queries" }
        ));
    }
    if reads > 0 {
        parts.push(format!(
            "Read {reads} {}",
            if reads == 1 { "file" } else { "files" }
        ));
    }
    if commands > 0 {
        parts.push(format!(
            "Ran {commands} {}",
            if commands == 1 { "command" } else { "commands" }
        ));
    }
    if others > 0 {
        parts.push(format!(
            "Called {others} {}",
            if others == 1 { "tool" } else { "tools" }
        ));
    }
    if parts.is_empty() {
        format!("{} steps", tools.len())
    } else {
        parts.join(" · ")
    }
}

fn summarize_completed_edit_group(tools: &[&ToolWorkItem]) -> (String, Option<(usize, usize)>) {
    let mut paths: Vec<String> = Vec::new();
    let mut total_add = 0usize;
    let mut total_del = 0usize;
    for tool in tools {
        let path = tool.target_hint().replace('\\', "/");
        if !path.is_empty() && !paths.iter().any(|p| p == &path) {
            paths.push(path);
        }
        let (a, d) = compute_tool_line_delta(tool);
        total_add += a;
        total_del += d;
    }
    let label = if paths.len() == 1 {
        format!("Edited {}", paths[0])
    } else {
        format!("Edited {} files", paths.len())
    };
    (label, Some((total_add, total_del)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime_bridge::TurnTiming;
    use crate::theme::ThemeVariant;
    use skarn_protocol::{
        AgentModeDto, AgentSessionLiveDto, AgentTimelineEntryDto, AgentTimelineEventDto,
        AgentTurnDoneDto, ChatDeltaDto, MessageDto, MessageId, MessageRole, RequestId,
        ToolCallStartedDto, ToolResultDto, TurnId,
    };

    #[gpui::test]
    async fn two_round_turn_renders_single_summary_across_all_modes_and_themes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_tx_u3").expect("sid");
        let req = RequestId::new("req_tx_u3").expect("req");
        let t1 = TurnId::new("t_r1").expect("t1");
        let t2 = TurnId::new("t_r2").expect("t2");
        let m_final = MessageId::new("m_final").expect("mf");
        let relaunch =
            "The first agent hit its tool-iteration cap before reporting. Relaunching...";

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Two round turn".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_user").expect("mu"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Inspect composer and fix bug".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: m_final.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Fixed cleanly after relaunch.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c1".into(),
                        tool_name: "subagent".into(),
                        args_json: "{}".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c1".into(),
                        result_summary: "cap hit".into(),
                        is_err: true,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        message_id: MessageId::new("m_int").expect("mi"),
                        sequence: 1,
                        text: relaunch.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c2".into(),
                        tool_name: "edit_file".into(),
                        args_json: r#"{"path":"composer.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c2".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        message_id: m_final,
                        sequence: 1,
                        text: "Fixed cleanly after relaunch.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 7,
                    event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        total_tokens: 500,
                        cost_usd: 0.0,
                        num_tools: 2,
                        approved: 0,
                        denied: 0,
                        completed: true,
                        end_message: "ok".into(),
                        model_id: Some("test/model".into()),
                        error: None,
                        context_usage: None,
                    }),
                },
            ],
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

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            let per_sess = b.turn_timings.entry(sid_for_open.clone()).or_default();
                            per_sess.insert(
                                "t_r1".into(),
                                TurnTiming {
                                    started_at_ms: 1_000,
                                    finished_at_ms: Some(9_000),
                                },
                            );
                            per_sess.insert(
                                "t_r2".into(),
                                TurnTiming {
                                    started_at_ms: 9_000,
                                    finished_at_ms: Some(19_600),
                                },
                            );
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for theme in [
            ThemeVariant::BasaltDark,
            ThemeVariant::AlabasterDaylight,
            ThemeVariant::CordieriteGalaxy,
        ] {
            for mode in TranscriptViewMode::ALL {
                vcx.update(|_, cx| {
                    bridge.update(cx, |b, cx| {
                        b.theme_variant = theme;
                        b.view_mode = mode;
                        cx.notify();
                    });
                });
                vcx.draw(
                    gpui::point(px(0.0), px(0.0)),
                    gpui::size(px(900.0), px(640.0)),
                    |_, _| gpui::div(),
                );
                let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
                let works: Vec<_> = items
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::AssistantWork { work, .. } => Some(work.as_ref()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    works.len(),
                    1,
                    "expected single TurnWorkSummaryData in {mode:?}"
                );
                let w = works[0];
                assert_eq!(w.unresolved_issues, 0);
                assert_eq!(w.recovered_issues, 1);
                assert!((w.duration_seconds - 18.6).abs() < 0.01);
                assert_eq!(w.interim_narrations, vec![relaunch.to_string()]);
                let prose_blocks: Vec<_> = items
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                            Some(raw_markdown.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(prose_blocks, vec!["Fixed cleanly after relaunch."]);
            }
        }
    }

    #[gpui::test]
    async fn final_summary_renders_below_work_summary_in_normal_and_summary_modes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let sid = SessionId::new("sess_hotfix1_final").expect("sid");
        let req = RequestId::new("req_hotfix1_final").expect("req");
        let t1 = TurnId::new("t_hf1").expect("t1");
        let t2 = TurnId::new("t_hf2").expect("t2");

        let mut session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Hotfix 1 Final Answer".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_hf1").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Fix the bug and summarize".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c_read".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"src/lib.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        call_id: "c_read".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                // Final round has reasoning + visible final summary, plus a non-mutating
                // todo_write tool call and NO trailing durable message.
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        message_id: MessageId::new("m_a_hf2").expect("ma"),
                        sequence: 1,
                        text: "<think>Verifying all edge cases before finishing.</think>\n\nAll three hotfix items are implemented and passing.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c_todo".into(),
                        tool_name: "todo_write".into(),
                        args_json: r#"{"todos":[]}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        call_id: "c_todo".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
            ],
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
        // Attach a pending interactive question to prove it NEVER becomes a binary ApprovalCard.
        session.approvals.push(ApprovalNeededDto {
            request_id: RequestId::new("req_q_hf1").expect("req"),
            session_id: sid.clone(),
            turn_id: TurnId::new("t_hf2").expect("turn"),
            approval_id: skarn_protocol::ApprovalId::new("q_hf1").expect("qid"),
            tool_name: "ask_user_question".into(),
            path_or_command: "Which test profile should run?".into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: Some("Test Profile".into()),
                question: "Which test profile should run?".into(),
                options: vec![skarn_protocol::QuestionPromptOptionDto {
                    id: "opt_fast".into(),
                    label: "Fast unit tests".into(),
                    description: Some("Runs targeted crates".into()),
                }],
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: Some(RiskLevelDto::Low),
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        });

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for mode in [TranscriptViewMode::Normal, TranscriptViewMode::Summary] {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    b.view_mode = mode;
                    cx.notify();
                });
            });
            vcx.draw(
                gpui::point(px(0.0), px(0.0)),
                gpui::size(px(900.0), px(640.0)),
                |_, _| gpui::div(),
            );
            let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
            let work_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork");
            let block_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                .expect("AssistantBlock");
            let question_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::UserQuestionCard { .. }))
                .expect("interactive UserQuestionPrompt must NEVER be misrouted into ApprovalCard");
            assert!(
                work_idx < block_idx && block_idx < question_idx,
                "expected Work < Block < Question order"
            );
            let TranscriptItem::AssistantWork { work: w, .. } = &items[work_idx] else {
                unreachable!();
            };
            assert!(
                w.thought.contains("Verifying all edge cases"),
                "reasoning should stay inside TurnWorkSummary"
            );
            assert!(
                w.interim_narrations.is_empty(),
                "final summary must NOT be trapped inside interim_narrations"
            );
            let TranscriptItem::AssistantBlock { raw_markdown, .. } = &items[block_idx] else {
                unreachable!();
            };
            assert_eq!(
                raw_markdown, "All three hotfix items are implemented and passing.",
                "final summary must render visibly below TurnWorkSummary in {mode:?}"
            );
        }
    }

    #[gpui::test]
    async fn live_streaming_deltas_render_incrementally_before_turn_done_or_stop(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_live_stream").expect("sid");
        let req = RequestId::new("req_live_stream").expect("req");
        let turn = TurnId::new("t_live_stream").expect("turn");
        let msg = MessageId::new("m_live_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Live streaming test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_stream").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Explain block memoization with a Rust snippet".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // 1. First delta creates the streaming assistant row immediately (NO TurnDone/Stop).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(vec![make_delta(1, 1, "First ")], cx);
                assert!(
                    notify_now,
                    "first delta of a streaming message must flush immediately"
                );
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_1 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 2);
            assert_eq!(view.list_state.item_count(), 2);
            match &view.cached_items[1] {
                TranscriptItem::AssistantBlock {
                    raw_markdown,
                    turn_finished,
                    ..
                } => {
                    assert!(!*turn_finished);
                    raw_markdown.clone()
                }
                other => panic!("expected AssistantBlock, got {other:?}"),
            }
        });
        assert!(prose_1.starts_with("First"));

        // 2. Subsequent deltas go through the real 50ms coalescing path and MUST appear after flush.
        let epoch_before = bridge.read_with(&vcx, |b, _| b.transcript_epoch);
        let delta_seq_before = bridge.read_with(&vcx, |b, _| b.streaming_delta_seq);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(
                    vec![
                        make_delta(2, 2, "chunk.\n\n```rust\n"),
                        make_delta(3, 3, "fn stream() {}"),
                    ],
                    cx,
                );
                assert!(
                    !notify_now,
                    "subsequent deltas should coalesce on the 50ms timer"
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let (epoch_after, delta_seq_after) =
            bridge.read_with(&vcx, |b, _| (b.transcript_epoch, b.streaming_delta_seq));
        assert_eq!(
            epoch_after, epoch_before,
            "pure delta flush should stay on fast path"
        );
        assert!(
            delta_seq_after > delta_seq_before,
            "coalesced flush must bump streaming_delta_seq"
        );
        let prose_2 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 3, "user + paragraph + code block");
            assert_eq!(view.list_state.item_count(), 3);
            let joined: Vec<&str> = view
                .cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock {
                        raw_markdown,
                        turn_finished,
                        ..
                    } => {
                        assert!(!*turn_finished);
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect();
            joined.join("\n\n")
        });
        assert!(
            prose_2.len() > prose_1.len(),
            "streamed prose must grow before TurnDone"
        );
        assert!(prose_2.contains("fn stream() {}"));

        // 3. An unrelated non-delta event arriving during coalescing must NOT drop pending deltas.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now =
                    b.apply_runtime_events(vec![make_delta(4, 4, "\n```\n\nDone.")], cx);
                assert!(!notify_now);
                let urgent_notify = b.apply_runtime_events(
                    vec![RuntimeEvent::Protocol {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: None,
                            request_id: None,
                            sequence: 5,
                            payload: FrontendEvent::DiagnosticsChanged(Vec::new()),
                        },
                    }],
                    cx,
                );
                assert!(urgent_notify);
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_3 = root.read_with(&vcx, |view, _| {
            view.cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock {
                        raw_markdown,
                        turn_finished,
                        ..
                    } => {
                        assert!(
                            !*turn_finished,
                            "still streaming with zero TurnDone/Stop sent"
                        );
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        });
        assert!(
            prose_3.contains("Done."),
            "pending delta must survive unrelated non-delta event"
        );
    }

    #[gpui::test]
    async fn tall_streaming_preserves_scroll_offset_and_timer_ticks_skip_splice(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_preserve").expect("sid");
        let req = RequestId::new("req_scroll_preserve").expect("req");
        let turn = TurnId::new("t_scroll_preserve").expect("turn");
        let msg = MessageId::new("m_scroll_preserve").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll preservation".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_scroll").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a long technical design doc".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open scroll test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Feed a tall (>1000px) streaming response with <think> + visible prose.
        let tall_body = (1..=60)
            .map(|i| {
                format!(
                    "Paragraph {i}: detailed architecture analysis line that adds vertical height.\n\n"
                )
            })
            .collect::<String>();
        let initial = format!("<think>Analyzing step 1</think>\n\n{tall_body}");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &initial)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // Scroll manually inside item 10 with live_follow paused.
        let target_offset = gpui::ListOffset {
            item_ix: 10,
            offset_in_item: px(8.0),
        };
        let splices_before = root.update(&mut vcx, |view, cx| {
            view.live_follow = false;
            view.list_state.scroll_to(target_offset);
            cx.notify();
            view.splice_count
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // 1. Timer-only tick (elapsed time advances, no content change) MUST NOT call splice.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let per = b.turn_timings.entry(sid.clone()).or_default();
                per.insert(
                    "t_scroll_preserve".into(),
                    crate::runtime_bridge::TurnTiming {
                        started_at_ms: now_unix_ms().saturating_sub(67_300),
                        finished_at_ms: None,
                    },
                );
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.splice_count, splices_before,
                "timer-only ticks must NOT call list_state.splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(off.item_ix, 10);
            assert!(
                (f32::from(off.offset_in_item) - 8.0).abs() < 1.0,
                "timer-only tick must preserve scroll offset, got {off:?}"
            );
        });

        // 2. Growing streamed chunk triggers splice, and MUST preserve item_ix + offset_in_item.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\n\nFinal streaming appendix line.\n\nMore prose.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert!(
                view.splice_count > splices_before,
                "content growth should trigger splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(
                off.item_ix, 10,
                "splice while !live_follow must preserve item_ix"
            );
            assert!(
                (f32::from(off.offset_in_item) - 8.0).abs() < 1.0,
                "splice while !live_follow must NOT snap offset_in_item back to 0, got {off:?}"
            );
        });
    }

    #[gpui::test]
    async fn thinking_block_renders_non_zero_height_and_advances_live_before_prose(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_think_vis").expect("sid");
        let req = RequestId::new("req_think_vis").expect("req");
        let turn = TurnId::new("t_think_vis").expect("turn");
        let msg = MessageId::new("m_think_vis").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Thinking visibility".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_think").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Think through this problem first".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open thinking window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Flush 1: `<think>` tokens with ZERO visible prose yet.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(
                    vec![make_delta(1, 1, "<think>Inspecting layout constraints.")],
                    cx,
                );
                assert!(notify_now);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line live-thinking-tail-well must not render"
        );
        let header_height_1 = vcx
            .debug_bounds("turn-work-trigger-t_think_vis")
            .expect("collapsed live thinking header must be laid out in real window")
            .size
            .height;
        let (thought_1, timeline_len_1) = root.read_with(&vcx, |view, _| {
            let work_idx = view
                .cached_items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork must exist during <think>");
            let TranscriptItem::AssistantWork { work, .. } = &view.cached_items[work_idx] else {
                unreachable!();
            };
            assert!(
                !work.has_visible_prose,
                "zero visible prose should be present yet"
            );
            (work.thought.clone(), work.timeline_steps.len())
        });
        assert!(
            header_height_1 >= px(28.0),
            "live thinking header must NEVER collapse to 0px inside list(); got {header_height_1:?}"
        );
        assert!(thought_1.contains("Inspecting layout constraints."));
        assert_eq!(timeline_len_1, 1);

        // Flush 2: more `<think>` tokens arrive through coalescing timer (zero visible prose still).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\nChecking tail splice invariants.\nDrafting regression tests.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line live-thinking-tail-well must remain absent after flush 2"
        );
        let header_height_2 = vcx
            .debug_bounds("turn-work-trigger-t_think_vis")
            .expect("collapsed live thinking header must remain laid out after flush 2")
            .size
            .height;
        let (thought_2, timeline_len_2) = root.read_with(&vcx, |view, _| {
            let work_idx = view
                .cached_items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork");
            let TranscriptItem::AssistantWork { work, .. } = &view.cached_items[work_idx] else {
                unreachable!();
            };
            (work.thought.clone(), work.timeline_steps.len())
        });
        assert!(
            header_height_2 >= px(28.0),
            "live thinking header must remain non-zero after flush 2 ({header_height_2:?})"
        );
        assert!(
            thought_2.contains("Drafting regression tests."),
            "thinking text must advance on flush 2"
        );
        assert_eq!(
            timeline_len_2, 3,
            "patch_streaming_tail MUST advance timeline_steps so thinking never appears stuck"
        );
        // Expanding shows the bounded matte card with live content.
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_think_vis".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let card_h = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("expanded live thinking card must render when toggled")
            .size
            .height;
        assert!(card_h > header_height_2 && card_h <= px(320.5));
    }

    #[gpui::test]
    async fn per_block_virtualization_and_tail_only_splice(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_per_block").expect("sid");
        let req = RequestId::new("req_per_block").expect("req");
        let turn = TurnId::new("t_per_block").expect("turn");
        let msg = MessageId::new("m_per_block").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Per-block virtualization".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_blk").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a 4-block markdown response".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open per-block window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream 4 blocks: H1 + paragraph + Rust code block + final paragraph.
        let four_blocks = "\
# Architecture

First paragraph explaining virtualization.

```rust
fn main() {
    println!(\"fast\");
}
```

Final paragraph start";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, four_blocks)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        let (item_count, tail_idx) = root.update(&mut vcx, |view, _| {
            assert_eq!(
                view.cached_items.len(),
                5,
                "user + 4 separate AssistantBlock items"
            );
            assert_eq!(view.list_state.item_count(), 5);
            for bi in 0..4 {
                assert!(matches!(
                    &view.cached_items[1 + bi],
                    TranscriptItem::AssistantBlock { block_index, .. } if *block_index == bi
                ));
            }
            view.spliced_ranges.clear();
            (view.cached_items.len(), view.cached_items.len() - 1)
        });
        assert_eq!(item_count, 5);
        assert_eq!(tail_idx, 4);

        // Append tokens to block 4 only -> MUST splice ONLY index 4..5, NEVER 1, 2, or 3.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(2, 2, " with more tokens.")], cx);
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.spliced_ranges,
                vec![(4..5, 1)],
                "appending tokens to block 4 must ONLY splice the final block index (4..5, 1)"
            );
            match &view.cached_items[4] {
                TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                    assert!(raw_markdown.contains("with more tokens."));
                }
                other => panic!("expected tail AssistantBlock, got {other:?}"),
            }
        });
    }

    #[gpui::test]
    async fn scroll_smoothness_and_anchor_stability_while_streaming(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_smooth").expect("sid");
        let req = RequestId::new("req_scroll_smooth").expect("req");
        let turn = TurnId::new("t_scroll_smooth").expect("turn");
        let msg = MessageId::new("m_scroll_smooth").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll smoothness".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_smooth").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Generate many paragraphs".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open scroll smoothness window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        let tall_md = (1..=40)
            .map(|i| format!("Section {i} paragraph with enough text to overflow viewport.\n\n"))
            .collect::<String>();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &tall_md)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // Scroll up via wheel event -> flips live_follow to false (1 notify).
        let center = gpui::point(px(450.0), px(210.0));
        let notifies_before = root.read_with(&vcx, |view, _| {
            assert!(view.live_follow);
            view.notify_count
        });
        vcx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let (notifies_after_flip, offset_anchor) = root.read_with(&vcx, |view, _| {
            assert!(!view.live_follow, "scroll up must pause live_follow");
            (view.notify_count, view.list_state.logical_scroll_top())
        });
        assert_eq!(
            notifies_after_flip,
            notifies_before + 1,
            "flipping live_follow true->false notifies exactly once"
        );

        // Subsequent upward wheel ticks while already !live_follow MUST NOT call cx.notify().
        for _ in 0..5 {
            vcx.simulate_event(gpui::ScrollEvent {
                position: center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(30.0))),
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
        }
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let (notifies_after_more_wheels, offset_after_wheels) = root.read_with(&vcx, |view, _| {
            assert!(!view.live_follow);
            (view.notify_count, view.list_state.logical_scroll_top())
        });
        assert_eq!(
            notifies_after_more_wheels, notifies_after_flip,
            "wheel ticks keeping live_follow==false must NOT trigger redundant cx.notify() rebuilds"
        );

        // Streaming new tail deltas MUST NOT shift or shake the visible scroll position.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\n\nTail appendix paragraph 41.\n\nTail appendix paragraph 42.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            let after_delta = view.list_state.logical_scroll_top();
            assert_eq!(
                after_delta.item_ix, offset_after_wheels.item_ix,
                "tail delta must not shift item_ix (was {offset_anchor:?})"
            );
            assert!(
                (f32::from(after_delta.offset_in_item)
                    - f32::from(offset_after_wheels.offset_in_item))
                .abs()
                    < 1.0,
                "tail delta must not shake offset_in_item: before={offset_after_wheels:?}, after={after_delta:?}"
            );
        });
    }

    #[gpui::test]
    async fn live_thinking_header_toggles_collapsed_and_expanded_without_zero_height(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_live_toggle").expect("sid");
        let req = RequestId::new("req_live_toggle").expect("req");
        let turn = TurnId::new("t_live_toggle").expect("turn");
        let msg = MessageId::new("m_live_toggle").expect("msg");
        let core_id = runtime.agents_snapshot().core_instance_id;

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Live thinking toggle".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_toggle").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Explain the layout".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    session_id: sid.clone(),
                    request_id: req.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.into(),
                }),
            },
        };

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let session_for_open = session.clone();
        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session_for_open];
                            b.active_session_id = Some(sid_for_open);
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open live toggle window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream initial `<think>` content (no visible prose yet).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        1,
                        "<think>Step one analysis.\nStep two verification.",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Default mode: Collapsed (single calm 1-line header, NO 8-line preview well).
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must not render in Collapsed default"
        );
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card").is_none(),
            "expanded card must not render in Collapsed default"
        );
        let default_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("collapsed header must render by default")
            .size
            .height;
        assert!(
            default_header_h >= px(28.0),
            "expected default collapsed header height >= 28px, got {default_header_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0
            );
        });

        // 2. Click header once -> Expanded (single bounded card, zero outer row explosion).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must never render when expanded"
        );
        let expanded_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("header must remain visible while expanded")
            .size
            .height;
        assert!(expanded_header_h >= px(28.0));
        let expanded_card_h = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("bounded expanded card must render")
            .size
            .height;
        assert!(
            expanded_card_h <= px(320.5),
            "expanded live thinking card must stay bounded <= 320px, got {expanded_card_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            let reason_count = view
                .cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                .count();
            assert_eq!(
                reason_count, 0,
                "live Expanded must not explode into outer AssistantReasoningStep rows"
            );
        });

        // Verify patch_streaming_tail updates the single bounded card in place while expanded!
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ =
                    b.apply_runtime_events(vec![make_delta(2, 2, "\nStep three synthesis.")], cx);
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        root.read_with(&vcx, |view, _| {
            let reason_count = view
                .cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                .count();
            assert_eq!(
                reason_count, 0,
                "patch_streaming_tail must never explode live reasoning into outer rows"
            );
            let has_step_three = view.cached_items.iter().any(|it| match it {
                TranscriptItem::AssistantWork { work, .. } => {
                    work.thought.contains("Step three synthesis.")
                }
                _ => false,
            });
            assert!(has_step_three, "expanded card must receive streamed delta");
        });

        // 3. Click header again -> straight back to Collapsed (single non-zero header row).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        assert!(vcx.debug_bounds("live-thinking-expanded-card").is_none());
        let collapsed_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("collapsed header must never collapse to 0px")
            .size
            .height;
        assert!(
            collapsed_header_h >= px(28.0),
            "expected collapsed header height >= 28px, got {collapsed_header_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0
            );
        });

        // 4. Click header a 3rd time -> Expanded again (strict 2-state cycle).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card")
                .expect("bounded expanded card must return on 3rd click")
                .size
                .height
                <= px(320.5)
        );
    }

    #[gpui::test]
    async fn expanded_thinking_stays_bounded_and_jump_to_latest_never_teleports_during_streaming(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let sid = SessionId::new("sess_bounded_think").expect("sid");
        let req = RequestId::new("req_bounded_think").expect("req");
        let turn = TurnId::new("t_bounded_think").expect("turn");
        let msg = MessageId::new("m_bounded_think").expect("msg");

        let mut messages = Vec::new();
        for i in 0..8 {
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_u_{i}")).expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: format!("Prompt {i}: inspect streaming behavior."),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_a_{i}")).expect("ma"),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "Response {i}: detailed paragraph covering layout, scroll stability, and coalesced flushing across frames.\n\nSecond paragraph {i}."
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
        }
        messages.push(MessageDto {
            message_id: MessageId::new("m_u_live").expect("mu_live"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Now trace the streaming path thoroughly.".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Bounded thinking scroll".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages,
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
            title_is_custom: true,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };

        let make_delta = move |seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    session_id: sid.clone(),
                    request_id: req.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = session.session_id.clone();
        let initial_lines = (1..=40)
            .map(|i| format!("Reasoning line {i} checking scroll invariants."))
            .collect::<Vec<_>>()
            .join("\n");
        let initial_ev = make_delta(1, &format!("<think>\n{initial_lines}\n"));
        let make_delta_open = make_delta.clone();
        let _ = make_delta_open;
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(860.0), px(480.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session];
                            b.snapshot.selected_session_id = Some(sid_for_open.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![initial_ev], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must not render before expanding"
        );
        assert!(
            vcx.debug_bounds("turn-work-trigger-t_bounded_think")
                .expect("collapsed live thinking header must render before expanding")
                .size
                .height
                >= px(28.0)
        );

        // Open Expanded on the live thinking card.
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_bounded_think".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card").is_some(),
            "bounded expanded card must render immediately after toggling"
        );

        let item_count_before = root.read_with(&vcx, |view, _| view.cached_items.len());
        let mut seq = 2u64;
        // Stream 200+ more reasoning lines across 5 coalesced flushes.
        for batch in 0..5 {
            let chunk = (0..45)
                .map(|j| {
                    let n = 41 + batch * 45 + j;
                    format!("Reasoning line {n} verifying bounded card stability.\n")
                })
                .collect::<String>();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(vec![make_delta(seq, &chunk)], cx);
                });
            });
            seq += 1;
            vcx.background_executor.advance_clock(Duration::from_millis(
                crate::runtime_bridge::STREAM_COALESCE_MS + 10,
            ));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }

        // Verify single bounded card with sticky header visible and ZERO row explosion.
        let card_bounds = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("bounded expanded card must remain visible");
        let header_bounds = vcx
            .debug_bounds("turn-work-trigger-t_bounded_think")
            .expect("sticky header must remain visible");
        assert!(
            card_bounds.size.height <= px(320.5),
            "expanded thinking card must stay bounded <= 320px, got {:?}",
            card_bounds.size.height
        );
        assert!(header_bounds.size.height >= px(28.0));

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items.len(),
                item_count_before,
                "outer ListState item count must stay constant during live expanded thinking"
            );
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0,
                "zero fake numbered AssistantReasoningStep rows allowed in live expanded thinking"
            );
        });

        // Simulate user detaching upward on the outer transcript (above the bounded card),
        // then clicking Jump to latest, then streaming more deltas.
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(60.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(240.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            !root.read_with(&vcx, |view, _| view.live_follow),
            "scrolling up must detach live_follow"
        );

        root.update(&mut vcx, |view, cx| {
            view.jump_to_latest(cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist_after_jump, live_follow, is_tail) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow && is_tail,
            "Jump to latest must re-engage FollowMode::Tail"
        );
        assert!(
            dist_after_jump <= 2.0,
            "Jump to latest must pin cleanly to bottom, got dist={dist_after_jump}"
        );

        // Next streamed delta must remain cleanly pinned at the bottom without bouncing up.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(seq, "Final reasoning check after jump.\n")],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist_after_delta, live_follow_2, is_tail_2) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow_2 && is_tail_2 && dist_after_delta <= 2.0,
            "subsequent delta must stay pinned at bottom (follow={live_follow_2}, tail={is_tail_2}, dist={dist_after_delta})"
        );
    }

    #[gpui::test]
    async fn scrolling_back_to_bottom_reengages_tail_without_refcell_panic(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_reengage").expect("sid");
        let mut messages = Vec::new();
        for i in 0..12 {
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_u_sr_{i}")).expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: format!("Question {i}: check scroll re-engagement."),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_a_sr_{i}")).expect("ma"),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "Answer {i}: long paragraph ensuring the transcript overflows the viewport by multiple screens.\n\nFollow-up detail {i}."
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
        }
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll re-engage".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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
            title_is_custom: true,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };
        let sid_for_open = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(860.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session];
                            b.snapshot.selected_session_id = Some(sid_for_open.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Scroll up to detach from tail (`FollowMode::Normal`).
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(180.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            !root.read_with(&vcx, |view, _| view.live_follow),
            "scrolling up must detach from tail"
        );

        // 2. Scroll down past the bottom so `list.rs` fires `scroll_handler` with `!ev.is_scrolled`
        //    while holding `ListState.0.borrow_mut()`. Must NOT panic with `RefCell already borrowed`.
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-5000.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist, live_follow, is_tail) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow && is_tail && dist <= 2.0,
            "scrolling back to bottom must safely re-engage Tail follow (follow={live_follow}, tail={is_tail}, dist={dist})"
        );
    }

    #[gpui::test]
    async fn cross_block_drag_selection_and_ctrl_c_copy_without_splice(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sel_drag").expect("sid");
        let req = RequestId::new("req_sel_drag").expect("req");
        let turn = TurnId::new("t_sel_drag").expect("turn");
        let msg = MessageId::new("m_sel_drag").expect("msg");

        let md =
            "Alpha first block paragraph for dragging.\n\nBravo second block paragraph target.";
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Selection drag".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_sel").expect("mu"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Give two blocks".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: msg.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: md.into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req,
                    session_id: sid.clone(),
                    turn_id: turn,
                    message_id: msg,
                    sequence: 1,
                    text: md.into(),
                }),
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

        let sid_for_open = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_transcript_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open selection drag window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Locate real pixel coordinates inside the two AssistantBlock geometries.
        let (p_start, p_end, splices_before) = root.read_with(&vcx, |view, _| {
            let geos = view.selectable_registry.snapshot();
            let b1 = geos
                .iter()
                .find(|g| g.text.contains("Alpha"))
                .expect("block 1 geometry");
            let b2 = geos
                .iter()
                .find(|g| g.text.contains("Bravo"))
                .expect("block 2 geometry");
            let start = gpui::point(
                b1.bounds.left() + px(12.0),
                b1.bounds.top() + b1.bounds.size.height * 0.5,
            );
            let end = gpui::point(
                b2.bounds.left() + b2.bounds.size.width * 0.55,
                b2.bounds.top() + b2.bounds.size.height * 0.5,
            );
            (start, end, view.splice_count)
        });

        vcx.simulate_mouse_down(p_start, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_move(p_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(p_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let (selected, splices_after) = root.read_with(&vcx, |view, _| {
            let sel = view.selection().expect("selection must be active");
            assert!(!sel.is_empty());
            let (s, e) = sel.normalized();
            assert!(
                s.item_ix < e.item_ix,
                "drag must span two AssistantBlock items: {s:?} -> {e:?}"
            );
            (
                view.selected_text().expect("selected_text"),
                view.splice_count,
            )
        });
        assert_eq!(
            splices_after, splices_before,
            "dragging a selection must NEVER call list_state.splice"
        );
        assert!(
            selected.contains("\n\n")
                && selected.contains("first block")
                && selected.contains("Bravo"),
            "cross-block selection must span both blocks joined by \\n\\n, got: {selected:?}"
        );

        // Ctrl+C writes exact selected_text to clipboard with zero splice.
        vcx.simulate_keystrokes("ctrl-c");
        let copied = vcx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("clipboard text after Ctrl+C");
        assert_eq!(copied, selected);
        assert_eq!(
            root.read_with(&vcx, |view, _| view.splice_count),
            splices_before
        );
        assert_eq!(
            root.read_with(&vcx, |view, _| view.copied_key.clone()),
            Some("selection".to_string())
        );

        // Escape clears selection cleanly.
        vcx.simulate_keystrokes("escape");
        assert!(root.read_with(&vcx, |view, _| view.selection().is_none()));
    }

    #[gpui::test]
    async fn file_chip_click_opens_preview_while_drag_selects_without_opening(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("notes.rs"), "fn demo() {}\n").expect("write notes.rs");
        let ws_root = dir.path().to_string_lossy().to_string();

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_chip_drag").expect("sid");
        let req = RequestId::new("req_chip_drag").expect("req");
        let turn = TurnId::new("t_chip_drag").expect("turn");
        let msg = MessageId::new("m_chip_drag").expect("msg");
        let md = "Inspect `notes.rs` carefully before editing anything.";

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Chip click vs drag".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: msg.clone(),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: md.into(),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req,
                    session_id: sid.clone(),
                    turn_id: turn,
                    message_id: msg,
                    sequence: 1,
                    text: md.into(),
                }),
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
            project_path: Some(ws_root.clone()),
            project_name: Some("ws".into()),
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

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_transcript_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.bootstrap.workspace.root = Some(ws_root.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open chip test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Compute exact chip pixel center and paragraph drag target from TextLayout.
        let (chip_center, drag_end) = root.read_with(&vcx, |view, _| {
            let geos = view.selectable_registry.snapshot();
            let para = geos
                .iter()
                .find(|g| g.text.contains("notes.rs"))
                .expect("paragraph geometry");
            let chip_start = para.text.find("notes.rs").expect("chip byte idx");
            let chip_pos = para
                .layout
                .position_for_index(chip_start + 3)
                .expect("chip pixel pos");
            let center = gpui::point(
                chip_pos.x,
                para.bounds.top() + para.bounds.size.height * 0.5,
            );
            let end = gpui::point(
                para.bounds.left() + para.bounds.size.width * 0.75,
                para.bounds.top() + para.bounds.size.height * 0.5,
            );
            (center, end)
        });

        // 1. Drag starting ON the file chip -> selects text and does NOT open inspector preview.
        vcx.simulate_mouse_down(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_move(drag_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(drag_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.file_preview.is_none()),
            "dragging across a file chip must NOT open the file preview"
        );
        let dragged_text = root.read_with(&vcx, |view, _| {
            view.selected_text().expect("drag should select text")
        });
        assert!(!dragged_text.is_empty());

        // 2. Stationary click on the file chip -> opens file preview.
        vcx.simulate_mouse_down(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.file_preview.as_ref().map(|p| p.rel_path.clone())
            }),
            Some("notes.rs".to_string()),
            "stationary click on file chip must open Preview"
        );
    }

    #[gpui::test]
    async fn live_streaming_tail_delta_preserves_earlier_block_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sel_stream").expect("sid");
        let req = RequestId::new("req_sel_stream").expect("req");
        let turn = TurnId::new("t_sel_stream").expect("turn");
        let msg = MessageId::new("m_sel_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Streaming selection persist".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_ss").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream two blocks".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open streaming selection window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        1,
                        "Immutable prefix block text.\n\nTail streaming start",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Select "prefix block" inside the earlier AssistantBlock (item_ix = 1).
        let (sel_before, text_before) = root.update(&mut vcx, |view, cx| {
            let start = "Immutable ".len();
            let end = start + "prefix block".len();
            let sel = TranscriptSelection {
                anchor: TranscriptSelectionPoint {
                    item_ix: 1,
                    byte_offset: start,
                },
                head: TranscriptSelectionPoint {
                    item_ix: 1,
                    byte_offset: end,
                },
            };
            view.selection = Some(sel);
            cx.notify();
            (sel, view.selected_text().expect("selected prefix"))
        });
        assert_eq!(text_before, "prefix block");

        // Append more streamed tokens to the tail block (item_ix = 2).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(2, 2, " with extra live tokens.\n\nThird block.")],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.selection(),
                Some(sel_before),
                "new tail TurnDelta must preserve earlier block selection intact"
            );
            assert_eq!(view.selected_text().as_deref(), Some("prefix block"));
        });
    }

    #[gpui::test]
    async fn approving_card_removes_immediately_and_resync_or_delta_never_resurrects(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            ActionClassDto, AgentStateDto, ApprovalId, ChatDeltaDto, EventEnvelope, FrontendEvent,
            MessageId, MessageRole, RequestId, RiskLevelDto, SessionId, TurnId,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};

        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(SkarnRuntime::from_settings_path(
            tmp.path().join("settings.json"),
        ));
        let core_id = runtime.bootstrap().core_instance_id;
        let sid = SessionId::new("sess_zombie_guard").expect("sid");
        let req = RequestId::new("req_zombie_guard").expect("req");
        let turn = TurnId::new("turn_zombie_guard").expect("turn");
        let msg = MessageId::new("m_zombie_guard").expect("msg");
        let aid_1 = ApprovalId::new("00000000-0000-4000-8000-000000000001").expect("aid1");
        let aid_2 = ApprovalId::new("00000000-0000-4000-8000-000000000002").expect("aid2");

        let seed_session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Zombie Approval Guard".into(),
            created_at: Some(1_000),
            updated_at: Some(1_000),
            model_id: Some("mock-model".into()),
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::AwaitingApproval,
                tool_name: Some("bash".into()),
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_z").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Check branches".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_approval_ev =
            |seq: u64, aid: &ApprovalId, cmd: &str| RuntimeEvent::ApprovalRequested {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq,
                    payload: FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: turn.clone(),
                        approval_id: aid.clone(),
                        tool_name: "bash".into(),
                        path_or_command: cmd.into(),
                        diff_or_input: None,
                        workflow: None,
                        plan: None,
                        prompt: None,
                        subagent_id: None,
                        risk: Some(RiskLevelDto::Low),
                        action_class: Some(ActionClassDto::ReadInspect),
                        question_timeout: None,
                        risk_reasons: Vec::new(),
                    }),
                },
            };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(520.0)),
        };
        let sid_win = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![seed_session];
                            b.active_session_id = Some(sid_win.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(cx).expect("root");

        // Create a real session in `runtime` so `resync_from_runtime()` preserves it.
        let sid = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                b.active_session_id.clone().expect("real session id")
            })
        });
        vcx.run_until_parked();
        let make_approval_for_sid = |seq: u64, aid: &ApprovalId, cmd: &str| {
            let mut ev = make_approval_ev(seq, aid, cmd);
            if let RuntimeEvent::ApprovalRequested { ref mut envelope } = ev {
                envelope.session_id = Some(sid.clone());
                if let FrontendEvent::ApprovalNeeded(ref mut a) = envelope.payload {
                    a.session_id = sid.clone();
                }
            }
            ev
        };
        let make_delta_for_sid = |ev_seq: u64, delta_seq: u64, text: &str| {
            let mut ev = make_delta(ev_seq, delta_seq, text);
            if let RuntimeEvent::TurnDelta { ref mut envelope } = ev {
                envelope.session_id = Some(sid.clone());
                if let FrontendEvent::ChatDelta(ref mut d) = envelope.payload {
                    d.session_id = sid.clone();
                }
            }
            ev
        };
        let ev_1 = make_approval_for_sid(1, &aid_1, "git branch --show-current");
        let ev_2 = make_approval_for_sid(2, &aid_2, "git branch -a");
        let dto_1 = match &ev_1 {
            RuntimeEvent::ApprovalRequested { envelope } => match &envelope.payload {
                FrontendEvent::ApprovalNeeded(a) => a.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        let dto_2 = match &ev_2 {
            RuntimeEvent::ApprovalRequested { envelope } => match &envelope.payload {
                FrontendEvent::ApprovalNeeded(a) => a.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };

        // Push two approval cards into both the local projection and snapshot.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![ev_1, ev_2], cx);
                if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    sess.approvals = vec![dto_1.clone(), dto_2.clone()];
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            let apps = &b.active_session().expect("session").approvals;
            assert_eq!(apps.len(), 2, "both approval cards should render");
        });

        // Approve card 1 -> must disappear immediately.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.resolve_approval(&dto_1, DecisionDto::Approve, cx);
                assert!(
                    !b.resolved_approval_ids.is_empty(),
                    "resolved_approval_ids must record approved card"
                );
                assert!(
                    b.snapshot
                        .sessions
                        .iter()
                        .all(|s| s.approvals.iter().all(|a| a.approval_id != aid_1)),
                    "card 1 must be removed immediately on resolve"
                );
            });
        });

        // Streaming deltas + flush + duplicate event replay must NOT resurrect card 1.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        make_delta_for_sid(3, 1, "Still working..."),
                        make_approval_for_sid(4, &aid_1, "git branch --show-current"),
                    ],
                    cx,
                );
                b.flush_stream_deltas(cx);
                b.resync_from_runtime();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.pending_approvals_for_test(&sid_of(&dto_1))
                    .iter()
                    .all(|a| a.approval_id != aid_1),
                "projection must never resurrect resolved card 1"
            );
            assert!(
                b.snapshot
                    .sessions
                    .iter()
                    .all(|s| s.approvals.iter().all(|a| a.approval_id != aid_1)),
                "snapshot must never resurrect resolved card 1 after delta + resync"
            );
        });

        // Approve stale/already-gone card 2 -> still removes cleanly with no dead card left.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.resolve_approval(&dto_2, DecisionDto::Approve, cx);
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.snapshot.sessions.iter().all(|s| s.approvals.is_empty()),
                "stale approval must be pruned cleanly, never left as a dead card"
            );
            assert!(
                b.last_error.is_none(),
                "stale/expired approval should not leave an error banner: {:?}",
                b.last_error
            );
        });
        // Confirm transcript renders zero approval buttons afterwards.
        root.read_with(&vcx, |view, _| {
            assert!(
                !view
                    .cached_items
                    .iter()
                    .any(|it| matches!(it, TranscriptItem::ApprovalCard { .. })),
                "transcript must contain zero zombie approval items"
            );
        });

        fn sid_of(dto: &ApprovalNeededDto) -> SessionId {
            dto.session_id.clone()
        }
    }

    #[gpui::test]
    async fn transcript_stays_detached_across_streaming_deltas_and_timer_ticks(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent, MessageId, MessageRole,
            RequestId, SessionId, TurnId,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};

        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(SkarnRuntime::from_settings_path(
            tmp.path().join("settings.json"),
        ));
        let core_id = runtime.bootstrap().core_instance_id;
        let sid = SessionId::new("sess_detach_timer").expect("sid");
        let req = RequestId::new("req_detach_timer").expect("req");
        let turn = TurnId::new("turn_detach_timer").expect("turn");
        let msg = MessageId::new("m_detach_timer").expect("msg");

        let seed_session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Detach Timer Test".into(),
            created_at: Some(1_000),
            updated_at: Some(1_000),
            model_id: Some("mock-model".into()),
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_dt").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream long reasoning".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let sid_win = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![seed_session];
                            b.active_session_id = Some(sid_win.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(cx).expect("root");

        // Seed tall streaming content (scrollable).
        let tall = (1..=35)
            .map(|i| format!("Streaming paragraph {i} with enough lines to overflow viewport."))
            .collect::<Vec<_>>()
            .join("\n\n");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &tall)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // User scrolls UP slightly (even within 24px of bottom!) -> must detach and STAY detached.
        let center = gpui::point(px(450.0), px(210.0));
        vcx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(16.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert!(
                !view.live_follow,
                "small upward scroll must detach live_follow and render() must NOT re-engage it"
            );
            assert!(
                !view.list_state.is_following_tail(),
                "list_state must leave FollowMode::Tail (FollowMode::Normal)"
            );
        });

        // Scroll up further, then fire multiple streaming deltas + 1000ms timer ticks.
        for _ in 0..4 {
            vcx.simulate_event(gpui::ScrollEvent {
                position: center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
        }
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let anchor_offset = root.read_with(&vcx, |view, _| view.list_state.logical_scroll_top());

        for step in 2..=5u64 {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(
                        vec![make_delta(
                            step,
                            step,
                            &format!("\n\nNew streamed block {step} while detached."),
                        )],
                        cx,
                    );
                });
            });
            vcx.background_executor
                .advance_clock(Duration::from_millis(1000));
            vcx.run_until_parked();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            root.read_with(&vcx, |view, _| {
                assert!(
                    !view.live_follow,
                    "live_follow must remain detached after delta+1000ms tick {step}"
                );
                assert!(
                    !view.list_state.is_following_tail(),
                    "list_state must remain detached after delta+1000ms tick {step}"
                );
                let now_offset = view.list_state.logical_scroll_top();
                assert_eq!(
                    now_offset.item_ix, anchor_offset.item_ix,
                    "scroll item_ix snapped back on tick {step}: anchor={anchor_offset:?}, now={now_offset:?}"
                );
            });
        }
    }

    #[gpui::test]
    async fn pre_tool_narration_keeps_compact_tail_well_stable_without_prose_flash(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            AgentStateDto, AgentTurnDoneDto, EventEnvelope, FrontendEvent, ToolCallStartedDto,
            ToolResultDto,
        };
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_narr_stable").expect("sid");
        let req = RequestId::new("req_narr_stable").expect("req");
        let turn = TurnId::new("t_narr_stable").expect("turn");
        let msg1 = MessageId::new("m_narr_1").expect("msg1");
        let msg2 = MessageId::new("m_narr_2").expect("msg2");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pre-tool narration stability".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_narr").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Check run_rg_source".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta =
            |ev_seq: u64, msg: &MessageId, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: ev_seq,
                    payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: turn.clone(),
                        message_id: msg.clone(),
                        sequence: delta_seq,
                        text: text.to_string(),
                    }),
                },
            };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open narration window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.background_executor.advance_clock(Duration::from_millis(
                crate::runtime_bridge::STREAM_COALESCE_MS + 10,
            ));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Initial reasoning in default Collapsed mode (1-line header only, zero 8-line well).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        &msg1,
                        1,
                        "<think>Locating search helper.\nInspecting arguments.</think>",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_1 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header mounted during initial reasoning")
            .size
            .height;
        assert!(header_h_1 >= px(28.0));
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 2. Transitional pre-tool narration arrives BEFORE ToolCallStarted.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        &msg1,
                        2,
                        "Now let me check the run_rg_source function.",
                    )],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_2 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted during pre-tool narration")
            .size
            .height;
        assert!(
            header_h_2 >= header_h_1,
            "header height must NOT collapse on pre-tool narration ({header_h_1:?} -> {header_h_2:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0,
                "pre-tool narration must NOT flash as an AssistantBlock"
            );
        });

        // 3. Tool call starts and completes.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        RuntimeEvent::Protocol {
                            envelope: EventEnvelope {
                                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                                core_instance_id: core_id.clone(),
                                workspace_id: None,
                                session_id: Some(sid.clone()),
                                request_id: Some(req.clone()),
                                sequence: 3,
                                payload: FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                                    request_id: req.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn.clone(),
                                    call_id: "c1".into(),
                                    tool_name: "search_files".into(),
                                    args_json: r#"{"pattern":"run_rg_source"}"#.into(),
                                }),
                            },
                        },
                        RuntimeEvent::Protocol {
                            envelope: EventEnvelope {
                                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                                core_instance_id: core_id.clone(),
                                workspace_id: None,
                                session_id: Some(sid.clone()),
                                request_id: Some(req.clone()),
                                sequence: 4,
                                payload: FrontendEvent::ToolResult(ToolResultDto {
                                    request_id: req.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn.clone(),
                                    call_id: "c1".into(),
                                    result_summary: "found at line 42".into(),
                                    is_err: false,
                                    policy_blocked: false,
                                }),
                            },
                        },
                    ],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_3 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted across tool call boundary")
            .size
            .height;
        assert!(
            header_h_3 >= header_h_2,
            "header height must remain stable across tool call ({header_h_2:?} -> {header_h_3:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 4. Next round's reasoning resumes: still zero collapse/bounce and zero vanished blocks.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        5,
                        &msg2,
                        1,
                        "<think>Reviewing match at line 42.</think>",
                    )],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_4 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted when reasoning resumes")
            .size
            .height;
        assert!(
            header_h_4 >= header_h_3,
            "header height must NOT bounce when reasoning resumes ({header_h_3:?} -> {header_h_4:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 5. Final answer streams and turn completes -> promotes cleanly to AssistantBlock.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(6, &msg2, 2, "Found `run_rg_source` at line 42.")],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.timeline.push(AgentTimelineEntryDto {
                        sequence: 7,
                        event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: turn.clone(),
                            total_tokens: 120,
                            cost_usd: 0.01,
                            num_tools: 1,
                            approved: 0,
                            denied: 0,
                            completed: true,
                            end_message: "agent turn complete".into(),
                            model_id: Some("test/model".into()),
                            error: None,
                            context_usage: None,
                        }),
                    });
                    s.active_request_id = None;
                    s.active_turn_id = None;
                    if let Some(st) = s.state.as_mut() {
                        st.state = skarn_protocol::AgentPhase::Done;
                    }
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        root.read_with(&vcx, |view, _| {
            let final_blocks: Vec<&str> = view
                .cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(final_blocks, vec!["Found `run_rg_source` at line 42."]);
        });
    }

    #[gpui::test]
    async fn transcript_groups_consecutive_completed_readonly_tools_and_expands_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let sid = SessionId::new("sess_tool_groups").expect("sid");
        let req = RequestId::new("req_tool_groups").expect("req");
        let tid = TurnId::new("t_groups").expect("tid");
        let m_final = MessageId::new("m_groups_final").expect("mid");

        let sample_tools = [
            ToolWorkItem {
                call_id: "r1".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"a.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "r2".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"b.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "r3".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"c.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "cmd1".into(),
                tool_name: "run_command".into(),
                args_summary: r#"{"command":"cargo check"}"#.into(),
                result_summary: Some("exit 0".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
        ];
        let refs: Vec<&ToolWorkItem> = sample_tools.iter().collect();
        assert_eq!(
            summarize_completed_activity_group(&refs),
            "Read 3 files · Ran 1 command"
        );

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Grouped tools".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_grp").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Inspect files and check".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: m_final.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Done inspecting.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r1".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"a.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r1".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r2".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"b.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r2".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r3".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"c.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r3".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 7,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "cmd1".into(),
                        tool_name: "run_command".into(),
                        args_json: r#"{"command":"cargo check"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 8,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "cmd1".into(),
                        result_summary: "exit 0".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 9,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "err1".into(),
                        tool_name: "run_command".into(),
                        args_json: r#"{"command":"cargo bad"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 10,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "err1".into(),
                        result_summary: "failed".into(),
                        is_err: true,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 11,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        message_id: m_final,
                        text: "Done inspecting.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
            ],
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

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_init = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.view_mode = TranscriptViewMode::Verbose;
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_init);
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open grouped tools window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        flush_and_draw(&mut vcx);

        // 4 consecutive completed read/command tools collapse into 1 group row;
        // errored tool stays ungrouped and visible outside the collapsed group.
        let group_bounds = vcx
            .debug_bounds("transcript-tool-group-t_groups-g0")
            .expect("group row must be rendered");
        assert!(
            vcx.debug_bounds("transcript-tool-row-r1").is_none(),
            "completed read tool r1 must stay hidden while group is collapsed"
        );
        assert!(
            vcx.debug_bounds("transcript-tool-row-err1").is_some(),
            "errored tool err1 must ALWAYS remain visible outside collapsed group"
        );

        // Click the grouped summary row -> expands all 4 individual tool rows in-place.
        vcx.simulate_click(group_bounds.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);

        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-r2").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-r3").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-cmd1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-err1").is_some());
    }

    #[gpui::test]
    async fn turn_checkpoint_card_renders_for_mutating_turn_and_routes_to_changes_and_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let sid = SessionId::new("sess_cp").expect("sid");
        let req = RequestId::new("req_cp").expect("req");
        let tid_mut = TurnId::new("t_mut").expect("tid_mut");
        let tid_ro = TurnId::new("t_ro").expect("tid_ro");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Checkpoint test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_ro").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Read only turn".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_a_ro").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Read only complete.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_u_mut").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Edit composer".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_a_mut").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Updated composer.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro.clone(),
                        call_id: "ro1".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"README.md"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro.clone(),
                        call_id: "ro1".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro,
                        message_id: MessageId::new("m_a_ro").unwrap(),
                        text: "Read only complete.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        call_id: "ed1".into(),
                        tool_name: "edit_file".into(),
                        args_json: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"a\nb","new_string":"a\nc\nd\ne"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        call_id: "ed1".into(),
                        result_summary: "+3 -1".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        message_id: MessageId::new("m_a_mut").unwrap(),
                        text: "Updated composer.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
            ],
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

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_init = sid.clone();
        let tid_mut_init = tid_mut.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_init.clone());
                            b.turn_checkpoints
                                .push(skarn_protocol::TurnCheckpointSummaryDto {
                                    session_id: sid_init,
                                    turn_id: tid_mut_init,
                                    created_at_ms: 1000,
                                    files: vec![skarn_protocol::TurnCheckpointFileDto {
                                        path: "apps/skarn-gpui/src/composer.rs".into(),
                                        existed_before: true,
                                        existed_after: true,
                                    }],
                                    undone: false,
                                    conflicts: Vec::new(),
                                });
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open checkpoint window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());
        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        flush_and_draw(&mut vcx);

        // Checkpoint card renders within transcript bounds and exposes Undo for the valid checkpoint.
        let cp_bounds = vcx
            .debug_bounds("transcript-turn-checkpoint")
            .expect("checkpoint card must render for mutating turn");
        assert!(f32::from(cp_bounds.right()) <= 800.5);
        assert!(f32::from(cp_bounds.bottom()) <= 640.5);
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_mut").is_some(),
            "Undo must render when turn has a valid, safe checkpoint"
        );
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_ro").is_none(),
            "Read-only turn must NOT render a checkpoint card or Undo action"
        );

        // Verify tabular line delta computed from edit_file args (+3 -1).
        let (add, del) = root.read_with(&vcx, |v, _| {
            v.cached_items
                .iter()
                .find_map(|it| match it {
                    TranscriptItem::AssistantFooter {
                        turn_id,
                        work: Some(w),
                        ..
                    } if turn_id == "t_mut" => Some((w.total_additions(), w.total_deletions())),
                    _ => None,
                })
                .expect("footer with work")
        });
        assert_eq!((add, del), (3, 1));

        // Clicking `View changes` opens Right Inspector directly on `Changes`.
        let view_btn = vcx
            .debug_bounds("turn-checkpoint-view-changes-t_mut")
            .expect("View changes button");
        vcx.simulate_click(view_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);

        let (insp_open, insp_tab) =
            bridge.read_with(&vcx, |b, _| (b.inspector_open, b.inspector_tab));
        assert!(insp_open);
        assert_eq!(insp_tab, crate::runtime_bridge::InspectorTab::Changes);

        // Clicking `Undo` reveals inline 1-step confirmation [Confirm] [Cancel].
        let undo_btn = vcx
            .debug_bounds("turn-checkpoint-undo-t_mut")
            .expect("Undo button");
        vcx.simulate_click(undo_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);
        assert!(vcx
            .debug_bounds("turn-checkpoint-undo-confirm-t_mut")
            .is_some());
        let cancel_btn = vcx
            .debug_bounds("turn-checkpoint-undo-cancel-t_mut")
            .expect("Cancel button");
        vcx.simulate_click(cancel_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);
        assert!(vcx
            .debug_bounds("turn-checkpoint-undo-confirm-t_mut")
            .is_none());

        // Subsequent non-undone checkpoint touching the same file invalidates Undo safely.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.turn_checkpoints
                    .push(skarn_protocol::TurnCheckpointSummaryDto {
                        session_id: sid.clone(),
                        turn_id: TurnId::new("t_later").unwrap(),
                        created_at_ms: 2000,
                        files: vec![skarn_protocol::TurnCheckpointFileDto {
                            path: "apps/skarn-gpui/src/composer.rs".into(),
                            existed_before: true,
                            existed_after: true,
                        }],
                        undone: false,
                        conflicts: Vec::new(),
                    });
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_mut").is_none(),
            "Undo must be hidden once a later checkpoint modifies the same file"
        );
    }

    #[gpui::test]
    async fn streaming_tail_pacer_and_alpha_fade_preserve_tail_follow_and_settle_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pacer_stream").expect("sid");
        let req = RequestId::new("req_pacer_stream").expect("req");
        let turn = TurnId::new("t_pacer_stream").expect("turn");
        let msg = MessageId::new("m_pacer_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pacer test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_pacer").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream smoothly please".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_delta = |ev_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: ev_seq,
                    text: text.to_string(),
                }),
            },
        };
        let make_done = |ev_seq: u64, full_text: &str| RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: full_text.to_string(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        };

        let sid_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript pacer window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream a chunk containing UTF-8 and inline code.
        let chunk = "Liquid streaming 🌍 with `src/ui/motion.rs` settles smoothly.";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, chunk)], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Initially pacing (revealed < target, FollowMode::Tail preserved).
        let (rev0, tgt0, settled0, _) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert_eq!(tgt0, chunk.len());
        assert!(!settled0);
        assert!(
            rev0 < tgt0,
            "expected pacer to smoothly trail initial burst"
        );
        let (_, _, live_follow0, is_tail0) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live_follow0 && is_tail0);

        // Advance a few 120Hz frames -> text advances and active fade spans appear.
        for _ in 0..4 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(9));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        let (rev1, _, settled1, fade_count1) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert!(rev1 > rev0, "pacer must advance revealed bytes over frames");
        assert!(!settled1);
        assert!(
            fade_count1 > 0,
            "expected active per-run fade spans mid-stream"
        );

        // Turn completion gracefully drains remaining buffered text within <= 350ms
        // and then settles to 0 active animations (0 idle draw).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_done(2, chunk)], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        // Advance past FINISH_DRAIN_MAX_SECS + fade duration so glide finishes completely.
        for _ in 0..45 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        let (_, _, settled_end, fade_end) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert!(settled_end);
        assert_eq!(fade_end, 0);
        let (_, _, live_follow_end, is_tail_end) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live_follow_end && is_tail_end);
    }

    #[gpui::test]
    async fn wheel_lines_activates_scroll_spring_and_pixels_bypass_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_wheel_spring").expect("sid");
        let messages: Vec<MessageDto> = (0..18)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_wheel_{i}")).expect("mid"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Message {i}\n\n{}\n\n{}",
                    "Line of transcript content to make the viewport tall and scrollable. "
                        .repeat(4),
                    "Second paragraph confirming smooth wheel interpolation."
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Wheel spring test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open wheel test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);
        draw(&mut vcx);

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let max_offset = root.read_with(&vcx, |v, _| {
            f32::from(v.list_state_for_test().max_offset_for_scrollbar().y)
        });
        assert!(
            max_offset > 300.0,
            "transcript must be scrollable, got max_offset={max_offset}"
        );

        // 1. ScrollDelta::Pixels bypasses wheel_scroll_spring and scrolls directly.
        let (_, dist_before_px, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(120.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        draw(&mut vcx);
        let (_, dist_after_px, live_after_px, _) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (px_val, px_tgt, px_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            px_settled && px_val == 0.0 && px_tgt == 0.0,
            "ScrollDelta::Pixels must bypass wheel_scroll_spring, got ({px_val}, {px_tgt}, {px_settled})"
        );
        assert!(
            (dist_after_px - dist_before_px - 120.0).abs() <= 2.0,
            "ScrollDelta::Pixels must scroll immediately by ~120px: before_dist={dist_before_px}, after_dist={dist_after_px}"
        );
        assert!(!live_after_px);

        // 2. ScrollDelta::Lines activates wheel_scroll_spring, interpolates smoothly, and settles cleanly.
        let (_, dist_before_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (ln_val0, ln_tgt0, ln_settled0) =
            root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            !ln_settled0 && (ln_tgt0 - (-60.0)).abs() < 0.5 && ln_val0 == 0.0,
            "ScrollDelta::Lines must activate wheel_scroll_spring with -60px target, got ({ln_val0}, {ln_tgt0}, {ln_settled0})"
        );

        // Advance a few 120Hz frames -> scrolls partway toward target while still unsettled.
        for _ in 0..3 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(8));
            draw(&mut vcx);
        }
        let (_, dist_mid_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (_, _, ln_settled_mid) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            dist_mid_ln > dist_before_ln + 1.0 && dist_mid_ln < dist_before_ln + 60.0,
            "expected progressive mid-flight scroll: before_dist={dist_before_ln}, mid_dist={dist_mid_ln}"
        );
        assert!(!ln_settled_mid);

        // Advance past SCROLL settle (~200ms) -> settles cleanly to idle with 0 active animations.
        for _ in 0..24 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_end_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (ln_val_end, ln_tgt_end, ln_settled_end) =
            root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            ln_settled_end && ln_val_end == 0.0 && ln_tgt_end == 0.0,
            "wheel_scroll_spring must reset cleanly at rest, got ({ln_val_end}, {ln_tgt_end}, {ln_settled_end})"
        );
        assert!(
            ((dist_end_ln - dist_before_ln) - 60.0).abs() <= 2.0,
            "expected ~60px total upward scroll after settle, got {}",
            dist_end_ln - dist_before_ln
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn scrolling_up_with_mouse_wheel_from_bottom_after_stream_ends_detaches_tail_and_moves_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let sid = SessionId::new("sess_wheel_up_after_stream").expect("sid");
        let req = RequestId::new("req_wheel_up_after_stream").expect("req");
        let turn = TurnId::new("t_wheel_up_after_stream").expect("turn");
        let msg = MessageId::new("m_wheel_up_after_stream").expect("msg");

        let long_md = (0..24)
            .map(|i| {
                format!(
                    "### Section {i}\n\n{}\n\nParagraph {i} closing line.",
                    "Detailed multi-block response content ensuring the finished transcript extends well past the viewport. "
                        .repeat(2)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Wheel up after stream test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_wheel_up").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a long multi-block explanation.".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_capture = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_capture.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open wheel up after stream window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // Stream the long multi-block response and finish the turn pinned at FollowMode::Tail.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::TurnDelta {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: Some(sid.clone()),
                            request_id: Some(req.clone()),
                            sequence: 1,
                            payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                request_id: req.clone(),
                                session_id: sid.clone(),
                                turn_id: turn.clone(),
                                message_id: msg.clone(),
                                sequence: 1,
                                text: long_md,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        draw(&mut vcx);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.timeline.push(AgentTimelineEntryDto {
                        sequence: 2,
                        event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: turn.clone(),
                            total_tokens: 400,
                            cost_usd: 0.02,
                            num_tools: 0,
                            approved: 0,
                            denied: 0,
                            completed: true,
                            end_message: "agent turn complete".into(),
                            model_id: Some("test/model".into()),
                            error: None,
                            context_usage: None,
                        }),
                    });
                    s.active_request_id = None;
                    s.active_turn_id = None;
                    if let Some(st) = s.state.as_mut() {
                        st.state = skarn_protocol::AgentPhase::Done;
                    }
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        // Settle streaming tail pacer so we are completely idle at the bottom.
        for _ in 0..40 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let max_y = root.read_with(&vcx, |v, _| {
            f32::from(v.list_state_for_test().max_offset_for_scrollbar().y)
        });
        let top_before = root.read_with(&vcx, |v, _| v.list_state_for_test().logical_scroll_top());
        let (_, dist_before, live_before, is_tail_before) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            max_y > 300.0,
            "expected scrollable transcript, got max_y={max_y}"
        );
        assert!(live_before && is_tail_before && dist_before <= 1.0);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Dispatch upward ScrollDelta::Lines wheel events directly from the settled bottom
        // (NO preceding ScrollDelta::Pixels event!).
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (_, _, live_after_evt, is_tail_after_evt) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            !live_after_evt && !is_tail_after_evt,
            "upward ScrollDelta::Lines must immediately detach live_follow and FollowMode::Tail"
        );

        // Advance frames across the SCROLL spring settle window.
        for _ in 0..30 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let top_after = root.read_with(&vcx, |v, _| v.list_state_for_test().logical_scroll_top());
        let (_, dist_after, live_after, is_tail_after) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (sp_val, sp_tgt, sp_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            !live_after && !is_tail_after,
            "live_follow must remain detached after upward wheel scroll settles"
        );
        assert!(
            (55.0..=65.0).contains(&dist_after),
            "viewport must actually move up ~60px from bottom after stream ends, got dist_after={dist_after}"
        );
        assert!(
            top_after.item_ix < top_before.item_ix
                || (top_after.item_ix == top_before.item_ix
                    && top_after.offset_in_item < top_before.offset_in_item),
            "logical_scroll_top must move up: before={top_before:?}, after={top_after:?}"
        );
        assert!(
            sp_settled && sp_val == 0.0 && sp_tgt == 0.0,
            "wheel spring must settle to 0 idle, got ({sp_val}, {sp_tgt}, {sp_settled})"
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Scroll back down to the bottom via ScrollDelta::Lines -> re-engages FollowMode::Tail cleanly.
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -10.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        for _ in 0..30 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_bottom, live_bottom, is_tail_bottom) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            live_bottom && is_tail_bottom && dist_bottom <= 2.0,
            "scrolling back down must re-engage FollowMode::Tail cleanly (live={live_bottom}, tail={is_tail_bottom}, dist={dist_bottom})"
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn scroll_delta_pixels_bypasses_wheel_spring(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pixels_bypass").expect("sid");
        let messages: Vec<MessageDto> = (0..18)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_px_{i}")).expect("mid"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Message {i}\n\n{}",
                    "Trackpad pixel scroll bypass check content. ".repeat(6)
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pixels bypass test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open pixels bypass window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);
        draw(&mut vcx);

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let (_, dist_before, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(90.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (sp_val, sp_tgt, sp_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            sp_settled && sp_val == 0.0 && sp_tgt == 0.0,
            "ScrollDelta::Pixels must not enter wheel_scroll_spring, got ({sp_val}, {sp_tgt}, {sp_settled})"
        );
        draw(&mut vcx);
        let (_, dist_after, live_after, is_tail_after) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(!live_after && !is_tail_after);
        assert!(
            (dist_after - dist_before - 90.0).abs() <= 2.0,
            "ScrollDelta::Pixels must scroll immediately by ~90px, got {}",
            dist_after - dist_before
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn ink_streaming_and_right_inspector_motion_preserve_tail_follow_and_bottom_scroll_up(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_ink_motion").expect("sid");
        let req = RequestId::new("req_ink_motion").expect("req");
        let turn = TurnId::new("t_ink_motion").expect("turn");
        let msg = MessageId::new("m_ink_motion").expect("msg");
        let core_id = runtime.core_instance_id();

        let mut messages: Vec<MessageDto> = (0..12)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_hist_{i}")).expect("mh"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Historical turn {i}\n\n{}",
                    "Calm editorial prose with `src/main.rs` and **bold** terms. ".repeat(5)
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();
        messages.push(MessageDto {
            message_id: MessageId::new("m_u_live").expect("mu"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Stream editorial ink output".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Ink motion test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages,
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

        let make_delta = |ev_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: ev_seq,
                    text: text.to_string(),
                }),
            },
        };
        let make_done = |ev_seq: u64, full_text: &str| RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: full_text.to_string(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        };

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(1280.0), px(760.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.sidebar_open = true;
                            b.inspector_open = false;
                            b.inspector_width_px = 380.0;
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents ink motion window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let (bridge, transcript) =
            root.read_with(&vcx, |w, _| (w.bridge.clone(), w.transcript.clone()));
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Stream a response containing inline code, em-dash, emoji, and bold prose.
        let chunk = "## Summary\n\nUpdated `apps/skarn-gpui/src/markdown.rs` — **smooth** ink 🌍 flows cleanly.";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, chunk)], cx);
                cx.notify();
            });
        });
        draw(&mut vcx);
        let (_, _, live0, tail0) = transcript.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live0 && tail0, "streaming must stay in FollowMode::Tail");

        // Open and expand Right Inspector mid-stream -> verify 480px transcript floor holds.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_inspector(cx);
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        for _ in 0..8 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
            let center_w = f32::from(
                vcx.debug_bounds("agents-chat-drop-surface")
                    .expect("center transcript bounds")
                    .size
                    .width,
            );
            assert!(
                center_w >= crate::runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX - 1.0,
                "480px transcript floor violated during inspector motion: {center_w}px"
            );
        }

        // Complete stream and let inspector settle -> 0 active animations (0 idle).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_done(2, chunk)], cx);
                cx.notify();
            });
        });
        for _ in 0..35 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        assert_eq!(
            transcript.read_with(&vcx, |v, _| v.active_animation_count()),
            0
        );
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        // From bottom sentinel after stream ends, discrete upward wheel detaches cleanly.
        let vp = transcript.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_up, live_after, tail_after) =
            transcript.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            !live_after && !tail_after,
            "upward wheel scroll at bottom sentinel must detach from tail"
        );
        assert!(
            dist_up > 10.0,
            "expected viewport to scroll upward from bottom sentinel, got dist={dist_up}"
        );
    }

    #[gpui::test]
    async fn long_user_prompt_auto_clamps_and_toggles_full_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_prompt_clamp").expect("sid");
        let sid_other = SessionId::new("sess_prompt_other").expect("sid_other");

        let short_text = "Short prompt with zero extra chrome.";
        let long_text = (1..=14)
            .map(|i| format!("Line {i}: Inspect calm-canvas spacing — token check 🌍"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_single_line = "café ".repeat(110);

        // Pure UTF-8 heuristic checks.
        assert!(clamp_user_prompt_preview(short_text).is_none());
        let clamped_multi = clamp_user_prompt_preview(&long_text).expect("long multi-line clamps");
        assert!(clamped_multi.ends_with('…'));
        assert!(clamped_multi.len() < long_text.len());
        let clamped_single =
            clamp_user_prompt_preview(&long_single_line).expect("long single-line clamps");
        assert!(clamped_single.ends_with('…'));
        assert!(clamped_single.len() < long_single_line.len());

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Prompt clamp test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_short").expect("m_short"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: short_text.into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_long").expect("m_long"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: long_text.clone(),
                    model_id: None,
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
        let other_session = AgentSessionLiveDto {
            session_id: sid_other.clone(),
            title: "Other session".into(),
            ..session.clone()
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session, other_session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open prompt clamp window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Short prompt has zero toggle chrome; long prompt clamps by default within ~560px.
        let short_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_short")
            .expect("short bubble bounds");
        let long_collapsed_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("long bubble bounds");
        let long_text_bounds = vcx
            .debug_bounds("user-prompt-text-m_long")
            .expect("long collapsed text bounds");
        assert!(
            long_text_bounds.top() >= long_collapsed_bounds.top(),
            "collapsed user text top {:?} spilled above bubble top {:?}",
            long_text_bounds.top(),
            long_collapsed_bounds.top()
        );
        assert!(
            long_text_bounds.bottom() <= long_collapsed_bounds.bottom(),
            "collapsed user text bottom {:?} spilled below bubble bottom {:?}",
            long_text_bounds.bottom(),
            long_collapsed_bounds.bottom()
        );
        assert!(f32::from(short_bounds.size.width) <= 560.5);
        assert!(f32::from(long_collapsed_bounds.size.width) <= 560.5);
        let toggle_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("long prompt must show 'Show full message' toggle");
        assert!(
            toggle_bounds.origin.y >= long_collapsed_bounds.origin.y,
            "only long prompt below short prompt should render toggle"
        );
        let h_collapsed = f32::from(long_collapsed_bounds.size.height);

        // Expand -> full content renders cleanly and bubble height grows.
        vcx.simulate_click(toggle_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        let long_expanded_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("expanded long bubble bounds");
        let h_expanded = f32::from(long_expanded_bounds.size.height);
        assert!(
            h_expanded > h_collapsed + 40.0,
            "expected expanded bubble to grow: collapsed={h_collapsed}, expanded={h_expanded}"
        );

        // Collapse -> returns cleanly to original clamped height with no ListState errors.
        let toggle_collapse_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("Show less toggle bounds");
        vcx.simulate_click(toggle_collapse_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(!root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        let long_recollapsed_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("recollapsed long bubble bounds");
        assert!(
            (f32::from(long_recollapsed_bounds.size.height) - h_collapsed).abs() <= 1.0,
            "recollapsed height must match initial collapsed height"
        );

        // Re-expand and switch session -> expanded_user_prompts clears cleanly.
        let toggle_reexpand_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("toggle bounds");
        vcx.simulate_click(toggle_reexpand_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_other);
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.is_empty()));
    }

    #[gpui::test]
    async fn borderless_work_rows_and_active_status_sweep_settle_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sweep").expect("sid");
        let req = RequestId::new("req_sweep").expect("req");
        let turn = TurnId::new("t_sweep").expect("turn");
        let msg = MessageId::new("m_sweep").expect("msg");
        let core_id = runtime.agents_snapshot().core_instance_id;

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Sweep test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_sweep").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Audit transcript chrome".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let make_tool_pair = |seq_start: u64, cid: &str, name: &str, arg: &str, is_err: bool| {
            let call = RuntimeEvent::Protocol {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq_start,
                    payload: FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                        session_id: sid.clone(),
                        request_id: req.clone(),
                        turn_id: turn.clone(),
                        call_id: cid.into(),
                        tool_name: name.into(),
                        args_json: arg.into(),
                    }),
                },
            };
            let res = RuntimeEvent::Protocol {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq_start + 1,
                    payload: FrontendEvent::ToolResult(ToolResultDto {
                        session_id: sid.clone(),
                        request_id: req.clone(),
                        turn_id: turn.clone(),
                        call_id: cid.into(),
                        result_summary: if is_err {
                            "exit 1: permission denied".into()
                        } else {
                            "ok".into()
                        },
                        is_err,
                        policy_blocked: false,
                    }),
                },
            };
            vec![call, res]
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(820.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.view_mode = TranscriptViewMode::Verbose;
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sweep test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Live thinking starts -> borderless collapsed header + active status luminance sweep.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::TurnDelta {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: Some(sid.clone()),
                            request_id: Some(req.clone()),
                            sequence: 1,
                            payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                session_id: sid.clone(),
                                request_id: req.clone(),
                                turn_id: turn.clone(),
                                message_id: msg.clone(),
                                sequence: 1,
                                text: "<think>Inspecting canvas framing.".into(),
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(
            vcx.debug_bounds("turn-work-trigger-t_sweep").is_some(),
            "collapsed live thinking header must render"
        );
        let (active0, phase0) = root.read_with(&vcx, |v, _| v.status_sweep_snapshot());
        assert!(active0, "status sweep must run while actively working");
        assert!(root.read_with(&vcx, |v, _| v.active_animation_count()) > 0);
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations) > 0,
            "frame telemetry must report active sweep while working"
        );

        for _ in 0..8 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(50));
            draw(&mut vcx);
        }
        let (active1, phase1) = root.read_with(&vcx, |v, _| v.status_sweep_snapshot());
        assert!(active1);
        assert_ne!(
            phase0, phase1,
            "status sweep phase must advance smoothly across active frames"
        );
        let t = StudioTheme::basalt_dark();
        assert_ne!(status_sweep_color(t, 0.0), status_sweep_color(t, 0.9));

        // 2. reduce_motion disables sweep immediately and reports 0 active animations.
        vcx.update(|_, cx| cx.set_reduce_motion(true));
        draw(&mut vcx);
        assert_eq!(
            root.read_with(&vcx, |v, _| v.status_sweep_snapshot()),
            (false, 0.0)
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.status_sweep_snapshot().0));

        // 3. Emit grouped read/command tools + 1 errored tool and finish turn -> settles to 0 idle.
        let mut evs = Vec::new();
        evs.extend(make_tool_pair(
            2,
            "r1",
            "read_file",
            r#"{"path":"a.rs"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            4,
            "r2",
            "read_file",
            r#"{"path":"b.rs"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            6,
            "cmd1",
            "run_command",
            r#"{"command":"git status"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            8,
            "err1",
            "run_command",
            r#"{"command":"cat missing"}"#,
            true,
        ));
        evs.push(RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: 10,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: "Done auditing.".into(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(evs, cx);
                cx.notify();
            });
        });
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }

        // Borderless grouped row renders and expands cleanly; errored row remains visible.
        let grp_bounds = vcx
            .debug_bounds("transcript-tool-group-t_sweep-g0")
            .expect("grouped tool row must render");
        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_none());
        assert!(vcx.debug_bounds("transcript-tool-row-err1").is_some());
        vcx.simulate_click(grp_bounds.center(), gpui::Modifiers::none());
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }
        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-cmd1").is_some());

        // Strictly 0 idle once settled.
        assert_eq!(
            root.read_with(&vcx, |v, _| v.status_sweep_snapshot()),
            (false, 0.0)
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "frame telemetry must settle strictly to 0 idle after turn completion"
        );
    }

    #[gpui::test]
    async fn copy_message_copies_full_unclamped_user_prompt_and_full_assistant_response(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_user = SessionId::new("sess_copy_user").expect("sid_user");
        let sid_asst = SessionId::new("sess_copy_asst").expect("sid_asst");
        let full_user_prompt = (1..=14)
            .map(|i| format!("Line {i}: Inspect café tokens — multi-byte check 🌍"))
            .collect::<Vec<_>>()
            .join("\n");
        let clamped = clamp_user_prompt_preview(&full_user_prompt).expect("must clamp");
        assert!(clamped.ends_with('…'));
        assert_ne!(clamped, full_user_prompt);

        let full_asst_markdown = "\
## Summary

First paragraph with **bold** details and `CommitMono`.

```rust
fn verify() -> usize {
    42
}
```

Final paragraph with café — 🌍.";

        let user_only_session = AgentSessionLiveDto {
            session_id: sid_user.clone(),
            title: "Copy user test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_long").expect("m_u_long"),
                session_id: sid_user.clone(),
                role: MessageRole::User,
                text: full_user_prompt.clone(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        let turn_id = TurnId::new("t_copy_asst").expect("t_copy_asst");
        let asst_msg_id = MessageId::new("m_a_multi").expect("m_a_multi");
        let req_id = skarn_protocol::RequestId::new("req_copy_asst").expect("req_copy_asst");
        let asst_session = AgentSessionLiveDto {
            session_id: sid_asst.clone(),
            title: "Copy assistant test".into(),
            created_at: Some(1),
            updated_at: Some(3),
            messages: vec![MessageDto {
                message_id: asst_msg_id.clone(),
                session_id: sid_asst.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "<think>Internal hidden working status label</think>\n{full_asst_markdown}"
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 1,
                    event: skarn_protocol::AgentTimelineEventDto::ToolCallStarted(
                        skarn_protocol::ToolCallStartedDto {
                            request_id: req_id.clone(),
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            call_id: "c_read".into(),
                            tool_name: "read_file".into(),
                            args_json: r#"{"path":"src/main.rs"}"#.into(),
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 2,
                    event: skarn_protocol::AgentTimelineEventDto::ToolResult(
                        skarn_protocol::ToolResultDto {
                            request_id: req_id.clone(),
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            call_id: "c_read".into(),
                            result_summary: "ok".into(),
                            is_err: false,
                            policy_blocked: false,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 3,
                    event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                        skarn_protocol::ChatCompletedDto {
                            request_id: req_id,
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            message_id: asst_msg_id,
                            model_id: Some("test/model".into()),
                            text: format!(
                                "<think>Internal hidden working status label</think>\n{full_asst_markdown}"
                            ),
                            total_tokens: 0,
                            cost_usd: 0.0,
                        },
                    ),
                },
            ],
            ..user_only_session.clone()
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid_user.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![user_only_session, asst_session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open copy test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Clamped user prompt still copies the FULL un-clamped raw text.
        assert!(vcx.debug_bounds("user-prompt-toggle-expand").is_some());
        let user_copy_btn = vcx
            .debug_bounds("transcript-action-copy")
            .expect("user copy button");
        vcx.simulate_click(user_copy_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let copied_user = vcx
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("clipboard text after user copy");
        assert_eq!(copied_user, full_user_prompt);
        assert!(copied_user.contains("Line 14:"));
        assert_eq!(
            root.read_with(&vcx, |v, _| v.copied_key.clone()),
            Some("user-m_u_long".to_string())
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // Session switch cancels/clears active copy confirmation immediately.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_asst.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert_eq!(root.read_with(&vcx, |v, _| v.copied_key.clone()), None);

        // Assistant response spans multiple blocks; Copy writes full raw Markdown
        // without internal thinking/working-status labels.
        let block_count = root.read_with(&vcx, |v, _| {
            v.cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                .count()
        });
        assert!(
            block_count >= 3,
            "expected multi-block assistant turn, got {block_count}"
        );
        let asst_copy_btn = vcx
            .debug_bounds("transcript-action-copy")
            .expect("assistant copy button");
        vcx.simulate_click(asst_copy_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let copied_asst = vcx
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("clipboard text after assistant copy");
        assert_eq!(copied_asst, full_asst_markdown);
        assert!(!copied_asst.contains("Internal hidden working status label"));
        assert!(!copied_asst.contains("read_file"));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // After ~1.5s one-shot timer elapses, transient `Copied` resets with 0 idle frames.
        vcx.background_executor
            .advance_clock(Duration::from_millis(1600));
        vcx.run_until_parked();
        draw(&mut vcx);
        assert_eq!(root.read_with(&vcx, |v, _| v.copied_key.clone()), None);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn retry_button_resubmits_triggering_prompt_and_blocks_during_active_stream(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_retry_test").expect("sid");
        let req_1 = skarn_protocol::RequestId::new("req_retry_1").expect("req_1");
        let req_2 = skarn_protocol::RequestId::new("req_retry_2").expect("req_2");
        let turn_1 = TurnId::new("t_retry_1").expect("turn_1");
        let turn_2 = TurnId::new("t_retry_2").expect("turn_2");
        let msg_a1 = MessageId::new("m_a1").expect("m_a1");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Retry test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u1").expect("m_u1"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Audit theme tokens".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: msg_a1.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Theme tokens audited.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_u2").expect("m_u2"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Run verification suite".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 1,
                    event: skarn_protocol::AgentTimelineEventDto::ToolCallStarted(
                        skarn_protocol::ToolCallStartedDto {
                            request_id: req_1.clone(),
                            session_id: sid.clone(),
                            turn_id: turn_1.clone(),
                            call_id: "c_edit".into(),
                            tool_name: "edit_file".into(),
                            args_json:
                                r#"{"path":"src/theme.rs","old_string":"a","new_string":"b"}"#
                                    .into(),
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 2,
                    event: skarn_protocol::AgentTimelineEventDto::ToolResult(
                        skarn_protocol::ToolResultDto {
                            request_id: req_1.clone(),
                            session_id: sid.clone(),
                            turn_id: turn_1.clone(),
                            call_id: "c_edit".into(),
                            result_summary: "ok".into(),
                            is_err: false,
                            policy_blocked: false,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 3,
                    event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                        skarn_protocol::ChatCompletedDto {
                            request_id: req_1,
                            session_id: sid.clone(),
                            turn_id: turn_1,
                            message_id: msg_a1,
                            model_id: Some("test/model".into()),
                            text: "Theme tokens audited.".into(),
                            total_tokens: 0,
                            cost_usd: 0.0,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 4,
                    event: skarn_protocol::AgentTimelineEventDto::ChatFailed(
                        skarn_protocol::ChatFailedDto {
                            request_id: req_2,
                            session_id: sid.clone(),
                            turn_id: turn_2,
                            error: skarn_protocol::ProtocolErrorDto {
                                code: "provider_timeout".into(),
                                message: "Upstream request timed out.".into(),
                                retryable: true,
                                ..Default::default()
                            },
                        },
                    ),
                },
            ],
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

        let session_for_stream = session.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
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
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open retry test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Latest item is a failed empty-prose turn: Retry is visible; Copy/Reply stay absent for empty prose.
        assert_eq!(
            root.read_with(&vcx, |v, _| v
                .latest_settled_assistant_turn_id()
                .map(str::to_string)),
            Some("t_retry_2".to_string())
        );
        let retry_btn = vcx
            .debug_bounds("transcript-action-retry")
            .expect("retry button on failed turn");
        vcx.simulate_click(retry_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        draw(&mut vcx);

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone()),
            vec!["Run verification suite".to_string()]
        );
        assert!(root.read_with(&vcx, |v, _| v.live_follow));
        assert!(root.read_with(&vcx, |v, _| v.list_state.is_following_tail()));

        // While a turn is actively streaming, Retry is blocked at both UI and bridge layers.
        let req_live = skarn_protocol::RequestId::new("req_retry_live").expect("req_live");
        let turn_live = TurnId::new("t_retry_live").expect("turn_live");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let mut live = session_for_stream.clone();
                live.active_request_id = Some(req_live.clone());
                live.state = Some(skarn_protocol::AgentStateDto {
                    request_id: req_live.clone(),
                    session_id: sid.clone(),
                    turn_id: turn_live.clone(),
                    state: skarn_protocol::AgentPhase::Thinking,
                    tool_name: None,
                });
                b.snapshot.sessions = vec![live];
                b.active_session_id = Some(sid.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(
            bridge.read_with(&vcx, |b, _| b.is_active_turn_running()),
            "streaming session must report active turn running"
        );

        let blocked = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.retry_prompt_for_turn("Run verification suite".into(), cx)
            })
        });
        assert!(!blocked, "bridge must block Retry while streaming");
        if let Some(btn) = vcx.debug_bounds("transcript-action-retry") {
            vcx.simulate_click(btn.center(), gpui::Modifiers::none());
            vcx.run_until_parked();
            draw(&mut vcx);
        }
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.dispatched_prompts.len()),
            1,
            "clicking Retry while streaming must not double-dispatch"
        );
        assert!(root.read_with(&vcx, |v, _| v.list_state.is_following_tail()));
    }

    #[gpui::test]
    async fn launch_emblem_respects_reduce_motion_and_clears_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_launch_ui").expect("sid");
        let req = skarn_protocol::RequestId::new("req_launch_ui").expect("req");
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Launch Test".into(),
            created_at: None,
            updated_at: None,
            model_id: None,
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u1").expect("m_u1"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Start Codex".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
            plane_id: skarn_protocol::PlaneId::codex_app_server(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: Some(skarn_protocol::PlaneLaunchStateDto {
                plane_id: skarn_protocol::PlaneId::codex_app_server(),
                stage: skarn_protocol::PlaneLaunchStage::Initializing,
                started_at_ms: 1_000,
            }),
        };

        let session_for_open = session.clone();
        let sid_open = sid.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(rt, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session_for_open];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open launch test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Active cold launch with motion enabled: emblem animates and telemetry > 0.
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(vcx.debug_bounds("transcript-agent-launch-row").is_some());
        assert!(vcx.debug_bounds("transcript-launch-stop-btn").is_some());
        assert!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot().0),
            "launch emblem must animate while launching and !reduce_motion"
        );
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()) > 0,
            "FrameTelemetry::active_animations must be > 0 while launching"
        );

        // 2. Under reduce_motion == true: zero animation frames requested (active_animations == 0).
        vcx.update(|_, cx| cx.set_reduce_motion(true));
        draw(&mut vcx);
        assert_eq!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot()),
            (false, 0.0)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0,
            "reduce_motion must keep active_animations strictly 0"
        );

        // 3. Turn motion back on, then clear launch_state: telemetry resets strictly to 0.
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.launch_anim_snapshot().0));

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let mut cleared = session.clone();
                cleared.launch_state = None;
                cleared.active_request_id = None;
                b.snapshot.sessions = vec![cleared];
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("transcript-agent-launch-row").is_none());
        assert_eq!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot()),
            (false, 0.0)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0,
            "clearing launch_state must immediately reset FrameTelemetry::active_animations to 0"
        );
    }

    #[gpui::test]
    async fn transcript_search_bar_stays_within_260px_and_320px_panes_with_zero_idle_anims(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(420.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_transcript_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open transcript narrow window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            let root = window.root(&mut vcx).expect("transcript root");
            vcx.update(|window, cx| {
                bridge.update(cx, |b, cx| {
                    b.new_session(cx);
                    let sid = b.active_session_id.clone().expect("sid");
                    if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid)
                    {
                        sess.messages.push(MessageDto {
                            message_id: MessageId::new("m-search-1").unwrap(),
                            session_id: sid.clone(),
                            role: MessageRole::User,
                            text: "Search target line".into(),
                            model_id: None,
                            images: Vec::new(),
                            context_mentions: Vec::new(),
                        });
                    }
                    b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                    cx.notify();
                });
                root.update(cx, |v, cx| v.open_search(window, cx));
                window.refresh();
                let _ = window.draw(cx);
            });

            let bar = vcx
                .debug_bounds("transcript-search-bar")
                .expect("search bar bounds");
            assert!(
                f32::from(bar.left()) >= -0.5 && f32::from(bar.right()) <= width + 0.5,
                "transcript-search-bar@{width}: overflowed pane (bar={bar:?})"
            );
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
                0,
                "transcript search bar at rest must keep active_animations == 0"
            );
        }
    }

    #[gpui::test]
    async fn transcript_approval_and_error_cards_fit_260px_and_320px_without_collapse(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(520.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_transcript_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open transcript approval window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            let root = window.root(&mut vcx).expect("transcript root");
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    b.new_session(cx);
                    let sid = b.active_session_id.clone().expect("sid");
                    if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid)
                    {
                        sess.approvals.push(ApprovalNeededDto {
                            request_id: RequestId::new("req_ap_narrow").unwrap(),
                            session_id: sid.clone(),
                            turn_id: TurnId::new("turn_ap_narrow").unwrap(),
                            approval_id: skarn_protocol::ApprovalId::new("ap-narrow").unwrap(),
                            tool_name: "shell.exec".into(),
                            path_or_command:
                                "cargo clippy --workspace --all-targets -- -D warnings".into(),
                            diff_or_input: Some("Verify clean formatting across targets.".into()),
                            workflow: None,
                            plan: None,
                            prompt: None,
                            subagent_id: None,
                            risk: Some(RiskLevelDto::High),
                            action_class: None,
                            question_timeout: None,
                            risk_reasons: vec![
                                "Remote script execution".into(),
                                "Deletes outside workspace".into(),
                            ],
                        });
                        sess.messages.push(MessageDto {
                            message_id: MessageId::new("m-user-err").unwrap(),
                            session_id: sid.clone(),
                            role: MessageRole::User,
                            text: "Run check".into(),
                            model_id: None,
                            images: Vec::new(),
                            context_mentions: Vec::new(),
                        });
                        sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                            code: "timeout".into(),
                            message: "Request timed out while waiting for provider response."
                                .into(),
                            retryable: true,
                            ..Default::default()
                        });
                    }
                    b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                    cx.notify();
                });
            });
            crate::ui::primitives::begin_row_bounds_capture();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let rows = crate::ui::primitives::take_row_bounds_capture();
            if let Some(ap) = vcx.debug_bounds("transcript-approval-card") {
                assert!(
                    f32::from(ap.left()) >= -0.5 && f32::from(ap.right()) <= width + 0.5,
                    "approval@{width}: card overflowed (ap={ap:?})"
                );
            }
            for row in rows.iter().filter(|r| r.label.contains("Turn failed")) {
                let text_col = row.text_col.expect("error callout text_col");
                assert!(
                    f32::from(text_col.size.width) >= width - 120.0,
                    "error@{width}: text column collapsed to {:?}",
                    text_col.size.width
                );
            }
            let _ = root;
        }
    }

    #[test]
    fn split_status_label_and_single_line_hint_preserve_truncation() {
        assert_eq!(
            split_active_status_label("Working · 12s"),
            ("Working · ", "12s")
        );
        assert_eq!(
            split_active_status_label("Working · 12s · Running command ..."),
            ("Working · 12s · ", "Running command ...")
        );
        assert_eq!(
            split_active_status_label(
                "Working · 12s · Checking layout · long trailing summary segment"
            ),
            (
                "Working · 12s · ",
                "Checking layout · long trailing summary segment"
            )
        );
        assert_eq!(
            single_line_tool_hint("echo first_line\n    echo second_line\tvalue"),
            "echo first_line echo second_line value"
        );
        assert_eq!(
            single_line_tool_hint("git status --short"),
            "git status --short"
        );
    }

    #[gpui::test]
    async fn live_tool_row_and_working_header_truncate_without_overflow_or_collision(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::AgentStateDto;

        let sid = SessionId::new("sess_tool_overflow").expect("sid");
        let req = RequestId::new("req_tool_overflow").expect("req");
        let tid = TurnId::new("t_overflow").expect("tid");
        let mid_narr = MessageId::new("m_overflow_narr").expect("mid");
        let narration = concat!(
            "Inspecting layout · verifying single-line ellipsis truncation ",
            "across narrow transcript panes"
        );
        let long_cmd_args = concat!(
            r#"{"command":"powershell -NoProfile -Command Get-ChildItem -Recurse "#,
            r#"-Path /example/very/deeply/nested/directory/with/"#,
            r#"extremely_long_unbroken_segment_abcdefghijklmnopqrstuvwxyz0123456789"}"#
        );
        let multi_cmd_args = concat!(
            r#"{"command":"echo first_line\necho second_line_with_very_long_path_"#,
            r#"/example/alpha/beta/gamma/delta/epsilon/zeta/eta/theta/iota/kappa"}"#
        );
        let mcp_tool = concat!(
            "mcp__workspace_server__execute_extremely_long_",
            "diagnostic_operation"
        );
        let mcp_args = concat!(
            r#"{"command":"check --verbose --strict --target "#,
            r#"all_workspace_crates_and_binaries"}"#
        );
        let subagent_args = concat!(
            r#"{"mission":"Audit every single layout row across narrow sidebar widths "#,
            r#"and verify zero horizontal overflow or status collision","policy":"read_only"}"#
        );

        for width in [260.0_f32, 320.0_f32, 760.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let session = AgentSessionLiveDto {
                session_id: sid.clone(),
                title: "Tool overflow regression".into(),
                created_at: Some(1),
                updated_at: Some(2),
                model_id: Some("test/model".into()),
                mode: AgentModeDto::Review,
                durable: true,
                active_request_id: Some(req.clone()),
                active_turn_id: Some(tid.clone()),
                state: Some(AgentStateDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: tid.clone(),
                    state: skarn_protocol::AgentPhase::RunningTool,
                    tool_name: Some("run_command".into()),
                }),
                messages: vec![MessageDto {
                    message_id: MessageId::new("m_u_overflow").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Run diagnostic command".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                }],
                timeline: vec![
                    AgentTimelineEntryDto {
                        sequence: 1,
                        event: AgentTimelineEventDto::Message(ChatDeltaDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            message_id: mid_narr.clone(),
                            sequence: 1,
                            text: narration.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 2,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "cmd_long".into(),
                            tool_name: "run_command".into(),
                            args_json: long_cmd_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 3,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "cmd_multi".into(),
                            tool_name: "run_command".into(),
                            args_json: multi_cmd_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 4,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "mcp_long".into(),
                            tool_name: mcp_tool.into(),
                            args_json: mcp_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 5,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "sub_long".into(),
                            tool_name: "spawn_subagent".into(),
                            args_json: subagent_args.into(),
                        }),
                    },
                ],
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

            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(520.0)),
            };
            let sid_init = sid.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    cx.set_reduce_motion(true);
                    crate::ui::register_context_menu_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            bridge.update(cx, |b, cx| {
                                b.view_mode = TranscriptViewMode::Normal;
                                b.snapshot.sessions = vec![session];
                                b.active_session_id = Some(sid_init);
                                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                                cx.notify();
                            });
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open live tool overflow window");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let trigger = vcx
                .debug_bounds("turn-work-trigger-t_overflow")
                .expect("working header trigger bounds");
            assert!(
                f32::from(trigger.left()) >= -0.5 && f32::from(trigger.right()) <= width + 0.5,
                "trigger@{width}: overflowed pane (trigger={trigger:?})"
            );
            assert!(
                f32::from(trigger.size.height) <= 30.0,
                "trigger@{width}: wrapped beyond single line (height={:?})",
                trigger.size.height
            );
            let active_lbl = vcx
                .debug_bounds("transcript-active-status-label")
                .expect("active status label bounds");
            assert!(
                f32::from(active_lbl.right()) <= f32::from(trigger.right()) + 0.5,
                "active_lbl@{width}: overflowed trigger (lbl={active_lbl:?}, trigger={trigger:?})"
            );

            for (cid, row_sel, hint_sel, status_sel) in [
                (
                    "cmd_long",
                    "transcript-tool-row-cmd_long",
                    "transcript-tool-row-hint-cmd_long",
                    "transcript-tool-row-status-cmd_long",
                ),
                (
                    "cmd_multi",
                    "transcript-tool-row-cmd_multi",
                    "transcript-tool-row-hint-cmd_multi",
                    "transcript-tool-row-status-cmd_multi",
                ),
                (
                    "mcp_long",
                    "transcript-tool-row-mcp_long",
                    "transcript-tool-row-hint-mcp_long",
                    "transcript-tool-row-status-mcp_long",
                ),
            ] {
                let row = vcx
                    .debug_bounds(row_sel)
                    .unwrap_or_else(|| panic!("tool row {cid} bounds@{width}"));
                let hint = vcx
                    .debug_bounds(hint_sel)
                    .unwrap_or_else(|| panic!("tool hint {cid} bounds@{width}"));
                let status = vcx
                    .debug_bounds(status_sel)
                    .unwrap_or_else(|| panic!("tool status {cid} bounds@{width}"));
                assert!(
                    f32::from(row.left()) >= -0.5 && f32::from(row.right()) <= width + 0.5,
                    "row {cid}@{width}: overflowed pane (row={row:?})"
                );
                assert!(
                    f32::from(row.size.height) <= 32.0,
                    "row {cid}@{width}: wrapped beyond single line (height={:?})",
                    row.size.height
                );
                assert!(
                    f32::from(status.size.width) > 0.0,
                    "status {cid}@{width}: collapsed to zero width"
                );
                assert!(
                    f32::from(status.right()) <= f32::from(row.right()) + 0.5,
                    "status {cid}@{width}: overflowed row (status={status:?}, row={row:?})"
                );
                assert!(
                    f32::from(hint.right()) <= f32::from(status.left()) + 0.5,
                    "hint {cid}@{width}: collided with status (hint={hint:?}, status={status:?})"
                );
            }

            let chip = vcx
                .debug_bounds("subagent-chip-sub_long")
                .expect("subagent chip bounds");
            assert!(
                f32::from(chip.left()) >= -0.5 && f32::from(chip.right()) <= width + 0.5,
                "subagent chip@{width}: overflowed pane (chip={chip:?})"
            );
        }
    }

    #[gpui::test]
    async fn pending_simple_prompt_hi_activates_thinking_animation_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pending_hi").expect("sid");
        let req = skarn_protocol::RequestId::new("req_pending_hi").expect("req");
        let pending_session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "hi".into(),
            created_at: None,
            updated_at: None,
            model_id: None,
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req),
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_hi").expect("m_hi"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "hi".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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

        // Immediately emits a streaming AssistantTurn placeholder before any delta/tool arrives.
        let items = crate::runtime_bridge::build_transcript_items(&pending_session);
        assert!(
            items.iter().any(|it| matches!(
                it,
                TranscriptItem::AssistantTurn {
                    is_streaming: true,
                    prose,
                    work: None,
                    ..
                } if prose.is_empty()
            )),
            "expected streaming AssistantTurn placeholder for pending 'hi' prompt, got {items:?}"
        );

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sess_init = pending_session.clone();
        let sid_init = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                let opts = gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(px(0.0), px(0.0)),
                        gpui::size(px(820.0), px(600.0)),
                    ))),
                    ..Default::default()
                };
                cx.open_window(opts, move |_, cx| {
                    let bridge = cx.new(|cx| {
                        let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                        b.active_session_id = Some(sid_init);
                        b.snapshot.sessions = vec![sess_init];
                        b
                    });
                    *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                    cx.new(|cx| TranscriptView::new(bridge, cx))
                })
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations) > 0,
            "pending 'hi' turn must activate thinking animation immediately"
        );

        // Once the turn settles with a reply, active_animations MUST drop strictly to 0.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                let s = &mut b.snapshot.sessions[0];
                s.active_request_id = None;
                s.messages.push(MessageDto {
                    message_id: MessageId::new("m_hi_reply").expect("m_hi_reply"),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Hello!".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                });
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "settled turn must return to 0 idle animations"
        );
    }

    #[test]
    fn file_resolve_cache_handles_spaces_percent_encoding_and_rejects_escapes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        let pdf_dir = dir.path().join("01_sample_project").join("Draft Edition");
        std::fs::create_dir_all(&pdf_dir).expect("mkdir");
        let pdf_path = pdf_dir.join("Quarterly Report 2027 - Notes.pdf");
        std::fs::write(&pdf_path, b"%PDF-1.7\nhello").expect("write pdf");
        let outside_pdf = outside.path().join("secret.pdf");
        std::fs::write(&outside_pdf, b"%PDF-1.7\nsecret").expect("write outside");

        let mut cache = FileResolveCache::new();
        cache.sync_root(Some(dir.path().to_string_lossy().into_owned()), 1);

        let by_spaces = cache
            .resolve_with_meta("01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf")
            .expect("resolve spaced path");
        assert_eq!(
            by_spaces.0,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );
        assert_eq!(by_spaces.2, 14);

        let by_encoded = cache
            .resolve(
                "<01_sample_project/Draft%20Edition/Quarterly%20Report%202027%20-%20Notes.pdf>",
            )
            .expect("resolve percent-encoded path");
        assert_eq!(
            by_encoded,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );

        let abs_str = outside_pdf.to_string_lossy().into_owned();
        assert!(cache.resolve(&abs_str).is_none());
        assert!(cache.resolve("../secret.pdf").is_none());
    }

    #[test]
    fn recovered_failed_commands_stay_hidden_outside_collapsed_drawer() {
        let failed = ToolWorkItem {
            call_id: "c1".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"python update_addr.py\"}".into(),
            result_summary: Some("AssertionError".into()),
            is_err: true,
            policy_blocked: false,
            finished: true,
        };
        let denied = ToolWorkItem {
            call_id: "c2".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"rm -rf /\"}".into(),
            result_summary: Some("denied by policy".into()),
            is_err: false,
            policy_blocked: true,
            finished: true,
        };
        let canceled = ToolWorkItem {
            call_id: "c3".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"cargo test\"}".into(),
            result_summary: Some("cancelled".into()),
            is_err: true,
            policy_blocked: false,
            finished: false,
        };
        let running = ToolWorkItem {
            call_id: "c4".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"python verify.py\"}".into(),
            result_summary: None,
            is_err: false,
            policy_blocked: false,
            finished: false,
        };
        let mut work = TurnWorkSummaryData::from_parts(
            "turn-recovered",
            String::new(),
            vec![failed.clone(), denied.clone(), canceled.clone()],
            4.2,
            false,
        )
        .expect("work summary");

        // After completion with 0 unresolved issues: failed/denied/canceled stay hidden; running shows.
        work.unresolved_issues = 0;
        work.recovered_issues = 2;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));
        assert!(should_show_tool_outside_collapsed_drawer(&running, &work));

        // After completion with unresolved issues: STILL hidden when collapsed.
        work.unresolved_issues = 2;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));

        // During active streaming: failed/denied/canceled STILL stay hidden outside collapsed drawer.
        work.unresolved_issues = 0;
        work.is_streaming = true;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));
        assert!(should_show_tool_outside_collapsed_drawer(&running, &work));

        // All three remain preserved inside timeline_steps so expanding the `>` drawer shows them.
        assert_eq!(work.timeline_steps.len(), 3);
    }

    #[gpui::test]
    async fn artifact_strip_deduplicates_canonical_paths_and_collapses_code_files_by_default(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_updates = dir.path().join("apps/skarn-gpui/src/updates.rs");
        let ai_updates = dir.path().join("crates/skarn-ai/src/updates.rs");
        std::fs::create_dir_all(app_updates.parent().unwrap()).expect("mkdir app");
        std::fs::create_dir_all(ai_updates.parent().unwrap()).expect("mkdir ai");
        std::fs::write(&app_updates, "// app updates\n").expect("write app");
        std::fs::write(&ai_updates, "// ai updates\n").expect("write ai");

        let ws_root = dir.path().to_string_lossy().into_owned();
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_artifact_dedup").expect("sid");
        let ws_root_init = ws_root.clone();
        let prose = "Checked `apps/skarn-gpui/src/updates.rs`, `./apps/skarn-gpui/src/updates.rs`, `apps\\skarn-gpui\\src\\updates.rs:42`, and `crates/skarn-ai/src/updates.rs`.";
        let prose_owned = prose.to_string();
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.0), px(0.0)),
                            gpui::size(px(900.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                            b.bootstrap.workspace.root = Some(ws_root_init);
                            b.active_session_id = Some(sid.clone());
                            b.snapshot.sessions = vec![AgentSessionLiveDto {
                                session_id: sid.clone(),
                                title: "Dedup".into(),
                                created_at: Some(1),
                                updated_at: Some(2),
                                model_id: Some("test/model".into()),
                                mode: AgentModeDto::Review,
                                durable: true,
                                active_request_id: None,
                                active_turn_id: None,
                                state: None,
                                messages: vec![MessageDto {
                                    message_id: MessageId::new("m_dedup").expect("m_dedup"),
                                    session_id: sid,
                                    role: MessageRole::Assistant,
                                    text: prose_owned,
                                    model_id: None,
                                    images: Vec::new(),
                                    context_mentions: Vec::new(),
                                }],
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
                            }];
                            b
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let (_, files) = root.update(&mut vcx, |view, _| {
            view.file_resolve_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_root(Some(ws_root.clone()), 1);
            view.collect_referenced_artifacts(prose, None)
        });
        assert_eq!(
            files.len(),
            2,
            "variants of apps/skarn-gpui/src/updates.rs must collapse to 1 entry alongside crates/skarn-ai/src/updates.rs"
        );
        let titles = disambiguated_artifact_titles(&files);
        assert_eq!(titles[0], "apps/skarn-gpui/src/updates.rs");
        assert_eq!(titles[1], "crates/skarn-ai/src/updates.rs");
        assert!(should_collapse_artifact_files_by_default(&files));
        assert_eq!(
            canonical_artifact_key("./apps\\skarn-gpui/src/updates.rs:12"),
            canonical_artifact_key("apps/skarn-gpui/src/updates.rs")
        );

        // Verify default rendered state is collapsed (toggle visible, individual file rows hidden).
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("transcript-artifacts-toggle").is_some());
        assert!(
            vcx.debug_bounds("transcript-artifact-file").is_none(),
            "referenced code files must be collapsed by default"
        );
    }

    #[gpui::test]
    async fn artifact_strip_collects_and_renders_pdfs_and_images_without_blocking(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf_dir = dir.path().join("01_sample_project").join("Draft Edition");
        std::fs::create_dir_all(&pdf_dir).expect("mkdir");
        std::fs::write(
            pdf_dir.join("Quarterly Report 2027 - Notes.pdf"),
            b"%PDF-1.7\ncontent",
        )
        .expect("write pdf");
        let img = image::RgbaImage::from_pixel(10, 6, image::Rgba([40, 140, 220, 255]));
        img.save(dir.path().join("preview.png")).expect("save png");

        let ws_root = dir.path().to_string_lossy().into_owned();
        let settings_path = dir.path().join("settings.json");
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let sid = SessionId::new("sess_artifact_strip").expect("sid");
        let ws_root_init = ws_root.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.0), px(0.0)),
                            gpui::size(px(900.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                            b.bootstrap.workspace.root = Some(ws_root_init);
                            b.active_session_id = Some(sid.clone());
                            b.snapshot.sessions = vec![AgentSessionLiveDto {
                                session_id: sid.clone(),
                                title: "Outputs".into(),
                                created_at: Some(1),
                                updated_at: Some(2),
                                model_id: Some("test/model".into()),
                                mode: AgentModeDto::Review,
                                durable: true,
                                active_request_id: None,
                                active_turn_id: None,
                                state: None,
                                messages: vec![MessageDto {
                                    message_id: MessageId::new("m_out").expect("m_out"),
                                    session_id: sid,
                                    role: MessageRole::Assistant,
                                    text: "Updated [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>) and ![Preview](preview.png).".into(),
                                    model_id: None,
                                    images: Vec::new(),
                                    context_mentions: Vec::new(),
                                }],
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
                            }];
                            b
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let (images, files) = root.update(&mut vcx, |view, _| {
            view.file_resolve_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_root(Some(ws_root.clone()), 1);
            view.collect_referenced_artifacts(
                "Updated [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>) and ![Preview](preview.png).",
                None,
            )
        });
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, "preview.png");
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].0,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge_cell.borrow().is_some());
    }
}
