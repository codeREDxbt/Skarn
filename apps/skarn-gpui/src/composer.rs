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

use std::ops::Range;
use std::path::PathBuf;

use gpui::{
    actions, anchored, deferred, div, fill, img, point, prelude::*, px, relative, size, Anchor,
    App, Bounds, ClipboardEntry, ClipboardItem, Context, CursorStyle, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, ExternalPaths, FocusHandle, Focusable,
    FontWeight, GlobalElementId, KeyBinding, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ObjectFit, PaintQuad, PathPromptOptions, Pixels, Point, Render, SharedString,
    Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, WrappedLine,
};
use skarn_protocol::{
    AgentModeDto, MentionCandidateDto, MentionEntryKindDto, ReasoningKindDto, SkillSourceDto,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::image_attachments::{
    filter_supported_image_paths, format_byte_size, from_clipboard_image, from_file_path,
    PendingImageAttachment, MAX_IMAGES_PER_MESSAGE,
};
use crate::image_preview_window::open_image_preview_window;
use crate::runtime_bridge::{
    format_compact_tokens, visible_reasoning_levels, ComposerWorkMode, ContextTone, RuntimeBridge,
};
use crate::theme::{
    tabular_nums, StudioTheme, FONT_MONO, RADIUS_1, RADIUS_2, RADIUS_MD, RADIUS_PILL, RADIUS_SM,
};
use crate::toasts::ToastTone;
use crate::ui::{
    icon, CalloutTone, ContextMenuEntry, ContextMenuItem, StudioCallout, StudioContextMenu,
    StudioIcon, StudioPopover,
};

const COMPOSER_MIN_INPUT_HEIGHT_PX: f32 = 44.0;
const COMPOSER_MAX_INPUT_HEIGHT_PX: f32 = 180.0;
/// Vertical padding (`py(6.0)` * 2) + top/bottom `1px` border on `composer-input-area`.
const COMPOSER_INPUT_CHROME_Y_PX: f32 = 14.0;
const COMPOSER_MAX_SHAPED_PARAGRAPHS: usize = 2000;

actions!(
    composer,
    [
        SendPrompt,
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
        Copy,
        Cut,
    ]
);

pub fn register_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("enter", SendPrompt, Some("Composer")),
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
        KeyBinding::new("ctrl-v", Paste, Some("Composer")),
        KeyBinding::new("ctrl-c", Copy, Some("Composer")),
        KeyBinding::new("ctrl-x", Cut, Some("Composer")),
    ]);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActivePopover {
    Model,
    Reasoning,
    Context,
    Mention,
    Slash,
    Workspace,
    PermissionMode,
}

#[derive(Clone, Debug)]
struct SlashItem {
    id: &'static str,
    command: String,
    title: String,
    description: String,
    badge: &'static str,
}

fn builtin_slash_commands() -> Vec<SlashItem> {
    vec![
        SlashItem {
            id: "deepen",
            command: "/deepen".into(),
            title: "Deepen Reasoning".into(),
            description: "Set reasoning effort to high for deeper analysis".into(),
            badge: "built-in",
        },
        SlashItem {
            id: "compact",
            command: "/compact".into(),
            title: "Compact Thread".into(),
            description: "Compact conversation history into the active model".into(),
            badge: "built-in",
        },
        SlashItem {
            id: "plan",
            command: "/plan".into(),
            title: "Plan Mode".into(),
            description: "Switch permission mode to Read-only planning".into(),
            badge: "built-in",
        },
        SlashItem {
            id: "review",
            command: "/review".into(),
            title: "Review Changes".into(),
            description: "Insert a targeted code-review prompt".into(),
            badge: "built-in",
        },
        SlashItem {
            id: "new",
            command: "/new".into(),
            title: "New Thread".into(),
            description: "Start a fresh agent session".into(),
            badge: "built-in",
        },
    ]
}

fn build_slash_items(query: &str, skills: &[SkillSourceDto]) -> Vec<SlashItem> {
    let mut all = builtin_slash_commands();
    for skill in skills {
        all.push(SlashItem {
            id: "skill",
            command: format!("/skill:{}", skill.name),
            title: skill.name.clone(),
            description: skill
                .description
                .clone()
                .unwrap_or_else(|| format!("Attach workspace skill {}", skill.path)),
            badge: "skill",
        });
    }
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return all;
    }
    let term = q.strip_prefix('/').unwrap_or(&q);
    all.into_iter()
        .filter(|item| {
            item.command.to_ascii_lowercase().contains(term)
                || item.title.to_ascii_lowercase().contains(term)
                || item.description.to_ascii_lowercase().contains(term)
        })
        .collect()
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
    pub row: Option<Bounds<Pixels>>,
    pub model: Option<Bounds<Pixels>>,
    pub reasoning: Option<Bounds<Pixels>>,
    pub context: Option<Bounds<Pixels>>,
    pub attach: Option<Bounds<Pixels>>,
    pub send: Option<Bounds<Pixels>>,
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
    mention_range: Option<Range<usize>>,
    mention_query: String,
    mention_items: Vec<MentionCandidateDto>,
    slash_range: Option<Range<usize>>,
    slash_query: String,
    slash_items: Vec<SlashItem>,
    completion_index: usize,
    pending_images: Vec<PendingImageAttachment>,
    is_drag_over: bool,
    pending_trust_prompt_mode: Option<AgentModeDto>,
    #[cfg(test)]
    pub last_footer_bounds: std::rc::Rc<std::cell::RefCell<ComposerFooterBounds>>,
}

impl ComposerView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_mode(bridge, false, cx)
    }

    pub fn new_compact(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        Self::new_with_mode(bridge, true, cx)
    }

    fn new_with_mode(bridge: Entity<RuntimeBridge>, compact: bool, cx: &mut Context<Self>) -> Self {
        cx.observe(&bridge, |this, b, cx| {
            let injected = b.update(cx, |br, _| br.take_composer_context());
            if let Some(ctx_block) = injected {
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
            }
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
                "Ask Skarn Agents… (@ for files, / for commands)".into()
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
            mention_range: None,
            mention_query: String::new(),
            mention_items: Vec::new(),
            slash_range: None,
            slash_query: String::new(),
            slash_items: Vec::new(),
            completion_index: 0,
            pending_images: Vec::new(),
            is_drag_over: false,
            pending_trust_prompt_mode: None,
            #[cfg(test)]
            last_footer_bounds: std::rc::Rc::new(std::cell::RefCell::new(
                ComposerFooterBounds::default(),
            )),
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
            let skills = self.bridge.read(cx).available_skills();
            let items = build_slash_items(&query, &skills);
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
            self.active_popover = None;
            self.mention_range = None;
            self.slash_range = None;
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
        self.active_popover = None;
        self.mention_range = None;
        cx.notify();
    }

    fn apply_slash(&mut self, item: &SlashItem, window: &mut Window, cx: &mut Context<Self>) {
        self.active_popover = None;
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
            }
            Some(ActivePopover::Slash) => {
                if let Some(item) = self.slash_items.get(self.completion_index).cloned() {
                    self.apply_slash(&item, window, cx);
                }
            }
            _ => {}
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus_handle.focus(window, cx);
    }

    fn toggle_work_mode(
        &mut self,
        _: &ToggleWorkMode,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    /// Filter and attach dropped/pasted/picked image file paths, notifying cleanly on unsupported types.
    pub fn attach_image_paths(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) -> usize {
        let (accepted, rejected) = filter_supported_image_paths(&paths);
        if !rejected.is_empty() {
            let sample = rejected
                .iter()
                .filter_map(|p| p.file_name().and_then(|n| n.to_str()))
                .take(3)
                .collect::<Vec<_>>()
                .join(", ");
            self.bridge.update(cx, |b, cx| {
                b.push_toast(
                    ToastTone::Warn,
                    "Unsupported file ignored",
                    Some(format!(
                        "{sample} — supported: .png, .jpg, .jpeg, .webp, .gif"
                    )),
                    None,
                    cx,
                );
            });
        }
        let mut attached = 0usize;
        for path in accepted {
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
            prompt: Some("Attach images".into()),
        });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt_rx.await {
                let _ = this.update(cx, |view, cx| {
                    view.attach_image_paths(paths, cx);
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
                .gap(px(8.0))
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
                        .gap(px(3.0))
                        .w(px(64.0))
                        .child(
                            div()
                                .id(SharedString::from(format!("pending-thumb-{id}")))
                                .relative()
                                .w(px(48.0))
                                .h(px(48.0))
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
                                // Hover remove × button
                                .child(
                                    div()
                                        .id(SharedString::from(format!("pending-remove-{id}")))
                                        .opacity(0.0)
                                        .group_hover(group_name.clone(), |s| s.opacity(1.0))
                                        .absolute()
                                        .top(px(2.0))
                                        .right(px(2.0))
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(px(RADIUS_1))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| s.bg(t.err_well).border_color(t.err))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            this.remove_pending_image(&remove_id, cx);
                                        }))
                                        .child(icon(StudioIcon::Close, 9.5, t.ink_bright)),
                                )
                                // Hover Pop Out icon button
                                .child(
                                    div()
                                        .id(SharedString::from(format!("pending-popout-{id}")))
                                        .opacity(0.0)
                                        .group_hover(group_name, |s| s.opacity(1.0))
                                        .absolute()
                                        .bottom(px(2.0))
                                        .right(px(2.0))
                                        .w(px(16.0))
                                        .h(px(16.0))
                                        .rounded(px(RADIUS_1))
                                        .bg(t.elevated)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .hover(|s| s.bg(t.surface_hover).border_color(t.pyrite))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.stop_propagation();
                                            let bridge = this.bridge.clone();
                                            let data = preview_popout.clone();
                                            open_image_preview_window(data, bridge, cx);
                                        }))
                                        .child(icon(StudioIcon::PopOut, 9.5, t.ink_bright)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(1.0))
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(9.5))
                                .text_color(t.ink_muted)
                                .child(dims)
                                .child(size_lbl),
                        )
                })),
        )
    }

    fn submit_current_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self.content.to_string();
        let has_images = !self.pending_images.is_empty();
        if prompt.trim().is_empty() && !has_images {
            return;
        }
        if has_images && !self.bridge.read(cx).active_model_supports_vision() {
            // Keep draft & attachments intact; inline StudioCallout explains why send is blocked.
            cx.notify();
            return;
        }
        let attachments = self
            .pending_images
            .drain(..)
            .map(|img| img.to_attachment_dto())
            .collect::<Vec<_>>();
        let is_running = self.bridge.read(cx).is_active_turn_running();
        self.content = "".into();
        self.selected_range = 0..0;
        self.selection_reversed = false;
        self.marked_range = None;
        self.active_popover = None;
        window.notify_text_input_changed(&self.focus_handle);
        if is_running {
            self.bridge
                .update(cx, |b, cx| b.queue_steering_note(prompt, cx));
        } else {
            self.bridge.update(cx, |b, cx| {
                b.send_prompt_with_attachments(prompt, attachments, cx)
            });
        }
        cx.notify();
    }

    fn insert_newline(&mut self, _: &InsertNewline, window: &mut Window, cx: &mut Context<Self>) {
        self.replace_text_in_range(None, "\n", window, cx);
    }

    fn cancel_turn(&mut self, _: &CancelTurn, _window: &mut Window, cx: &mut Context<Self>) {
        if self.active_popover.is_some() {
            self.active_popover = None;
            cx.notify();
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
        // 2. Check Explorer-copied image file paths before falling back to text paste.
        let mut pasted_paths = Vec::new();
        for entry in item.entries() {
            if let ClipboardEntry::ExternalPaths(ext_paths) = entry {
                pasted_paths.extend(ext_paths.0.iter().cloned());
            }
        }
        if !pasted_paths.is_empty() {
            let (accepted, _) = filter_supported_image_paths(&pasted_paths);
            if !accepted.is_empty() {
                self.attach_image_paths(pasted_paths, cx);
                return;
            }
        }
        // 3. Fallback to normal text paste.
        if let Some(text) = item.text() {
            let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
            self.replace_text_in_range(None, &normalized, window, cx);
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
            self.attach_image_paths(pasted_paths, cx);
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
                    ClipboardEntry::ExternalPaths(p) => {
                        !filter_supported_image_paths(&p.0).0.is_empty()
                    }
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

        let (source_text, base_color) = if show_placeholder {
            (placeholder, theme.ink_disabled)
        } else {
            (content.clone(), theme.ink_bright)
        };

        let mut paragraphs = Vec::new();
        let mut y_offset = px(0.0);
        let mut byte_cursor = 0usize;

        for (para_idx, raw_line) in source_text.as_ref().split('\n').enumerate() {
            if para_idx >= COMPOSER_MAX_SHAPED_PARAGRAPHS {
                break;
            }
            let line_len = raw_line.len();
            let byte_range = byte_cursor..byte_cursor + line_len;
            let run = TextRun {
                len: line_len,
                font: text_style.font(),
                color: base_color.into(),
                background_color: None,
                underline: marked_range.as_ref().and_then(|mr| {
                    (mr.start < byte_range.end && mr.end > byte_range.start).then_some(
                        UnderlineStyle {
                            color: Some(theme.pyrite.into()),
                            thickness: px(1.0),
                            wavy: false,
                        },
                    )
                }),
                strikethrough: None,
            };
            let runs = if line_len > 0 { vec![run] } else { Vec::new() };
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
        let (active_project, badge_label, recent, active_trusted) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.active_project(),
                    b.workspace_badge_label(),
                    b.recent_workspace_entries(),
                    b.is_active_workspace_trusted(),
                )
            });
        let is_scratch = active_project.is_none();
        let is_git_repo = active_project.as_ref().is_some_and(|p| p.is_git_repo);
        let open = self.active_popover == Some(ActivePopover::Workspace);

        div()
            .id("composer-grounding-strip")
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.0))
            .pb(px(4.0))
            .child(
                div()
                    .id("composer-workspace-badge")
                    .max_w(px(320.0))
                    .h(px(22.0))
                    .px(px(7.0))
                    .rounded(px(RADIUS_SM))
                    .bg(if open { t.elevated } else { t.surface })
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_popover =
                            if this.active_popover == Some(ActivePopover::Workspace) {
                                None
                            } else {
                                Some(ActivePopover::Workspace)
                            };
                        cx.notify();
                    }))
                    .child(icon(
                        if is_git_repo {
                            StudioIcon::GitBranch
                        } else {
                            StudioIcon::Folder
                        },
                        11.0,
                        if is_scratch { t.ink_muted } else { t.pyrite },
                    ))
                    .child(
                        div()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .text_color(if is_scratch {
                                t.ink_muted
                            } else {
                                t.ink_secondary
                            })
                            .child(badge_label),
                    )
                    .child(icon(
                        if open {
                            StudioIcon::ChevronDown
                        } else {
                            StudioIcon::ChevronUp
                        },
                        9.5,
                        t.ink_muted,
                    )),
            )
            .when(open, |strip| {
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        if this.active_popover == Some(ActivePopover::Workspace) {
                            this.active_popover = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .id("composer-ws-open-folder")
                            .h(px(28.0))
                            .px(px(8.0))
                            .rounded(px(RADIUS_SM))
                            .hover(|s| s.bg(t.surface_hover))
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.active_popover = None;
                                this.bridge.update(cx, |b, cx| b.prompt_open_folder(cx));
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(12.0))
                                    .text_color(t.ink_bright)
                                    .child(icon(StudioIcon::Folder, 12.0, t.pyrite))
                                    .child("Open Folder…"),
                            )
                            .child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(9.5))
                                    .text_color(t.ink_muted)
                                    .child("Ctrl+Shift+O"),
                            ),
                    )
                    .when(is_git_repo, |col| {
                        col.child(
                            div()
                                .id("composer-ws-new-worktree")
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(RADIUS_SM))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .text_size(px(11.5))
                                .text_color(t.ink_primary)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.active_popover = None;
                                    this.bridge
                                        .update(cx, |b, cx| b.new_session_in_worktree(cx));
                                    cx.notify();
                                }))
                                .child(icon(StudioIcon::GitBranch, 11.5, t.ink_secondary))
                                .child("New Session in Worktree"),
                        )
                    })
                    .when(!is_scratch, |col| {
                        let active_root = active_project
                            .as_ref()
                            .map(|p| p.root.clone())
                            .unwrap_or_default();
                        col.child(
                            div()
                                .id("composer-ws-trust-toggle")
                                .h(px(26.0))
                                .px(px(8.0))
                                .rounded(px(RADIUS_SM))
                                .hover(|s| s.bg(t.surface_hover))
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.0))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.active_popover = None;
                                    this.bridge.update(cx, |b, cx| {
                                        if active_trusted {
                                            b.revoke_workspace_trust_path(&active_root, cx);
                                        } else {
                                            b.trust_workspace_path(&active_root, cx);
                                        }
                                    });
                                    cx.notify();
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .text_size(px(11.5))
                                        .text_color(if active_trusted { t.ok } else { t.warn })
                                        .child(icon(
                                            if active_trusted {
                                                StudioIcon::Shield
                                            } else {
                                                StudioIcon::Warning
                                            },
                                            11.5,
                                            if active_trusted { t.ok } else { t.warn },
                                        ))
                                        .child(if active_trusted {
                                            "Trusted"
                                        } else {
                                            "Untrusted — Trust…"
                                        }),
                                )
                                .child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(9.5))
                                        .text_color(t.ink_muted)
                                        .child(if active_trusted { "Revoke" } else { "Grant" }),
                                ),
                        )
                    })
                    .when(!recent.is_empty(), |col| {
                        col.child(div().h(px(1.0)).mx(px(6.0)).my(px(3.0)).bg(t.grid_minor))
                            .child(
                                div()
                                    .px(px(8.0))
                                    .text_size(px(10.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.ink_muted)
                                    .child("RECENT PROJECTS"),
                            )
                            .children(recent.into_iter().take(6).enumerate().map(|(i, proj)| {
                                let target_path = proj.path.clone();
                                let trust_path = proj.path.clone();
                                let proj_trusted = proj.is_trusted;
                                div()
                                    .id(("composer-ws-recent", i))
                                    .h(px(28.0))
                                    .px(px(8.0))
                                    .rounded(px(RADIUS_SM))
                                    .bg(if proj.is_active {
                                        t.surface_active
                                    } else {
                                        t.surface_floating
                                    })
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(6.0))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.active_popover = None;
                                        this.bridge.update(cx, |b, cx| {
                                            b.open_folder_at(target_path.clone(), cx);
                                        });
                                        cx.notify();
                                    }))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(if proj.is_active {
                                                t.ink_bright
                                            } else {
                                                t.ink_primary
                                            })
                                            .child(proj.name),
                                    )
                                    .child(
                                        div()
                                            .id(("composer-ws-recent-trust", i))
                                            .px(px(4.0))
                                            .py(px(1.5))
                                            .rounded(px(RADIUS_2))
                                            .bg(if proj_trusted { t.ok_well } else { t.warn_well })
                                            .border_1()
                                            .border_color(if proj_trusted {
                                                t.ok.alpha(0.35)
                                            } else {
                                                t.warn.alpha(0.45)
                                            })
                                            .flex_shrink_0()
                                            .font_family(FONT_MONO)
                                            .text_size(px(8.5))
                                            .text_color(if proj_trusted { t.ok } else { t.warn })
                                            .cursor_pointer()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.bridge.update(cx, |b, cx| {
                                                    if proj_trusted {
                                                        b.revoke_workspace_trust_path(
                                                            &trust_path,
                                                            cx,
                                                        );
                                                    } else {
                                                        b.trust_workspace_path(&trust_path, cx);
                                                    }
                                                });
                                                cx.notify();
                                            }))
                                            .child(if proj_trusted {
                                                "Trusted"
                                            } else {
                                                "Untrusted"
                                            }),
                                    )
                                    .when(proj.is_active, |row| {
                                        row.child(icon(StudioIcon::Check, 11.0, t.pyrite))
                                    })
                            }))
                    })
                    .when(!is_scratch, |col| {
                        col.child(div().h(px(1.0)).mx(px(6.0)).my(px(3.0)).bg(t.grid_minor))
                            .child(
                                div()
                                    .id("composer-ws-close-project")
                                    .h(px(26.0))
                                    .px(px(8.0))
                                    .rounded(px(RADIUS_SM))
                                    .hover(|s| s.bg(t.surface_hover))
                                    .cursor_pointer()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .text_size(px(11.5))
                                    .text_color(t.ink_secondary)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_popover = None;
                                        this.bridge.update(cx, |b, cx| b.close_project(cx));
                                        cx.notify();
                                    }))
                                    .child(icon(StudioIcon::Close, 11.0, t.ink_muted))
                                    .child("Close Project"),
                            )
                    })
                    .into_any_element();

                strip.child(div().absolute().bottom(px(26.0)).left_0().child(
                    StudioPopover::render(
                        "composer-workspace-popover",
                        t,
                        Anchor::BottomLeft,
                        240.0,
                        body,
                    ),
                ))
            })
    }

    fn render_permission_mode_picker(
        &mut self,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (mode, is_scratch, is_trusted) = self.bridge.read_with(cx, |b, _| {
            (
                b.permission_mode,
                b.is_scratch_mode(),
                b.is_active_workspace_trusted(),
            )
        });
        let open = self.active_popover == Some(ActivePopover::PermissionMode);
        let (pill_icon, pill_label, is_turbo) = match mode {
            AgentModeDto::ReadOnly => (StudioIcon::Lock, "Read-Only", false),
            AgentModeDto::AskBeforeChanges => (StudioIcon::Shield, "Ask", false),
            AgentModeDto::AutoEdit => (
                StudioIcon::Edit,
                if self.compact {
                    "Edits"
                } else {
                    "Accept Edits"
                },
                false,
            ),
            AgentModeDto::FullAccess => (StudioIcon::Bolt, "Turbo", true),
        };
        let fg = if is_turbo {
            t.warn
        } else if mode == AgentModeDto::AutoEdit {
            t.pyrite
        } else if open {
            t.ink_bright
        } else {
            t.ink_secondary
        };
        let bg = if is_turbo {
            t.warn_well
        } else if open {
            t.surface_active
        } else if mode == AgentModeDto::AutoEdit {
            t.tint_accent
        } else {
            t.surface
        };
        let border = if is_turbo {
            t.warn.alpha(0.7)
        } else if open || mode == AgentModeDto::AutoEdit {
            t.pyrite
        } else {
            t.grid_minor
        };

        let pending_trust_mode = self.pending_trust_prompt_mode;
        let options: [(AgentModeDto, StudioIcon, &'static str, &'static str); 4] = [
            (
                AgentModeDto::ReadOnly,
                StudioIcon::Lock,
                "Read-Only",
                "Read, search, and plan only; blocks edits and shell commands.",
            ),
            (
                AgentModeDto::AskBeforeChanges,
                StudioIcon::Shield,
                "Ask",
                "Prompts for approval on file writes and shell commands (default).",
            ),
            (
                AgentModeDto::AutoEdit,
                StudioIcon::Edit,
                "Accept Edits",
                "Auto-approves scoped edits in trusted workspaces; asks on shell.",
            ),
            (
                AgentModeDto::FullAccess,
                StudioIcon::Bolt,
                "Turbo (Bypass)",
                "Auto-approves edits & non-destructive commands. Hard safety limits stay on.",
            ),
        ];

        div()
            .id("composer-permission-mode-root")
            .relative()
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-permission-mode-trigger")
                    .h(px(20.0))
                    .px(px(6.0))
                    .rounded(px(RADIUS_2))
                    .bg(bg)
                    .border_1()
                    .border_color(border)
                    .hover(|s| s.border_color(if is_turbo { t.warn } else { t.grid_major }))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.active_popover = None;
                            this.pending_trust_prompt_mode = None;
                        } else {
                            this.active_popover = Some(ActivePopover::PermissionMode);
                            this.pending_trust_prompt_mode = None;
                        }
                        cx.notify();
                    }))
                    .child(icon(pill_icon, 10.0, fg))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.0))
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
                        8.5,
                        if is_turbo { t.warn } else { t.ink_muted },
                    )),
            )
            .when(open, |el| {
                let body = div()
                    .flex()
                    .flex_col()
                    .gap(px(3.0))
                    .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                        if this.active_popover == Some(ActivePopover::PermissionMode) {
                            this.active_popover = None;
                            this.pending_trust_prompt_mode = None;
                            cx.notify();
                        }
                    }))
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(t.ink_muted)
                            .child("WORKSPACE PERMISSIONS"),
                    )
                    .children(options.into_iter().enumerate().map(|(idx, (opt_mode, ic, title, desc))| {
                        let is_selected = mode == opt_mode;
                        let opt_is_turbo = opt_mode == AgentModeDto::FullAccess;
                        let needs_trust = matches!(
                            opt_mode,
                            AgentModeDto::AutoEdit | AgentModeDto::FullAccess
                        ) && (is_scratch || !is_trusted);
                        div()
                            .id(("composer-perm-opt", idx))
                            .w_full()
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_SM))
                            .bg(if is_selected && opt_is_turbo {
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
                            .gap(px(8.0))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if needs_trust {
                                    this.pending_trust_prompt_mode = Some(opt_mode);
                                    cx.notify();
                                    return;
                                }
                                this.pending_trust_prompt_mode = None;
                                this.active_popover = None;
                                this.bridge.update(cx, |b, cx| {
                                    b.set_permission_mode(opt_mode, cx);
                                });
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(7.0))
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().pt(px(2.0)).child(icon(
                                        ic,
                                        12.0,
                                        if opt_is_turbo {
                                            t.warn
                                        } else if is_selected {
                                            t.pyrite
                                        } else {
                                            t.ink_secondary
                                        },
                                    )))
                                    .child(
                                        div()
                                            .flex()
                                            .flex_col()
                                            .gap(px(1.5))
                                            .min_w_0()
                                            .child(
                                                div()
                                                    .text_size(px(11.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if opt_is_turbo {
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
                                                    .text_size(px(10.0))
                                                    .line_height(px(13.5))
                                                    .text_color(t.ink_muted)
                                                    .child(desc),
                                            ),
                                    ),
                            )
                            .when(is_selected, |row| {
                                row.child(icon(
                                    StudioIcon::Check,
                                    11.0,
                                    if opt_is_turbo { t.warn } else { t.pyrite },
                                ))
                            })
                    }))
                    .when_some(pending_trust_mode, |col, requested_mode| {
                        let prompt_label = if is_scratch {
                            "Open and trust a project folder first to enable Accept Edits or Turbo."
                        } else {
                            "This workspace is untrusted. Trust it first to enable automatic edits or Turbo commands."
                        };
                        col.child(div().h(px(1.0)).mx(px(6.0)).my(px(2.0)).bg(t.grid_minor))
                            .child(
                                div()
                                    .id("composer-perm-trust-prompt")
                                    .p(px(8.0))
                                    .rounded(px(RADIUS_SM))
                                    .bg(t.warn_well)
                                    .border_1()
                                    .border_color(t.warn.alpha(0.55))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(10.5))
                                            .line_height(px(14.5))
                                            .text_color(t.ink_primary)
                                            .child(prompt_label),
                                    )
                                    .when(!is_scratch, |box_el| {
                                        box_el.child(
                                            div()
                                                .id("composer-perm-trust-and-switch")
                                                .h(px(24.0))
                                                .px(px(8.0))
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.pyrite)
                                                .hover(|s| s.opacity(0.92))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .gap(px(5.0))
                                                .text_size(px(11.0))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(t.pyrite_ink)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.pending_trust_prompt_mode = None;
                                                    this.active_popover = None;
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.trust_active_workspace(cx);
                                                        b.set_permission_mode(requested_mode, cx);
                                                    });
                                                    cx.notify();
                                                }))
                                                .child(icon(StudioIcon::Shield, 11.0, t.pyrite_ink))
                                                .child("Trust Workspace"),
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
                                        .p(px(6.0))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.surface_floating)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .flex()
                                        .flex_col()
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
            .gap(px(2.0))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.active_popover = None;
                cx.notify();
            }))
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .text_color(t.ink_muted)
                    .child("Mentions")
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .child(format!("@{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(8.0))
                        .py(px(8.0))
                        .text_size(px(12.0))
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
                    .px(px(8.0))
                    .py(px(5.0))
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
                    .gap(px(8.0))
                    .on_click(cx.listener({
                        let chosen = item.clone();
                        move |this, _, window, cx| {
                            this.apply_mention(&chosen, window, cx);
                        }
                    }))
                    .child(icon(
                        ic,
                        12.5,
                        if selected { t.pyrite } else { t.ink_muted },
                    ))
                    .child(
                        div().flex_1().min_w_0().flex().flex_col().child(
                            div()
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(11.5))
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
                                .p(px(4.0))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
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

        let body = div()
            .id("composer-slash-scroll")
            .max_h(px(260.0))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(2.0))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.active_popover = None;
                cx.notify();
            }))
            .child(
                div()
                    .px(px(8.0))
                    .py(px(4.0))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(11.0))
                    .text_color(t.ink_muted)
                    .child("Slash commands")
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(10.5))
                            .child(format!("/{query}")),
                    ),
            )
            .when(items.is_empty(), |col| {
                col.child(
                    div()
                        .px(px(8.0))
                        .py(px(8.0))
                        .text_size(px(12.0))
                        .text_color(t.ink_muted)
                        .child("No matching commands or skills"),
                )
            })
            .children(items.into_iter().enumerate().map(|(ix, item)| {
                let selected = ix == active_ix;
                let ic = match item.id {
                    "new" => StudioIcon::Plus,
                    "plan" => StudioIcon::Shield,
                    "review" => StudioIcon::GitBranch,
                    "skill" => StudioIcon::Spark,
                    _ => StudioIcon::Terminal,
                };
                div()
                    .id(SharedString::from(format!("slash-opt-{ix}")))
                    .px(px(8.0))
                    .py(px(5.0))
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
                    .gap(px(8.0))
                    .on_click(cx.listener({
                        let chosen = item.clone();
                        move |this, _, window, cx| {
                            this.apply_slash(&chosen, window, cx);
                        }
                    }))
                    .child(icon(
                        ic,
                        12.5,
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
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if selected {
                                        t.ink_bright
                                    } else {
                                        t.ink_primary
                                    })
                                    .child(item.command.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(10.5))
                                    .text_color(t.ink_muted)
                                    .child(item.description.clone()),
                            ),
                    )
                    .child(
                        div()
                            .px(px(5.0))
                            .py(px(1.0))
                            .rounded(px(RADIUS_2))
                            .bg(t.surface)
                            .font_family(FONT_MONO)
                            .text_size(px(9.5))
                            .text_color(t.ink_muted)
                            .child(item.badge),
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
                                .id("composer-slash-popover")
                                .w(px(340.0))
                                .p(px(4.0))
                                .rounded(px(RADIUS_MD))
                                .bg(t.surface_floating)
                                .border_1()
                                .border_color(t.grid_major)
                                .flex()
                                .flex_col()
                                .gap(px(2.0))
                                .child(body),
                        ),
                )
                .priority(20),
            ),
        )
    }

    fn render_model_picker(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let open = self.active_popover == Some(ActivePopover::Model);
        let (models, active_id) = self
            .bridge
            .read_with(cx, |b, _| (b.available_models(), b.effective_model_id()));
        let full_label = active_id
            .as_deref()
            .and_then(|id| {
                models
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.display_name.clone())
            })
            .or_else(|| active_id.clone())
            .unwrap_or_else(|| "Select model".to_string());
        let trigger_label = leaf_model_label(&full_label).to_string();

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
                    .relative()
                    .h(px(26.0))
                    .px(px(if self.compact { 6.0 } else { 8.0 }))
                    .min_w_0()
                    .max_w(px(if self.compact { 180.0 } else { 240.0 }))
                    .overflow_hidden()
                    .rounded(px(RADIUS_SM))
                    .bg(if open { t.surface_3 } else { t.surface })
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .text_size(px(11.5))
                    .text_color(t.ink_primary)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_popover = if this.active_popover == Some(ActivePopover::Model) {
                            None
                        } else {
                            Some(ActivePopover::Model)
                        };
                        cx.notify();
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        bounds_sink.borrow_mut().model = Some(b);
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
                    .child(div().min_w_0().flex_1().truncate().child(trigger_label))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(9.0))
                            .text_color(t.ink_muted)
                            .child(if open { "▲" } else { "▼" }),
                    ),
            )
            .when(open, |el| {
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
                                        .w(px(280.0))
                                        .max_h(px(280.0))
                                        .overflow_y_scroll()
                                        .p(px(4.0))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.surface_floating)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                            this.active_popover = None;
                                            cx.notify();
                                        }))
                                        .when(models.is_empty(), |pop| {
                                            pop.child(
                                                div()
                                                    .px(px(8.0))
                                                    .py(px(8.0))
                                                    .text_size(px(12.0))
                                                    .text_color(t.ink_muted)
                                                    .child("No models configured in settings."),
                                            )
                                        })
                                        .children(models.into_iter().map(|model| {
                                            let is_selected =
                                                active_id.as_deref() == Some(model.id.as_str());
                                            let model_id = model.id.clone();
                                            div()
                                                .id(SharedString::from(format!(
                                                    "model-option-{}",
                                                    model.id
                                                )))
                                                .h(px(28.0))
                                                .px(px(8.0))
                                                .rounded(px(RADIUS_SM))
                                                .bg(if is_selected {
                                                    t.surface_active
                                                } else {
                                                    t.surface_floating
                                                })
                                                .hover(|s| s.bg(t.surface_hover))
                                                .cursor_pointer()
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(px(8.0))
                                                .text_size(px(12.0))
                                                .text_color(if is_selected {
                                                    t.ink_bright
                                                } else {
                                                    t.ink_primary
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let chosen = model_id.clone();
                                                    this.bridge.update(cx, |b, cx| {
                                                        b.select_model(chosen, cx);
                                                    });
                                                    this.active_popover = None;
                                                    cx.notify();
                                                }))
                                                .child(div().truncate().child(
                                                    if model.display_name.contains('/') {
                                                        model.display_name
                                                    } else if model.id.contains('/') {
                                                        model.id
                                                    } else {
                                                        model.display_name
                                                    },
                                                ))
                                                .when(is_selected, |row| {
                                                    row.child(
                                                        div()
                                                            .text_size(px(11.0))
                                                            .text_color(t.pyrite)
                                                            .child("✓"),
                                                    )
                                                })
                                        })),
                                ),
                        )
                        .priority(10),
                    ),
                )
            })
    }

    fn render_reasoning_picker(&mut self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let t = self.theme(cx);
        let (cap, active_effort) = self.bridge.read_with(cx, |b, _| {
            (b.active_reasoning_capability(), b.active_reasoning_effort())
        });
        if cap.kind == ReasoningKindDto::None {
            return None;
        }
        let options = visible_reasoning_levels(&cap);
        if options.is_empty() {
            return None;
        }

        let open = self.active_popover == Some(ActivePopover::Reasoning);
        let raw_label = active_effort
            .as_deref()
            .and_then(|id| options.iter().find(|o| o.id.eq_ignore_ascii_case(id)))
            .map(|o| o.label.clone())
            .unwrap_or_else(|| "Reasoning".to_string());
        let trigger_label = if self.compact {
            compact_reasoning_label(&raw_label)
        } else {
            format!("Thinking: {raw_label}")
        };

        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        Some(
            div()
                .id("composer-reasoning-picker-root")
                .relative()
                .flex_shrink_0()
                .child(
                    div()
                        .id("composer-reasoning-trigger")
                        .relative()
                        .h(px(26.0))
                        .px(px(if self.compact { 6.0 } else { 8.0 }))
                        .rounded(px(RADIUS_SM))
                        .bg(if open { t.surface_3 } else { t.surface })
                        .border_1()
                        .border_color(if open { t.pyrite } else { t.grid_minor })
                        .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                        .cursor_pointer()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(px(4.0))
                        .text_size(px(11.5))
                        .text_color(t.ink_secondary)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.active_popover =
                                if this.active_popover == Some(ActivePopover::Reasoning) {
                                    None
                                } else {
                                    Some(ActivePopover::Reasoning)
                                };
                            cx.notify();
                        }))
                        .when(cfg!(test), |el| {
                            #[cfg(test)]
                            {
                                el.child(
                                    gpui::canvas(
                                        move |b, _, _| {
                                            bounds_sink.borrow_mut().reasoning = Some(b);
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
                        .child(trigger_label)
                        .child(
                            div()
                                .text_size(px(9.0))
                                .text_color(t.ink_muted)
                                .child(if open { "▲" } else { "▼" }),
                        ),
                )
                .when(open, |el| {
                    el.child(
                        div().absolute().top_0().left_0().child(
                            deferred(
                                anchored()
                                    .anchor(Anchor::BottomLeft)
                                    .offset(point(px(0.0), px(-6.0)))
                                    .snap_to_window_with_margin(px(8.0))
                                    .child(
                                        div()
                                            .id("composer-reasoning-popover")
                                            .w(px(180.0))
                                            .p(px(4.0))
                                            .rounded(px(RADIUS_MD))
                                            .bg(t.surface_floating)
                                            .border_1()
                                            .border_color(t.grid_major)
                                            .flex()
                                            .flex_col()
                                            .gap(px(2.0))
                                            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                                this.active_popover = None;
                                                cx.notify();
                                            }))
                                            .children(options.into_iter().map(|opt| {
                                                let selected =
                                                    active_effort.as_deref().is_some_and(|e| {
                                                        e.eq_ignore_ascii_case(&opt.id)
                                                    });
                                                let opt_id = opt.id.clone();
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "reasoning-opt-{}",
                                                        opt.id
                                                    )))
                                                    .h(px(28.0))
                                                    .px(px(8.0))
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
                                                    .justify_between()
                                                    .text_size(px(12.0))
                                                    .text_color(if selected {
                                                        t.ink_bright
                                                    } else {
                                                        t.ink_primary
                                                    })
                                                    .on_click(cx.listener(move |this, _, _, cx| {
                                                        let chosen = opt_id.clone();
                                                        this.bridge.update(cx, |b, cx| {
                                                            b.set_reasoning_effort(
                                                                Some(chosen),
                                                                cx,
                                                            );
                                                        });
                                                        this.active_popover = None;
                                                        cx.notify();
                                                    }))
                                                    .child(opt.label)
                                                    .when(selected, |row| {
                                                        row.child(
                                                            div()
                                                                .text_size(px(11.0))
                                                                .text_color(t.pyrite)
                                                                .child("✓"),
                                                        )
                                                    })
                                            })),
                                    ),
                            )
                            .priority(10),
                        ),
                    )
                }),
        )
    }

    fn render_context_indicator(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let open = self.active_popover == Some(ActivePopover::Context);
        let (metrics, model_label) = self.bridge.read_with(cx, |b, _| {
            (
                b.active_context_metrics(),
                b.active_model()
                    .map(|m| m.display_name)
                    .or_else(|| b.effective_model_id()),
            )
        });
        let tone_color = match metrics.tone {
            ContextTone::Neutral => t.ink_secondary,
            ContextTone::Warn => t.warn,
            ContextTone::Danger => t.err,
        };
        let fill_pct =
            ((metrics.used_tokens as f32) / (metrics.context_window.max(1) as f32)).clamp(0.0, 1.0);
        let can_compact = metrics.can_compact;

        let indicator_color = if metrics.tone == ContextTone::Neutral {
            t.pyrite
        } else {
            tone_color
        };

        #[cfg(test)]
        let bounds_sink = self.last_footer_bounds.clone();

        div()
            .id("composer-context-root")
            .relative()
            .h(px(26.0))
            .flex_shrink_0()
            .child(
                div()
                    .id("composer-context-trigger")
                    .relative()
                    .h(px(26.0))
                    .px(px(if self.compact { 6.0 } else { 7.0 }))
                    .rounded(px(RADIUS_SM))
                    .bg(if open { t.surface_3 } else { t.surface })
                    .border_1()
                    .border_color(if open { t.pyrite } else { t.grid_minor })
                    .hover(|s| s.bg(t.surface_hover).border_color(t.grid_major))
                    .cursor_pointer()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(5.0))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.active_popover = if this.active_popover == Some(ActivePopover::Context)
                        {
                            None
                        } else {
                            Some(ActivePopover::Context)
                        };
                        cx.notify();
                    }))
                    .when(cfg!(test), |el| {
                        #[cfg(test)]
                        {
                            el.child(
                                gpui::canvas(
                                    move |b, _, _| {
                                        bounds_sink.borrow_mut().context = Some(b);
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
                    // Compact 12px mineral ring gauge (exact radius to avoid subpixel pill sliver)
                    .child(
                        div()
                            .w(px(12.0))
                            .h(px(12.0))
                            .rounded(px(6.0))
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
                                        .rounded(px(core_sz * 0.5))
                                        .bg(indicator_color),
                                )
                            }),
                    )
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .text_size(px(11.0))
                            .text_color(tone_color)
                            .child(format!("{}%", metrics.percent_rounded)),
                    ),
            )
            .when(open, |el| {
                el.child(
                    div().absolute().top_0().right_0().child(
                        deferred(
                            anchored()
                                .anchor(Anchor::BottomRight)
                                .offset(point(px(0.0), px(-6.0)))
                                .snap_to_window_with_margin(px(8.0))
                                .child(
                                    div()
                                        .id("composer-context-popover")
                                        .w(px(296.0))
                                        .p(px(12.0))
                                        .rounded(px(RADIUS_MD))
                                        .bg(t.surface_floating)
                                        .border_1()
                                        .border_color(t.grid_major)
                                        .flex()
                                        .flex_col()
                                        .gap(px(10.0))
                                        .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                                            this.active_popover = None;
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.0))
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .justify_between()
                                                        .child(
                                                            div()
                                                                .text_size(px(12.0))
                                                                .font_weight(FontWeight::SEMIBOLD)
                                                                .text_color(t.ink_bright)
                                                                .child("Context Window"),
                                                        )
                                                        .child(
                                                            div()
                                                                .font_family(FONT_MONO)
                                                                .font_features(tabular_nums())
                                                                .text_size(px(11.5))
                                                                .text_color(tone_color)
                                                                .child(
                                                                    metrics.header_summary.clone(),
                                                                ),
                                                        ),
                                                )
                                                .when_some(model_label, |hdr, label| {
                                                    hdr.child(
                                                        div()
                                                            .truncate()
                                                            .text_size(px(11.0))
                                                            .text_color(t.ink_muted)
                                                            .child(label),
                                                    )
                                                }),
                                        )
                                        // Segmented usage bar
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
                                                .child(div().h_full().w(px(270.0 * fill_pct)).bg(
                                                    if metrics.tone == ContextTone::Neutral {
                                                        t.pyrite
                                                    } else {
                                                        tone_color
                                                    },
                                                )),
                                        )
                                        // Breakdown rows
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(4.0))
                                                .child(self.breakdown_row(
                                                    "System & tools",
                                                    format_compact_tokens(metrics.system_tokens),
                                                    t.info,
                                                    cx,
                                                ))
                                                .child(self.breakdown_row(
                                                    "Messages",
                                                    format_compact_tokens(metrics.messages_tokens),
                                                    t.pyrite,
                                                    cx,
                                                ))
                                                .child(self.breakdown_row(
                                                    "Attachments",
                                                    format_compact_tokens(
                                                        metrics.attachments_tokens,
                                                    ),
                                                    t.ok,
                                                    cx,
                                                ))
                                                .child(self.breakdown_row(
                                                    "Auto-compact buffer",
                                                    format_compact_tokens(
                                                        metrics.auto_compact_buffer_tokens,
                                                    ),
                                                    t.warn,
                                                    cx,
                                                ))
                                                .child(self.breakdown_row(
                                                    "Free space",
                                                    format_compact_tokens(
                                                        metrics.free_space_tokens,
                                                    ),
                                                    t.grid_intersect,
                                                    cx,
                                                ))
                                                .when(metrics.subagent_count > 0, |rows| {
                                                    rows.child(
                                                    div()
                                                        .mt(px(4.0))
                                                        .pt(px(6.0))
                                                        .border_t_1()
                                                        .border_color(t.grid_minor)
                                                        .flex()
                                                        .flex_col()
                                                        .gap(px(4.0))
                                                        .child(self.breakdown_row(
                                                            "Main thread",
                                                            format_compact_tokens(
                                                                metrics.main_thread_tokens,
                                                            ),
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
                                                .pt(px(6.0))
                                                .border_t_1()
                                                .border_color(t.grid_minor)
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .child(
                                                    div()
                                                        .font_features(tabular_nums())
                                                        .text_size(px(11.0))
                                                        .text_color(t.ink_muted)
                                                        .child(format!(
                                                            "Auto-compacts at {}%",
                                                            metrics.threshold_pct
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .id("context-compact-btn")
                                                        .h(px(26.0))
                                                        .px(px(10.0))
                                                        .rounded(px(RADIUS_SM))
                                                        .bg(if can_compact {
                                                            t.surface_3
                                                        } else {
                                                            t.surface
                                                        })
                                                        .border_1()
                                                        .border_color(if can_compact {
                                                            t.grid_major
                                                        } else {
                                                            t.grid_minor
                                                        })
                                                        .when(can_compact, |btn| {
                                                            btn.hover(|s| s.bg(t.surface_hover))
                                                            .cursor_pointer()
                                                            .on_click(cx.listener(
                                                                |this, _, _, cx| {
                                                                    this.bridge.update(cx, |b, cx| {
                                                                    b.compact_active_context(cx);
                                                                });
                                                                    this.active_popover = None;
                                                                    cx.notify();
                                                                },
                                                            ))
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .text_size(px(11.5))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(if can_compact {
                                                            t.ink_bright
                                                        } else {
                                                            t.ink_disabled
                                                        })
                                                        .child("Compact context"),
                                                ),
                                        ),
                                ),
                        )
                        .priority(10),
                    ),
                )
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
            .text_size(px(11.5))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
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
}

impl Render for ComposerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme(cx);
        let is_focused = self.focus_handle.is_focused(window);
        let (is_running, has_text, vision_supported, work_mode, steering_notes) =
            self.bridge.read_with(cx, |b, _| {
                (
                    b.is_active_turn_running(),
                    !self.content.trim().is_empty(),
                    b.active_model_supports_vision(),
                    b.work_mode,
                    b.active_steering_notes().to_vec(),
                )
            });
        let grounding_strip = self.render_workspace_grounding_strip(t, cx);
        let has_images = !self.pending_images.is_empty();
        let vision_blocked = has_images && !vision_supported;
        let can_send = (has_text || has_images) && !vision_blocked;
        let dynamic_placeholder: SharedString = if is_running {
            "Send a steering note while running… (Esc stops)".into()
        } else if work_mode == ComposerWorkMode::Plan {
            if self.compact {
                "Describe goal to plan… (Shift+Tab Build)".into()
            } else {
                "Describe what to plan… read-only exploration (Shift+Tab for Build)".into()
            }
        } else {
            self.placeholder.clone()
        };
        let reasoning_picker = self.render_reasoning_picker(cx);
        let model_picker = self.render_model_picker(cx);
        let context_indicator = self.render_context_indicator(cx);
        let permission_mode_picker = self.render_permission_mode_picker(t, cx);
        let mention_popover = self.render_mention_popover(t, cx);
        let slash_popover = self.render_slash_popover(t, cx);
        let pending_image_tray = self.render_pending_image_tray(t, cx);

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
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .bg(t.ground)
            .px(px(outer_px))
            .pb(px(outer_pb))
            .pt(px(8.0))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.0))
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
                        this.attach_image_paths(paths.0.to_vec(), cx);
                    }))
                    .p(px(card_pad))
                    .flex()
                    .flex_col()
                    .child(grounding_strip)
                    .gap(px(8.0))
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
                            .gap(px(6.0))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .id("composer-work-mode-pill")
                                            .h(px(20.0))
                                            .px(px(6.0))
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
                                            .gap(px(4.0))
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
                                                10.0,
                                                if work_mode == ComposerWorkMode::Plan {
                                                    t.pyrite
                                                } else {
                                                    t.ink_muted
                                                },
                                            ))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(10.0))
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
                                                .text_size(px(9.5))
                                                .text_color(t.ink_disabled)
                                                .child(if work_mode == ComposerWorkMode::Plan {
                                                    "read-only · Shift+Tab"
                                                } else {
                                                    "Shift+Tab plan"
                                                }),
                                        )
                                    }),
                            )
                            .when(is_running, |strip| {
                                strip.child(
                                    div()
                                        .font_family(FONT_MONO)
                                        .text_size(px(9.5))
                                        .text_color(t.pyrite)
                                        .child("Enter to steer · Esc stop"),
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
                                .gap(px(5.0))
                                .children(steering_notes.into_iter().enumerate().map(
                                    |(idx, note)| {
                                        let note_id = note.id.clone();
                                        div()
                                            .id(("steering-chip", idx))
                                            .max_w_full()
                                            .h(px(22.0))
                                            .pl(px(7.0))
                                            .pr(px(4.0))
                                            .rounded(px(RADIUS_2))
                                            .bg(t.tint_accent)
                                            .border_1()
                                            .border_color(t.pyrite.alpha(0.55))
                                            .flex()
                                            .items_center()
                                            .gap(px(5.0))
                                            .child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(9.5))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(t.pyrite)
                                                    .child("QUEUED"),
                                            )
                                            .child(
                                                div()
                                                    .max_w(px(260.0))
                                                    .truncate()
                                                    .text_size(px(11.0))
                                                    .text_color(t.ink_primary)
                                                    .child(note.text),
                                            )
                                            .child(
                                                div()
                                                    .id(("steering-chip-cancel", idx))
                                                    .w(px(16.0))
                                                    .h(px(16.0))
                                                    .rounded(px(RADIUS_1))
                                                    .hover(|s| s.bg(t.surface_hover))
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
                                                        9.5,
                                                        t.ink_secondary,
                                                    )),
                                            )
                                    },
                                )),
                        )
                    })
                    // Multi-line input trough (auto-grow 44px..=180px, wheel-scrollable, clipped)
                    .child(
                        div()
                            .id("composer-input-area")
                            .relative()
                            .key_context("Composer")
                            .track_focus(&self.focus_handle)
                            .cursor(CursorStyle::IBeam)
                            .on_action(cx.listener(Self::send_prompt))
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
                            .px(px(8.0))
                            .py(px(6.0))
                            .rounded(px(RADIUS_SM))
                            .bg(t.well)
                            .border_1()
                            .border_color(t.grid_minor)
                            .text_size(px(13.5))
                            .line_height(px(20.0))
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
                            .h(px(30.0))
                            .flex()
                            .flex_row()
                            .flex_nowrap()
                            .items_center()
                            .justify_between()
                            .gap(px(6.0))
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
                                    .flex_nowrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .child(model_picker)
                                    .when_some(reasoning_picker, |row, picker| row.child(picker))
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
                                    .hover(|s| s.bg(t.surface_hover))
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
                                        14.0,
                                        if has_images {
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
                                        .gap(px(4.0))
                                        .when(has_text, |grp| {
                                            grp.child(
                                                div()
                                                    .id("composer-steer-btn")
                                                    .w(px(28.0))
                                                    .h(px(28.0))
                                                    .flex_shrink_0()
                                                    .rounded(px(RADIUS_SM))
                                                    .bg(t.pyrite)
                                                    .border_1()
                                                    .border_color(t.pyrite)
                                                    .hover(|s| s.opacity(0.92))
                                                    .cursor_pointer()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .on_click(cx.listener(|this, _, window, cx| {
                                                        this.submit_current_prompt(window, cx);
                                                    }))
                                                    .child(icon(
                                                        StudioIcon::Send,
                                                        12.5,
                                                        t.pyrite_ink,
                                                    )),
                                            )
                                        })
                                        .child(
                                            div()
                                                .id("composer-stop-btn")
                                                .relative()
                                                .w(px(28.0))
                                                .h(px(28.0))
                                                .flex_shrink_0()
                                                .rounded(px(RADIUS_SM))
                                                .bg(t.err_well)
                                                .border_1()
                                                .border_color(t.err)
                                                .hover(|s| s.opacity(0.9))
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
                                                .child(icon(StudioIcon::Stop, 12.0, t.err)),
                                        ),
                                )
                            })
                            .when(!is_running, |row| {
                                row.child(
                                    div()
                                        .id("composer-send-btn")
                                        .relative()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .flex_shrink_0()
                                        .rounded(px(RADIUS_SM))
                                        .bg(if can_send { t.pyrite } else { t.surface_3 })
                                        .border_1()
                                        .border_color(if can_send {
                                            t.pyrite
                                        } else {
                                            t.grid_minor
                                        })
                                        .when(can_send, |btn| {
                                            btn.hover(|s| s.opacity(0.92)).cursor_pointer()
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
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
                                            12.5,
                                            if can_send {
                                                t.pyrite_ink
                                            } else {
                                                t.ink_disabled
                                            },
                                        )),
                                )
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    |_, cx| {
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
        let reasoning = captured.reasoning.expect("reasoning bounds");
        let context = captured.context.expect("context bounds");
        let attach = captured.attach.expect("attach image bounds");
        let send = captured.send.expect("send bounds");

        // All controls must sit cleanly inside the 360px row with zero horizontal collision.
        assert!(
            f32::from(model.right()) <= f32::from(reasoning.left()) + 0.5,
            "model {:?} overlapped reasoning {:?}",
            model,
            reasoning
        );
        assert!(
            f32::from(reasoning.right()) <= f32::from(context.left()) + 0.5,
            "reasoning {:?} overlapped context {:?}",
            reasoning,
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
                    |_, cx| {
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

        // Open untrusted folder -> trust banner shows, AutoEdit & FullAccess are blocked.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws.to_string_lossy().into_owned(), cx);
                assert!(b.should_show_trust_banner());
                assert!(!b.is_active_workspace_trusted());
                assert!(!b.set_permission_mode(AgentModeDto::AutoEdit, cx));
                assert!(!b.set_permission_mode(AgentModeDto::FullAccess, cx));
                assert_eq!(b.permission_mode, AgentModeDto::AskBeforeChanges);
                assert!(b.set_permission_mode(AgentModeDto::ReadOnly, cx));
                assert_eq!(b.permission_mode, AgentModeDto::ReadOnly);
            });
        });

        // Trust workspace -> banner disappears and Accept Edits / Turbo unlock live.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.trust_active_workspace(cx);
                assert!(!b.should_show_trust_banner());
                assert!(b.is_active_workspace_trusted());
                assert!(b.set_permission_mode(AgentModeDto::AutoEdit, cx));
                assert_eq!(
                    b.runtime().effective_permission_mode(),
                    AgentModeDto::AutoEdit
                );
                assert!(b.set_permission_mode(AgentModeDto::FullAccess, cx));
                assert_eq!(
                    b.runtime().effective_permission_mode(),
                    AgentModeDto::FullAccess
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
                    |_, cx| {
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
}
