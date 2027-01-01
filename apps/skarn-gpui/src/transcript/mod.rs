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

mod actions;
mod artifacts;
mod cards;
mod checkpoint;
mod init;
mod item_render;
mod items;
mod motion;
mod render;
mod search;
mod selection;
mod streaming;
mod thinking;
mod tools;
mod user_message;
mod work;

#[cfg(test)]
mod tests;

use tools::single_line_tool_hint;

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

impl TranscriptView {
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
}
