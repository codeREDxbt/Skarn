//! Layout, shaping, painting, and view rendering for [`StudioTextInput`].

use gpui::{
    div, fill, point, prelude::*, px, relative, size, App, Bounds, Context, CursorStyle, Element,
    ElementId, ElementInputHandler, Entity, GlobalElementId, LayoutId, MouseButton, PaintQuad,
    Pixels, Render, Style, TextAlign, TextRun, UnderlineStyle, Window, WrappedLine,
};

use crate::theme::{
    lh_ui, CONTROL_H_LG, CONTROL_H_SM, FONT_MONO, RADIUS_2, RADIUS_SM, SPACE_2, TYPE_COMPACT,
    TYPE_UI,
};

use super::text_input::StudioTextInput;

struct SingleLineTextElement {
    input: Entity<StudioTextInput>,
}

struct SingleLinePrepaint {
    line: WrappedLine,
    cursor: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    line_height: Pixels,
    scroll_x: Pixels,
    show_placeholder: bool,
}

impl Element for SingleLineTextElement {
    type RequestLayoutState = ();
    type PrepaintState = SingleLinePrepaint;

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
        let mut style = Style::default();
        style.size.width = relative(1.0).into();
        style.size.height = line_height.into();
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
        let state = self.input.read(cx);
        let theme = state.theme;
        let show_placeholder = state.value.is_empty();
        let text_style = window.text_style();
        let line_height = window.line_height();
        let font_size = text_style.font_size.to_pixels(window.rem_size());
        let display = if show_placeholder {
            state.placeholder.to_string()
        } else {
            state.display_text()
        };
        let fg = if show_placeholder {
            theme.ink_disabled
        } else {
            theme.ink_bright
        };
        let len = display.len();
        let run = TextRun {
            len,
            font: text_style.font(),
            color: fg.into(),
            background_color: None,
            underline: (!show_placeholder)
                .then(|| {
                    state.marked_range.as_ref().map(|_| UnderlineStyle {
                        color: Some(theme.pyrite.into()),
                        thickness: px(1.0),
                        wavy: false,
                    })
                })
                .flatten(),
            strikethrough: None,
        };
        let runs = if len > 0 { vec![run] } else { Vec::new() };
        // Single-line input: shape without wrapping (`None`) and clip/scroll horizontally
        // to keep the caret visible inside the inner padding.
        let shaped = window
            .text_system()
            .shape_text(display.into(), font_size, &runs, None, None)
            .unwrap_or_default();
        let line = shaped.into_iter().next().unwrap_or_default();

        let visible_w = (bounds.size.width - px(2.0)).max(px(1.0));
        let total_w = line.size(line_height).width;
        let max_scroll_x = (total_w - visible_w).max(px(0.0));
        let mut scroll_x = if show_placeholder {
            px(0.0)
        } else {
            state.scroll_x.clamp(px(0.0), max_scroll_x)
        };
        if !show_placeholder {
            let caret_disp = state.byte_to_display_offset(state.cursor_offset());
            let caret_x = line
                .position_for_index(caret_disp, line_height)
                .map(|p| p.x)
                .unwrap_or(px(0.0));
            let caret_margin = px(4.0).min(visible_w * 0.25);
            if caret_x < scroll_x {
                scroll_x = (caret_x - caret_margin).max(px(0.0));
            } else if caret_x > scroll_x + visible_w - caret_margin {
                scroll_x = (caret_x - visible_w + caret_margin).clamp(px(0.0), max_scroll_x);
            }
        }

        let is_focused = state.focus_handle.is_focused(window);
        let mut selection = None;
        let mut cursor = None;

        if !show_placeholder && !state.selected_range.is_empty() {
            let s = state.byte_to_display_offset(state.selected_range.start);
            let e = state.byte_to_display_offset(state.selected_range.end);
            if let (Some(p1), Some(p2)) = (
                line.position_for_index(s, line_height),
                line.position_for_index(e, line_height),
            ) {
                let x1 = (bounds.left() + p1.x - scroll_x).clamp(bounds.left(), bounds.right());
                let x2 = (bounds.left() + p2.x - scroll_x).clamp(bounds.left(), bounds.right());
                if x2 > x1 {
                    selection = Some(fill(
                        Bounds::from_corners(
                            point(x1, bounds.top()),
                            point(x2, bounds.top() + line_height),
                        ),
                        theme.tint_accent_strong,
                    ));
                }
            }
        } else if is_focused {
            let x = if show_placeholder {
                px(0.0)
            } else {
                let c = state.byte_to_display_offset(state.cursor_offset());
                line.position_for_index(c, line_height)
                    .map(|p| p.x)
                    .unwrap_or(px(0.0))
            };
            let cx_pos = (bounds.left() + x - scroll_x)
                .clamp(bounds.left(), (bounds.right() - px(1.5)).max(bounds.left()));
            cursor = Some(fill(
                Bounds::new(point(cx_pos, bounds.top()), size(px(1.5), line_height)),
                theme.pyrite,
            ));
        }

        SingleLinePrepaint {
            line,
            cursor,
            selection,
            line_height,
            scroll_x,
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
        let focus_handle = self.input.read(cx).focus_handle.clone();
        window.handle_input(
            &focus_handle,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(sel) = prepaint.selection.take() {
            window.paint_quad(sel);
        }
        let line_height = prepaint.line_height;
        let scroll_x = prepaint.scroll_x;
        // Clip strictly to the inner bounds and offset horizontally by scroll_x.
        let _ = prepaint.line.paint(
            point(bounds.left() - scroll_x, bounds.top()),
            line_height,
            TextAlign::Left,
            Some(bounds),
            window,
            cx,
        );
        if let Some(cur) = prepaint.cursor.take() {
            window.paint_quad(cur);
        }
        let line = std::mem::take(&mut prepaint.line);
        let is_placeholder = prepaint.show_placeholder;
        self.input.update(cx, |input, _| {
            input.last_bounds = Some(bounds);
            input.last_line_height = line_height;
            input.scroll_x = scroll_x;
            input.last_line = if is_placeholder { None } else { Some(line) };
        });
    }
}

impl Render for StudioTextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = self.theme;
        let is_focused = self.focus_handle.is_focused(window);
        let height = if self.compact {
            px(CONTROL_H_SM)
        } else {
            px(CONTROL_H_LG)
        };

        let menu_el = self.context_menu.clone();

        div()
            .id(self.id.clone())
            .key_context("StudioTextInput")
            .track_focus(&self.focus_handle)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::on_submit_action))
            .on_action(cx.listener(Self::on_cancel_action))
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::select_left))
            .on_action(cx.listener(Self::select_right))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::open_context_menu))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .w_full()
            .min_w_0()
            .h(height)
            .px(px(SPACE_2))
            .rounded(px(if self.compact { RADIUS_2 } else { RADIUS_SM }))
            .bg(t.well)
            .border_1()
            .border_color(if is_focused { t.pyrite } else { t.grid_minor })
            .when(!is_focused, |el| {
                el.hover(move |s| s.border_color(t.grid_major))
            })
            .focus_visible(move |s| s.border_color(t.pyrite))
            .flex()
            .items_center()
            .overflow_hidden()
            .when(self.monospace, |el| el.font_family(FONT_MONO))
            .text_size(px(if self.compact { TYPE_UI } else { TYPE_COMPACT }))
            .line_height(lh_ui(if self.compact { TYPE_UI } else { TYPE_COMPACT }))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .child(SingleLineTextElement {
                        input: cx.entity().clone(),
                    }),
            )
            .when_some(menu_el, |el, menu| el.child(menu))
    }
}
