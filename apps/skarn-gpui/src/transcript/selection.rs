use super::*;

impl TranscriptView {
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

    pub(super) fn make_selection_context(
        &self,
        item_ix: usize,
        t: StudioTheme,
    ) -> SelectionContext {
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

    pub(super) fn on_transcript_mouse_down(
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

    pub(super) fn on_transcript_mouse_move(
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

    pub(super) fn on_transcript_mouse_up(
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

    pub(super) fn on_copy(
        &mut self,
        _: &TranscriptCopy,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(text) = self.selected_text() {
            self.copy_with_feedback("selection".to_string(), text, cx);
        } else {
            cx.propagate();
        }
    }

    pub(super) fn on_clear_selection(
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
}
