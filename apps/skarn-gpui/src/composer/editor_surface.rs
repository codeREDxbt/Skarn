use super::*;

const COMPOSER_MAX_SHAPED_PARAGRAPHS: usize = 2000;
const COMPOSER_UNDO_LIMIT: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ComposerUndoEntry {
    pub(super) content: String,
    pub(super) selected_range: Range<usize>,
    pub(super) selection_reversed: bool,
}

pub(super) struct ShapedParagraph {
    byte_range: Range<usize>,
    line: WrappedLine,
    top_offset: Pixels,
    height: Pixels,
}

impl ComposerView {
    pub(super) fn push_undo(&mut self, entry: ComposerUndoEntry) {
        if self.undo_stack.last() == Some(&entry) {
            return;
        }
        if self.undo_stack.len() >= COMPOSER_UNDO_LIMIT {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(entry);
    }

    pub(super) fn snapshot_for_undo(&self) -> ComposerUndoEntry {
        ComposerUndoEntry {
            content: self.content.to_string(),
            selected_range: self.selected_range.clone(),
            selection_reversed: self.selection_reversed,
        }
    }

    pub(super) fn undo(&mut self, _: &Undo, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn cursor_offset(&self) -> usize {
        if self.selection_reversed {
            self.selected_range.start
        } else {
            self.selected_range.end
        }
    }

    pub(super) fn move_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
        let clamped = offset.min(self.content.len());
        self.selected_range = clamped..clamped;
        self.selection_reversed = false;
        self.scroll_to_caret = true;
        window.notify_text_selection_changed(&self.focus_handle);
        cx.notify();
    }

    pub(super) fn select_to(&mut self, offset: usize, window: &Window, cx: &mut Context<Self>) {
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

    pub(super) fn previous_boundary(&self, offset: usize) -> usize {
        self.content
            .grapheme_indices(true)
            .rev()
            .find_map(|(idx, _)| (idx < offset).then_some(idx))
            .unwrap_or(0)
    }

    pub(super) fn next_boundary(&self, offset: usize) -> usize {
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

    pub(super) fn position_for_byte(&self, byte_index: usize) -> Option<Point<Pixels>> {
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

    pub(super) fn index_for_mouse_position(&self, position: Point<Pixels>) -> usize {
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

pub(super) struct ComposerTextElement {
    pub(super) composer: Entity<ComposerView>,
    pub(super) placeholder: SharedString,
}

pub(super) struct ComposerPrepaint {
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
