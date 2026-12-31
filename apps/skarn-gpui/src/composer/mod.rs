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
const COMPOSER_INDENT: &str = "  ";

/// Compact attached text snippet created when pasting large logs/scripts (`> 32 KiB` or `> 400 lines`).
pub type PendingTextSnippet = QueuedTextSnippet;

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
}

mod attachments;
mod context_indicator;
mod editor_surface;
mod input;
mod markdown;
mod model_picker;
mod permission_popover;
mod queue_strips;
mod render_shell;
mod slash_popup;
mod workspace_hud;

use editor_surface::{ComposerTextElement, ComposerUndoEntry, ShapedParagraph};
pub(super) use markdown::*;
use model_picker::ModelFlyoutTarget;

#[cfg(test)]
use model_picker::{
    effort_bar_targets_active, plane_model_entries, plane_setup_detail, scoped_models_for_target,
    should_flip_flyout_left, should_show_model_quick_search, should_use_narrow_single_panel,
};
#[cfg(test)]
use workspace_hud::*;

#[cfg(test)]
mod tests;
