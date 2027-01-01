use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    point, px, quad, size, App, BorderStyle, Bounds, Corners, CursorStyle, DispatchPhase, Edges,
    Element, ElementId, Font, FontStyle, FontWeight, GlobalElementId, Hitbox, HitboxBehavior, Hsla,
    InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseUpEvent, Pixels, Point,
    SharedString, StyledText, TextRun, Window,
};

use crate::theme::{FONT_UI, RADIUS_2};

use super::spans::{
    apply_selection_highlight, apply_tail_alpha_fade, clamp_fade_spans_utf8,
    clamp_to_char_boundary, point_distance_px, CodePillStyle, TailFadeContext,
    SELECTION_DRAG_THRESHOLD_PX,
};
use super::OpenFileChipCallback;

/// Geometry and layout handle for one rendered selectable text segment.
#[derive(Clone)]
pub struct SelectableBlockGeometry {
    pub item_ix: usize,
    pub base_offset: usize,
    pub text: SharedString,
    pub bounds: Bounds<Pixels>,
    pub layout: gpui::TextLayout,
}

/// Shared per-frame registry of visible selectable text layouts captured during `prepaint`.
#[derive(Clone, Default)]
pub struct SelectableBlockRegistry {
    inner: Rc<RefCell<Vec<SelectableBlockGeometry>>>,
}

impl SelectableBlockRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        self.inner.borrow_mut().clear();
    }

    pub fn upsert(&self, geo: SelectableBlockGeometry) {
        let mut list = self.inner.borrow_mut();
        if let Some(existing) = list
            .iter_mut()
            .find(|g| g.item_ix == geo.item_ix && g.base_offset == geo.base_offset)
        {
            *existing = geo;
        } else {
            list.push(geo);
        }
    }

    pub fn borrow(&self) -> std::cell::Ref<'_, Vec<SelectableBlockGeometry>> {
        self.inner.borrow()
    }

    #[cfg(test)]
    pub fn snapshot(&self) -> Vec<SelectableBlockGeometry> {
        self.inner.borrow().clone()
    }
}

/// Per-item selection context threaded through Markdown and transcript text rendering.
#[derive(Clone)]
pub struct SelectionContext {
    pub item_ix: usize,
    pub selected_range: Option<Range<usize>>,
    pub selection_bg: Hsla,
    pub registry: SelectableBlockRegistry,
    pub is_dragging: Rc<Cell<bool>>,
    byte_cursor: Rc<Cell<usize>>,
}

impl SelectionContext {
    pub fn new(
        item_ix: usize,
        selected_range: Option<Range<usize>>,
        selection_bg: Hsla,
        registry: SelectableBlockRegistry,
        is_dragging: Rc<Cell<bool>>,
    ) -> Self {
        Self {
            item_ix,
            selected_range,
            selection_bg,
            registry,
            is_dragging,
            byte_cursor: Rc::new(Cell::new(0)),
        }
    }

    /// Reserve a contiguous slice inside this item's virtual byte space.
    /// Adjacent segments are separated by 1 byte (`\n`).
    pub fn next_base_offset(&self, text_len: usize) -> usize {
        let base = self.byte_cursor.get();
        self.byte_cursor.set(base + text_len + 1);
        base
    }

    /// Intersect this item's active selection range with a segment's `[base, base + len)` range.
    pub fn local_range(&self, base_offset: usize, text_len: usize) -> Option<Range<usize>> {
        let sel = self.selected_range.as_ref()?;
        let seg_end = base_offset + text_len;
        let start = sel.start.max(base_offset);
        let end = sel.end.min(seg_end);
        (start < end).then(|| (start - base_offset)..(end - base_offset))
    }
}

type PendingChipClick = Rc<Cell<Option<(usize, Point<Pixels>)>>>;

#[derive(Default)]
struct SelectableClickState {
    mouse_down: PendingChipClick,
}

/// Lightweight selectable wrapper around `StyledText` that:
/// - Sets `CursorStyle::IBeam` over readable text (and `CursorStyle::PointingHand` over clickable file chips)
/// - Captures `TextLayout` + window `Bounds<Pixels>` during `prepaint` for native hit-testing
/// - Distinguishes stationary clicks (`<= 3px`) from drag selections (`> 3px`) on clickable file chips
pub struct SelectableText {
    element_id: ElementId,
    raw_text: SharedString,
    text: StyledText,
    selection_meta: Option<(usize, usize, SelectableBlockRegistry)>,
    is_dragging: Option<Rc<Cell<bool>>>,
    code_pills: Vec<CodePillStyle>,
    clickable_ranges: Vec<Range<usize>>,
    clickable_paths: Arc<Vec<String>>,
    on_open_file: Option<OpenFileChipCallback>,
}

impl SelectableText {
    /// Build a selectable text element from pre-computed `StyledText` runs and optional selection context.
    pub fn styled(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        selection: Option<&SelectionContext>,
    ) -> Self {
        Self::styled_faded_with_pills(id, text, runs, Vec::new(), selection, None, None)
    }

    /// Build a selectable text element applying optional per-run streaming tail alpha fades
    /// before overlaying selection highlights (zero extra allocation when `tail_fade` is `None`).
    pub fn styled_faded(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        selection: Option<&SelectionContext>,
        tail_fade: Option<&TailFadeContext<'_>>,
        fallback_color: gpui::Rgba,
    ) -> Self {
        Self::styled_faded_with_pills(
            id,
            text,
            runs,
            Vec::new(),
            selection,
            tail_fade,
            Some(fallback_color),
        )
    }

    /// Build a selectable text element with rounded matte inline-code pill quads,
    /// UTF-8-safe streaming tail alpha fades, and selection highlight overlay.
    #[allow(clippy::too_many_arguments)]
    pub fn styled_faded_with_pills(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        runs: Vec<TextRun>,
        mut code_pills: Vec<CodePillStyle>,
        selection: Option<&SelectionContext>,
        tail_fade: Option<&TailFadeContext<'_>>,
        fallback_color: Option<gpui::Rgba>,
    ) -> Self {
        let raw_text: SharedString = text.into();
        let faded_runs = if let Some(ctx) = tail_fade {
            let local = clamp_fade_spans_utf8(&raw_text, &ctx.next_segment_spans(raw_text.len()));
            if local.is_empty() {
                runs
            } else {
                for pill in &mut code_pills {
                    if let Some((_, alpha)) = local
                        .iter()
                        .rev()
                        .find(|(r, _)| r.start <= pill.range.start && r.end > pill.range.start)
                    {
                        let a = alpha.clamp(0.0, 1.0);
                        if a < 0.999 {
                            pill.bg.a *= a;
                            pill.border.a *= a;
                        }
                    }
                }
                apply_tail_alpha_fade(&runs, raw_text.len(), &local)
            }
        } else {
            runs
        };
        let (final_runs, selection_meta, is_dragging) = if let Some(ctx) = selection {
            let base = ctx.next_base_offset(raw_text.len());
            let local = ctx.local_range(base, raw_text.len()).and_then(|r| {
                let s = clamp_to_char_boundary(&raw_text, r.start);
                let e = clamp_to_char_boundary(&raw_text, r.end);
                (s < e).then_some(s..e)
            });
            let highlighted =
                apply_selection_highlight(&faded_runs, raw_text.len(), local, ctx.selection_bg);
            (
                highlighted,
                Some((ctx.item_ix, base, ctx.registry.clone())),
                Some(ctx.is_dragging.clone()),
            )
        } else {
            (faded_runs, None, None)
        };
        // Defensive guarantee against `gpui::StyledText::with_runs` panicking if any
        // external run producer ever mismatches `raw_text.len()`.
        let safe_runs = {
            let mut valid = true;
            let mut rem = raw_text.as_ref();
            for run in &final_runs {
                if let Some(next) = rem.get(run.len..) {
                    rem = next;
                } else {
                    valid = false;
                    break;
                }
            }
            if valid && rem.is_empty() {
                final_runs
            } else if raw_text.is_empty() {
                Vec::new()
            } else {
                let fallback = final_runs.first().cloned().unwrap_or_else(|| TextRun {
                    len: raw_text.len(),
                    font: Font {
                        family: FONT_UI.into(),
                        ..Default::default()
                    },
                    color: fallback_color.unwrap_or_default().into(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                vec![TextRun {
                    len: raw_text.len(),
                    ..fallback
                }]
            }
        };
        Self {
            element_id: id.into(),
            text: StyledText::new(raw_text.clone()).with_runs(safe_runs),
            raw_text,
            selection_meta,
            is_dragging,
            code_pills,
            clickable_ranges: Vec::new(),
            clickable_paths: Arc::new(Vec::new()),
            on_open_file: None,
        }
    }

    /// Build a selectable plain-text element inheriting parent `text_size` / `line_height`.
    pub fn plain(
        id: impl Into<ElementId>,
        text: impl Into<SharedString>,
        font_family: &'static str,
        weight: FontWeight,
        color: gpui::Rgba,
        selection: Option<&SelectionContext>,
    ) -> Self {
        let raw_text: SharedString = text.into();
        let runs = if raw_text.is_empty() {
            Vec::new()
        } else {
            vec![TextRun {
                len: raw_text.len(),
                font: Font {
                    family: font_family.into(),
                    weight,
                    style: FontStyle::Normal,
                    ..Default::default()
                },
                color: color.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }]
        };
        Self::styled(id, raw_text, runs, selection)
    }

    /// Attach clickable file-chip ranges that preserve `PointingHand` hover cursor and only
    /// fire on stationary single clicks (`<= 3px` travel).
    pub fn with_clickable_ranges(
        mut self,
        ranges: Vec<Range<usize>>,
        paths: Arc<Vec<String>>,
        opener: OpenFileChipCallback,
    ) -> Self {
        self.clickable_ranges = ranges;
        self.clickable_paths = paths;
        self.on_open_file = Some(opener);
        self
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.element_id.clone())
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        self.text.request_layout(None, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        _id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Hitbox {
        self.text
            .prepaint(None, inspector_id, bounds, state, window, cx);
        if let Some((item_ix, base_offset, ref registry)) = self.selection_meta {
            registry.upsert(SelectableBlockGeometry {
                item_ix,
                base_offset,
                text: self.raw_text.clone(),
                bounds,
                layout: self.text.layout().clone(),
            });
        }
        window.insert_hitbox(bounds, HitboxBehavior::Normal)
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut Self::RequestLayoutState,
        hitbox: &mut Hitbox,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text_layout = self.text.layout().clone();
        let dragging_now = self.is_dragging.as_ref().is_some_and(|d| d.get());
        let hovering_chip = !dragging_now
            && !self.clickable_ranges.is_empty()
            && text_layout
                .index_for_position(window.mouse_position())
                .is_ok_and(|ix| self.clickable_ranges.iter().any(|r| r.contains(&ix)));
        window.set_cursor_style(
            if hovering_chip {
                CursorStyle::PointingHand
            } else {
                CursorStyle::IBeam
            },
            hitbox,
        );

        if !self.clickable_ranges.is_empty() {
            if let (Some(opener), Some(gid)) = (self.on_open_file.take(), global_id) {
                let clickable_ranges = std::mem::take(&mut self.clickable_ranges);
                let paths = Arc::clone(&self.clickable_paths);
                window.with_element_state::<SelectableClickState, _>(gid, |state, window| {
                    let state = state.unwrap_or_default();
                    let mouse_down = state.mouse_down.clone();

                    let down_hitbox = hitbox.clone();
                    let down_layout = text_layout.clone();
                    let down_ranges = clickable_ranges.clone();
                    let down_slot = mouse_down.clone();
                    window.on_mouse_event(move |event: &MouseDownEvent, phase, window, _| {
                        if phase == DispatchPhase::Bubble
                            && event.button == MouseButton::Left
                            && down_hitbox.is_hovered(window)
                        {
                            let hit_chip = if event.click_count == 1 {
                                down_layout
                                    .index_for_position(event.position)
                                    .ok()
                                    .filter(|idx| down_ranges.iter().any(|r| r.contains(idx)))
                            } else {
                                None
                            };
                            if let Some(idx) = hit_chip {
                                down_slot.set(Some((idx, event.position)));
                            } else {
                                down_slot.set(None);
                            }
                        }
                    });

                    let up_hitbox = hitbox.clone();
                    let up_layout = text_layout.clone();
                    window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                        if phase == DispatchPhase::Bubble && event.button == MouseButton::Left {
                            if let Some((down_idx, down_pos)) = mouse_down.take() {
                                if up_hitbox.is_hovered(window)
                                    && point_distance_px(down_pos, event.position)
                                        <= SELECTION_DRAG_THRESHOLD_PX
                                {
                                    if let Ok(up_idx) = up_layout.index_for_position(event.position)
                                    {
                                        for (range_ix, range) in clickable_ranges.iter().enumerate()
                                        {
                                            if range.contains(&down_idx) && range.contains(&up_idx)
                                            {
                                                if let Some(path) = paths.get(range_ix) {
                                                    if crate::ui::context_menu::is_safe_http_url(
                                                        path,
                                                    ) {
                                                        crate::ui::context_menu::open_url_externally(
                                                            path,
                                                        );
                                                    } else {
                                                        opener(path.clone(), window, cx);
                                                    }
                                                }
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    });

                    ((), state)
                });
            }
        }

        if !self.code_pills.is_empty() {
            let lh = text_layout.line_height();
            let inset_y = px(2.0);
            let pill_h = (lh - inset_y * 2.0).max(px(12.0));
            let radii = Corners::all(px(RADIUS_2));
            let border_w = Edges::all(px(1.0));
            for pill in &self.code_pills {
                let start = clamp_to_char_boundary(&self.raw_text, pill.range.start);
                let end = clamp_to_char_boundary(&self.raw_text, pill.range.end);
                if start >= end {
                    continue;
                }
                let (Some(p_start), Some(p_end)) = (
                    text_layout.position_for_index(start),
                    text_layout.position_for_index(end),
                ) else {
                    continue;
                };
                let pill_border_w = if pill.border.a > 0.001 {
                    border_w
                } else {
                    Edges::all(px(0.0))
                };
                if (f32::from(p_end.y) - f32::from(p_start.y)).abs() <= 1.0 {
                    let w = (p_end.x - p_start.x).max(px(0.0));
                    if w > px(0.5) {
                        window.paint_quad(quad(
                            Bounds::new(point(p_start.x, p_start.y + inset_y), size(w, pill_h)),
                            radii,
                            pill.bg,
                            pill_border_w,
                            pill.border,
                            BorderStyle::Solid,
                        ));
                    }
                } else {
                    // Wrapped multi-line inline code span: paint clean horizontal pill slices per line.
                    let mut y = p_start.y;
                    let step_y = lh.max(px(12.0));
                    let max_y = p_end.y + px(0.5);
                    let mut first_line = true;
                    while y <= max_y {
                        let is_last_line = (f32::from(p_end.y) - f32::from(y)).abs() <= 1.0;
                        let seg_left = if first_line { p_start.x } else { bounds.left() };
                        let seg_right = if is_last_line {
                            p_end.x
                        } else {
                            bounds.right()
                        };
                        let w = (seg_right - seg_left).max(px(0.0));
                        if w > px(0.5) {
                            window.paint_quad(quad(
                                Bounds::new(point(seg_left, y + inset_y), size(w, pill_h)),
                                radii,
                                pill.bg,
                                pill_border_w,
                                pill.border,
                                BorderStyle::Solid,
                            ));
                        }
                        if is_last_line {
                            break;
                        }
                        first_line = false;
                        y += step_y;
                    }
                }
            }
        }

        self.text
            .paint(None, inspector_id, bounds, &mut (), &mut (), window, cx);
    }
}
