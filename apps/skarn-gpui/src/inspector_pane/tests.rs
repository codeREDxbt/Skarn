#[cfg(test)]
mod cases {
    use super::super::*;
    use gpui::{point, size, Bounds, WindowBounds, WindowOptions};
    use skarn_protocol::{
        AgentModeDto, AgentPhase, AgentSessionLiveDto, AgentStateDto, RequestId, SessionId,
        TodoDto, TurnId,
    };
    use std::{sync::Arc, time::Duration};

    fn make_session(
        sid: &SessionId,
        turn: &str,
        running: bool,
        todos: Vec<TodoDto>,
    ) -> AgentSessionLiveDto {
        let req = RequestId::new(format!("req_{turn}")).expect("req");
        let turn_id = TurnId::new(turn).expect("turn");
        AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Task test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: running.then_some(req.clone()),
            active_turn_id: Some(turn_id.clone()),
            state: running.then(|| AgentStateDto {
                request_id: req,
                session_id: sid.clone(),
                turn_id,
                state: AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: PlanPhaseDto::default(),
            plan: None,
            todos,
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
        }
    }

    fn make_todo(id: &str, title: &str, status: TodoStatusDto) -> TodoDto {
        TodoDto {
            id: id.into(),
            title: title.into(),
            status,
            active_form: None,
            updated_at: 1,
        }
    }

    #[gpui::test]
    async fn auto_open_tasks_once_per_turn_and_respects_manual_dismiss(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_auto_tasks").expect("sid");

        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
        bridge.update(cx, |b, _| {
            b.snapshot.sessions = vec![make_session(&sid, "t1", true, Vec::new())];
            b.active_session_id = Some(sid.clone());
            b.inspector_open = false;
            b.inspector_tab = InspectorTab::Agents;
            b.auto_open_task_list = true;
            b.seed_task_auto_open_state();
        });

        // 1. 0 -> 3 tasks during an active turn auto-opens Right Inspector to Tasks.
        bridge.update(cx, |b, _| {
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::InProgress),
                    make_todo("2", "Update inspector", TodoStatusDto::Pending),
                    make_todo("3", "Verify gates", TodoStatusDto::Pending),
                ],
            )];
            assert!(b.sync_auto_open_task_list());
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Tasks);
        });

        // 2. Manual close during same turn is NOT overridden on status ticks.
        bridge.update(cx, |b, cx| {
            b.close_inspector(cx);
            assert!(!b.inspector_open);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::Completed),
                    make_todo("2", "Update inspector", TodoStatusDto::InProgress),
                    make_todo("3", "Verify gates", TodoStatusDto::Pending),
                ],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert!(!b.inspector_open);
        });

        // 3. Switching to Changes during same turn is NOT stolen back to Tasks.
        bridge.update(cx, |b, cx| {
            b.set_inspector_tab(InspectorTab::Changes, cx);
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Changes);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t1",
                true,
                vec![
                    make_todo("1", "Inspect bridge", TodoStatusDto::Completed),
                    make_todo("2", "Update inspector", TodoStatusDto::Completed),
                    make_todo("3", "Verify gates", TodoStatusDto::InProgress),
                ],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert_eq!(b.inspector_tab, InspectorTab::Changes);
        });

        // 4. Fresh checklist in a new turn opens Tasks again (unless toggle is disabled).
        bridge.update(cx, |b, cx| {
            b.close_inspector(cx);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t2",
                true,
                vec![make_todo("4", "Follow-up audit", TodoStatusDto::InProgress)],
            )];
            assert!(b.sync_auto_open_task_list());
            assert!(b.inspector_open);
            assert_eq!(b.inspector_tab, InspectorTab::Tasks);

            // Opting out prevents auto-opening on subsequent new turns.
            b.set_auto_open_task_list(false, cx);
            b.close_inspector(cx);
            b.snapshot.sessions = vec![make_session(
                &sid,
                "t3",
                true,
                vec![make_todo(
                    "5",
                    "Skipped auto-open",
                    TodoStatusDto::InProgress,
                )],
            )];
            assert!(!b.sync_auto_open_task_list());
            assert!(!b.inspector_open);
        });
    }

    #[gpui::test]
    async fn active_task_row_animates_only_while_turn_is_running(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_task_anim").expect("sid");
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(420.0), px(640.0)),
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![make_session(
                                &sid_for_open,
                                "t_anim",
                                true,
                                vec![
                                    make_todo("1", "Completed step", TodoStatusDto::Completed),
                                    make_todo("2", "Running step", TodoStatusDto::InProgress),
                                    make_todo("3", "Queued step", TodoStatusDto::Pending),
                                ],
                            )];
                            b.active_session_id = Some(sid_for_open.clone());
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Tasks;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);

        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("task-row-active-2").is_some(),
            "in_progress task must render animated active card while streaming"
        );
        assert!(vcx.debug_bounds("task-row-interrupted-2").is_none());

        // Turn stops / fails while task 2 is still `in_progress` -> calm interrupted state.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.snapshot.sessions = vec![make_session(
                    &sid,
                    "t_anim",
                    false,
                    vec![
                        make_todo("1", "Completed step", TodoStatusDto::Completed),
                        make_todo("2", "Running step", TodoStatusDto::InProgress),
                        make_todo("3", "Queued step", TodoStatusDto::Pending),
                    ],
                )];
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("task-row-active-2").is_none(),
            "aborted in_progress task must stop animating immediately"
        );
        assert!(
            vcx.debug_bounds("task-row-interrupted-2").is_some(),
            "aborted in_progress task must render muted interrupted state"
        );
    }

    #[gpui::test]
    async fn inspector_changes_commit_bar_and_open_in_editor_wiring(cx: &mut gpui::TestAppContext) {
        let ws = tempfile::tempdir().expect("ws tempdir");
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let raw = git2::Repository::init_opts(ws.path(), &init_opts).expect("git init");
        let mut cfg = raw.config().expect("cfg");
        cfg.set_str("user.name", "Skarn Test").expect("name");
        cfg.set_str("user.email", "test@example.com")
            .expect("email");
        std::fs::write(ws.path().join("README.md"), "initial\n").expect("write");
        let repo = skarn_git::GitRepo::open(ws.path()).expect("open");
        repo.stage(&ws.path().join("README.md")).expect("stage");
        repo.commit("init").expect("commit");

        let settings_dir = tempfile::tempdir().expect("settings tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_dir.path().join("settings.json"),
        ));
        let ws_str = ws.path().to_string_lossy().to_string();
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(380.0), px(640.0)),
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.open_folder_at(ws_str.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Changes;
                            b.reload_git_repo_entries();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Clean repository -> commit bar must stay hidden.
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_none(),
            "commit bar must be hidden when working tree is clean"
        );

        // Dirty repository -> commit bar and per-file Open in Editor button appear.
        std::fs::write(ws.path().join("README.md"), "updated content\n").expect("modify");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.refresh_git(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_some(),
            "commit bar must appear when changes exist"
        );

        // Clicking [Commit] with an empty message must NOT commit.
        let commit_btn = vcx
            .debug_bounds("inspector-changes-commit-btn")
            .expect("commit btn bounds");
        vcx.simulate_click(commit_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(repo.log(10, None).expect("log").len(), 1);

        // Per-file Open in Editor button routes cleanly to Editor window handoff.
        let open_btn = vcx
            .debug_bounds("inspector-change-open-editor-README.md")
            .expect("open in editor btn bounds");
        vcx.simulate_click(open_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        let (handoff_path, active_tab) = bridge.read_with(&vcx, |b, _| {
            (b.last_editor_handoff_path.clone(), b.active_tab.clone())
        });
        assert_eq!(handoff_path.as_deref(), Some("README.md"));
        assert!(matches!(
            active_tab,
            Some(crate::runtime_bridge::EditorTabKind::File(_))
        ));

        // Trust workspace, enter commit message, and commit via inspector footer strip.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.trust_active_workspace(cx));
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let input_bounds = vcx
            .debug_bounds("inspector-changes-commit-input")
            .expect("commit input bounds");
        vcx.simulate_click(input_bounds.center(), gpui::Modifiers::none());
        vcx.simulate_keystrokes("update space readme");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let commit_btn_ready = vcx
            .debug_bounds("inspector-changes-commit-btn")
            .expect("commit btn ready");
        vcx.simulate_click(commit_btn_ready.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let commits = repo.log(10, None).expect("log after commit");
        assert_eq!(commits.len(), 2, "expected commit to be created");
        assert_eq!(commits[0].summary, "update readme");
        assert!(bridge.read_with(&vcx, |b, _| b.git_entries.is_empty()));
        assert!(
            vcx.debug_bounds("inspector-changes-commit-bar").is_none(),
            "commit bar must hide again once repo is clean"
        );
        let feedback = bridge.read_with(&vcx, |b, _| b.git_feedback.clone());
        assert_eq!(
            feedback,
            Some(Ok(format!("Committed {}", commits[0].short_id)))
        );
    }

    #[gpui::test]
    async fn agents_file_click_and_chip_open_inline_preview_without_launching_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(ws.join("src")).expect("mkdir src");
        std::fs::write(ws.join("README.md"), "# Inline Preview\n").expect("write md");
        std::fs::write(
            ws.join("src/lib.rs"),
            "pub fn inline_ok() -> bool { true }\n",
        )
        .expect("write rs");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let ws_str = ws.to_string_lossy().into_owned();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(420.0), px(640.0)),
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
                            b.open_folder_at(ws_str.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Files;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Clicking a file in Inspector -> Files opens inline preview (NOT Editor handoff).
        let inspector = window.root(&mut vcx).expect("inspector root");
        inspector.read_with(&vcx, |view, cx| {
            let ex = view.explorer_pane.read(cx);
            assert!(
                ex.is_inline_preview_mode(),
                "Inspector Files explorer must use inline preview mode"
            );
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_file_preview(
                    "README.md",
                    false,
                    crate::runtime_bridge::FilePreviewMode::Preview,
                    cx,
                );
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            None,
            "inline file preview must not launch Editor"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .file_preview
                .as_ref()
                .map(|fp| fp.rel_path.clone())),
            Some("README.md".to_string())
        );

        // Transcript file chip route (`open_turn_file_diff` with in_editor = false) also previews inline.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_turn_file_diff("src/lib.rs", false, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            None,
            "transcript file chip must open inline preview without launching Editor"
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b
                .file_preview
                .as_ref()
                .map(|fp| fp.rel_path.clone())),
            Some("src/lib.rs".to_string())
        );

        // Clicking explicit `Open in Editor` button in the preview header triggers `record_editor_handoff`.
        let open_btn = vcx
            .debug_bounds("file-preview-open-editor")
            .expect("Open in Editor button must render in preview header");
        vcx.simulate_click(open_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.last_editor_handoff_path.clone()),
            Some("src/lib.rs".to_string()),
            "preview header Open in Editor button must record editor handoff"
        );
    }

    #[gpui::test]
    async fn inspector_terminal_tab_mounts_and_handles_input_roundtrip(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws = dir.path().join("repo");
        std::fs::create_dir_all(&ws).expect("mkdir repo");

        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let ws_str = ws.to_string_lossy().into_owned();
        let ws_open = ws_str.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(420.0), px(640.0)),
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
                            b.open_folder_at(ws_open.clone(), cx);
                            b.inspector_open = true;
                            b.inspector_tab = InspectorTab::Changes;
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Pre-seed a deterministic session before clicking `Terminal` so GPUI's single-thread
        // `TestScheduler` never spawns an OS ConPTY reader thread (live ConPTY spawn/echo is
        // exercised in `skarn_runtime::terminal::tests`).
        let term_id = "test-term-1".to_string();
        let tid_out = term_id.clone();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::Protocol {
                        envelope: skarn_protocol::EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            sequence: 1,
                            session_id: None,
                            request_id: None,
                            payload: skarn_protocol::FrontendEvent::TerminalCreated(
                                skarn_protocol::TerminalCreatedDto {
                                    terminal_id: term_id.clone(),
                                    shell: "pwsh".into(),
                                    cwd: ws_str.clone(),
                                },
                            ),
                        },
                    }],
                    cx,
                );
            });
        });

        // Click `← Overview` to reach Overview Hub, then launch `Terminal` from quick launcher.
        let back_btn = vcx
            .debug_bounds("inspector-back-overview-btn")
            .expect("← Overview button must render in focused tool header");
        vcx.simulate_click(back_btn.center(), gpui::Modifiers::none());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.inspector_overview_mode),
            "← Overview must switch right sidebar into Overview Hub mode"
        );
        let term_launch = vcx
            .debug_bounds("inspector-overview-launch-terminal")
            .expect("Terminal launcher row must render in Overview Hub");
        vcx.simulate_click(term_launch.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            InspectorTab::Terminal
        );
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_overview_mode),
            "clicking tool row must exit Overview Hub into focused tool view"
        );
        assert!(
            vcx.debug_bounds("inspector-terminal-pane-host").is_some(),
            "Terminal pane host must mount inside Right Inspector"
        );
        assert!(
            vcx.debug_bounds("inspector-terminal-new-btn").is_some(),
            "+ New button must appear in focused Terminal header"
        );

        // Toggle via `toggle_inspector_terminal` (backing `Ctrl+` shortcut).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector_terminal(cx));
        });
        assert!(!bridge.read_with(&vcx, |b, _| b.inspector_open));
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector_terminal(cx));
        });
        assert!(bridge.read_with(&vcx, |b, _| {
            b.inspector_open && b.inspector_tab == InspectorTab::Terminal
        }));

        // Verify simulated Terminal output + DSR query auto-reply roundtrip through RuntimeBridge.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![skarn_runtime::RuntimeEvent::Protocol {
                        envelope: skarn_protocol::EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            sequence: 2,
                            session_id: None,
                            request_id: None,
                            payload: skarn_protocol::FrontendEvent::TerminalOutput(
                                skarn_protocol::TerminalOutputDto {
                                    terminal_id: tid_out,
                                    data: "skarn-ok\x1b[6n".into(),
                                },
                            ),
                        },
                    }],
                    cx,
                );
            });
        });
        let contents = bridge.read_with(&vcx, |b, _| {
            b.terminals
                .iter()
                .find(|t| t.terminal_id == term_id)
                .map(|t| t.parser.screen().contents())
                .unwrap_or_default()
        });
        assert!(
            contents.contains("skarn-ok"),
            "terminal screen must render streamed output, got {contents:?}"
        );
    }

    #[gpui::test]
    async fn animated_panel_and_tab_transitions_preserve_readability_floor(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(760.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.sidebar_open = true;
                            b.set_live_sidebar_width_px(crate::theme::SIDEBAR_WIDTH_PX);
                            b.inspector_open = true;
                            b.inspector_width_px = 380.0;
                            b.inspector_tab = InspectorTab::Tasks;
                        });
                        let git_pane = cx.new(|cx| GitPaneView::new(bridge.clone(), true, cx));
                        let terminal_pane = cx.new(|cx| {
                            TerminalPaneView::new(bridge.clone(), cx).with_hide_new_button(true)
                        });
                        let decisions_pane = cx.new(|cx| {
                            DecisionsPaneView::new(bridge.clone(), cx).with_embedded(true)
                        });
                        let workflows_pane = cx.new(|cx| {
                            WorkflowsPaneView::new(bridge.clone(), false, cx).with_embedded(true)
                        });
                        cx.new(|cx| {
                            InspectorPaneView::new(
                                bridge,
                                git_pane,
                                terminal_pane,
                                decisions_pane,
                                workflows_pane,
                                cx,
                            )
                        })
                    },
                )
            })
            .await
            .expect("open inspector transition window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("inspector root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());

        // Initial render settles cleanly with 0 idle animations.
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Switch Overview Hub -> Focused Tool (Files) -> Decisions -> Workflows with zero idle animations.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_inspector_overview_mode(cx));
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-overview-scroll").is_some());
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_inspector_tool(InspectorTab::Decisions, cx)
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-decisions-pane-host").is_some());
        assert!(vcx.debug_bounds("inspector-back-overview-btn").is_some());

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_inspector_tool(InspectorTab::Workflows, cx)
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("inspector-workflows-pane-host").is_some());
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Expand inspector at 1280px while sidebar auto-collapses -> 480px transcript floor holds every frame.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        for step in 0..30 {
            let live_sb = (crate::theme::SIDEBAR_WIDTH_PX * (1.0 - (step as f32 / 29.0))).max(0.0);
            vcx.update(|_, cx| {
                bridge.read(cx).set_live_sidebar_width_px(live_sb);
            });
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
            let rendered_w = f32::from(
                vcx.debug_bounds("agents-right-inspector")
                    .expect("inspector bounds")
                    .size
                    .width,
            );
            assert!(
                1280.0 - live_sb - rendered_w >= TRANSCRIPT_MIN_WIDTH_PX - 0.5,
                "step {step}: readability floor violated (sidebar={live_sb}, inspector={rendered_w})"
            );
        }
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Under reduce_motion, width & tab switch snap instantaneously with 0 animations.
        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(InspectorTab::Terminal, cx);
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (ws_val, ws_tgt) = root.read_with(&vcx, |v, _| v.width_spring_snapshot());
        assert_eq!(ws_val, ws_tgt);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn right_inspector_open_and_close_animate_smoothly_without_reflow_and_unmount_at_rest(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(760.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.sidebar_open = true;
                            b.inspector_open = false;
                            b.inspector_width_px = 380.0;
                            b.inspector_tab = InspectorTab::Changes;
                        });
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        let inspector = root.read_with(&vcx, |w, _| w.inspector_entity());
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Closed at rest -> unmounted cleanly with 0 idle animations.
        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        // 2. Open -> intermediate clip width slides smoothly while inner stays pinned at 380px.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector(cx));
        });
        draw(&mut vcx);
        for _ in 0..3 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let outer_mid = f32::from(
            vcx.debug_bounds("agents-right-inspector")
                .expect("inspector mounted while opening")
                .size
                .width,
        );
        let inner_mid = f32::from(
            vcx.debug_bounds("agents-right-inspector-inner")
                .expect("inspector inner mounted")
                .size
                .width,
        );
        let (_, tgt_open, vel_open, settled_open) =
            root.read_with(&vcx, |w, _| w.inspector_spring_snapshot());
        assert_eq!(tgt_open, 380.0);
        assert!(!settled_open);
        assert!(
            outer_mid > 10.0 && outer_mid < 370.0,
            "expected intermediate animated width, got {outer_mid}"
        );
        assert!(
            (inner_mid - 380.0).abs() < 0.5,
            "inner content must stay pinned at 380px (zero reflow), got {inner_mid}"
        );
        assert!(
            vel_open > 50.0,
            "expected positive opening velocity, got {vel_open}"
        );

        // 3. Rapid mid-flight close reverses smoothly while preserving velocity (no snap).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_inspector(cx));
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (val_rev, tgt_rev, vel_rev, settled_rev) =
            root.read_with(&vcx, |w, _| w.inspector_spring_snapshot());
        assert_eq!(tgt_rev, 0.0);
        assert!(!settled_rev);
        assert!(
            (val_rev - outer_mid).abs() < 15.0,
            "mid-flight reverse must not snap from {outer_mid} to {val_rev}"
        );
        assert!(
            vel_rev > 0.0,
            "mid-flight reverse must preserve existing velocity, got {vel_rev}"
        );
        let inner_rev = f32::from(
            vcx.debug_bounds("agents-right-inspector-inner")
                .expect("inner stays mounted during close")
                .size
                .width,
        );
        assert!(
            (inner_rev - 380.0).abs() < 0.5,
            "inner content must stay pinned at 380px while closing, got {inner_rev}"
        );

        // 4. Advance until settled -> unmounts cleanly at 0.0 with 0 idle animations.
        for _ in 0..40 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
        assert_eq!(
            inspector.read_with(&vcx, |v, _| v.animated_clip_snapshot()),
            None
        );

        // 5. Under reduce_motion, open and close snap instantaneously with 0 animations.
        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| b.toggle_inspector(cx));
        });
        draw(&mut vcx);
        let open_rm = f32::from(
            vcx.debug_bounds("agents-right-inspector")
                .expect("inspector mounted immediately under reduce_motion")
                .size
                .width,
        );
        assert!((open_rm - 380.0).abs() < 0.5);
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_inspector(cx));
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
    }

    #[test]
    fn should_show_floating_overview_truth_table() {
        use crate::runtime_bridge::{should_show_floating_overview, OVERVIEW_MIN_AGENT_PANE_PX};
        // Closed sidebar, wide enough -> visible when user opened Overview.
        assert!(should_show_floating_overview(
            true,
            false,
            false,
            OVERVIEW_MIN_AGENT_PANE_PX
        ));
        assert!(should_show_floating_overview(true, false, false, 1000.0));
        // Right sidebar open on a non-Overview tool -> stays visible while wide enough, auto-hides when narrow.
        assert!(should_show_floating_overview(true, true, false, 700.0));
        assert!(!should_show_floating_overview(
            true,
            true,
            false,
            OVERVIEW_MIN_AGENT_PANE_PX - 1.0
        ));
        // Docked Overview mode -> floating card hidden regardless of width.
        assert!(!should_show_floating_overview(true, true, true, 1200.0));
        // User closed Overview -> always hidden.
        assert!(!should_show_floating_overview(false, false, false, 1200.0));
        assert!(!should_show_floating_overview(false, true, false, 1200.0));
    }

    #[gpui::test]
    async fn overview_swarm_section_projects_acp_workers_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{SessionId, SubagentPolicyDto};
        use skarn_runtime::events::{RuntimeEvent, SwarmWorkerMeta};

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(gpui::px(0.0), gpui::px(0.0)),
            size: gpui::size(gpui::px(1280.0), gpui::px(760.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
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
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents window");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let parent_sid = SessionId::new("sess-swarm-ui-1").expect("session id");
        let worker_id = "22222222-3333-4444-5555-666666666666".to_string();

        vcx.update(|_, cx| {
            cx.set_reduce_motion(true);
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(parent_sid.clone());
                b.dock_inspector_overview(cx);
                b.ingest_runtime_events_for_test(
                    vec![
                        RuntimeEvent::SubagentStarted {
                            id: worker_id.clone(),
                            parent_session_id: parent_sid.clone(),
                            mission: "A very long worker title that must truncate cleanly inside the Overview card without pushing the status pill off-screen".to_string(),
                            policy: SubagentPolicyDto::ReadOnly,
                            max_steps: 0,
                            started_at_ms: 1000,
                        },
                        RuntimeEvent::SwarmPlanUpdated {
                            parent_session_id: parent_sid.clone(),
                            goal_title: Some("Parallel ACP swarm audit".to_string()),
                            goal_line: Some("Inspect runtime & UI".to_string()),
                            workers: vec![SwarmWorkerMeta {
                                id: worker_id.clone(),
                                title: "A very long worker title that must truncate cleanly inside the Overview card without pushing the status pill off-screen".to_string(),
                                task_preview: Some("Verify single-line flex truncation across narrow panes".to_string()),
                                task_count: 3,
                            }],
                        },
                        RuntimeEvent::SubagentProgress {
                            id: worker_id.clone(),
                            parent_session_id: parent_sid.clone(),
                            step: 2,
                            max_steps: 0,
                            active_tool: Some("read_file".to_string()),
                            summary_line: Some("Reading inspector_pane.rs".to_string()),
                            elapsed_ms: 1500,
                        },
                    ],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx
            .debug_bounds("inspector-overview-swarm-section")
            .is_some());
        let row_bounds = vcx
            .debug_bounds("inspector-overview-sa-0")
            .expect("swarm worker row bounds");
        let panel_bounds = vcx
            .debug_bounds("inspector-overview-scroll")
            .expect("overview scroll bounds");
        assert!(
            f32::from(row_bounds.right()) <= f32::from(panel_bounds.right()) + 1.0,
            "swarm worker row must stay within Overview panel width"
        );
        let snap_running = bridge.read_with(&vcx, |b, _| OverviewSnapshot::capture(b));
        assert_eq!(
            snap_running.swarm_goal.as_deref(),
            Some("Parallel ACP swarm audit")
        );
        assert_eq!(snap_running.subagents.len(), 1);
        assert!(snap_running.subagents[0].running);
        assert_eq!(snap_running.subagents[0].task_count, 3);

        // Settle turn -> worker becomes terminal Completed and active_animations == 0.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentFinished {
                        id: worker_id.clone(),
                        parent_session_id: parent_sid.clone(),
                        status: SubagentTerminalStatus::Completed,
                        steps_used: 2,
                        max_steps: 0,
                        elapsed_ms: 2100,
                        summary: "Completed with turn".to_string(),
                    }],
                    cx,
                );
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let snap_done = bridge.read_with(&vcx, |b, _| OverviewSnapshot::capture(b));
        assert!(!snap_done.subagents[0].running);
        assert_eq!(
            snap_done.subagents[0].status,
            Some(SubagentTerminalStatus::Completed)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }
}
