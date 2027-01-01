use super::*;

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
}
