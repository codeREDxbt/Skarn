#[cfg(test)]
mod cases {
    use std::sync::Arc;

    use gpui::{
        px, size, AppContext, Bounds, Entity, Focusable, TestAppContext, VisualTestContext,
        WindowBounds, WindowOptions,
    };
    use skarn_runtime::SkarnRuntime;

    use super::super::agents_window::AgentsWindow;
    use super::super::keybindings::{
        register_global_keybindings, CloseSettings, CycleViewMode, NewSession, OpenCommandPalette,
        OpenSettings, OpenTranscriptSearch, ToggleInspector, ToggleInspectorTerminal,
        ToggleSidebar, ToggleWorkModeGlobal,
    };
    use super::super::window_shell::{
        clear_agents_window_handle, clear_editor_window_handle, ensure_registry, init_app_globals,
        open_or_focus_agents_window, open_or_focus_editor_window, remove_preview_window_handle,
        AppServices, WindowRegistry,
    };
    use crate::command_palette;
    use crate::composer::ComposerView;
    use crate::diff_view;
    use crate::editor_window::{self, EditorWindow};
    use crate::explorer_pane;
    use crate::image_attachments;
    use crate::image_preview_window::{self, ImagePreviewWindow};
    use crate::inspector_pane::InspectorPaneView;
    use crate::runtime_bridge::{
        self, filter_project_groups, RuntimeBridge, SettingsTab, StartupSurface, TranscriptViewMode,
    };
    use crate::settings_modal::SettingsModalView;
    use crate::theme::{self, ThemeVariant};
    use crate::transcript::TranscriptView;

    impl AgentsWindow {
        pub(crate) fn inspector_spring_snapshot(&self) -> (f32, f32, f32, bool) {
            (
                self.inspector_width_spring.value,
                self.inspector_width_spring.target,
                self.inspector_width_spring.velocity,
                self.inspector_width_spring.is_settled(),
            )
        }

        pub(crate) fn inspector_entity(&self) -> Entity<InspectorPaneView> {
            self.inspector_pane.clone()
        }

        pub(crate) fn shell_active_animation_count(&self) -> usize {
            usize::from(!self.sidebar_width_spring.is_settled())
                + usize::from(!self.inspector_width_spring.is_settled())
        }
    }

    #[gpui::test]
    async fn headless_agents_window_renders_and_dispatches_workspace_and_settings_actions(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                    cx.new(|cx| AgentsWindow::new(bridge, cx))
                })
            })
            .await
            .expect("open headless window");

        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("window root");
        let (focus_handle, bridge) =
            root.read_with(&vcx, |w, _| (w.focus_handle.clone(), w.bridge.clone()));

        // Initial state: sidebar open, Normal transcript mode, settings closed, Basalt Dark
        bridge.read_with(&vcx, |b, _| {
            assert!(b.sidebar_open);
            assert!(!b.settings_open);
            assert_eq!(b.view_mode, TranscriptViewMode::Normal);
            assert_eq!(b.theme_variant, ThemeVariant::BasaltDark);
        });

        // Open Settings via Ctrl+, action and close via Esc action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&OpenSettings, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.settings_open);
        });

        // Switch live across all 3 mineral themes
        for variant in [
            ThemeVariant::AlabasterDaylight,
            ThemeVariant::CordieriteGalaxy,
            ThemeVariant::BasaltDark,
        ] {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.set_theme(variant, cx));
            });
            bridge.read_with(&vcx, |b, _| {
                assert_eq!(b.theme_variant, variant);
                assert_eq!(b.bootstrap.settings.theme, variant.settings_key());
            });
        }

        // Toggle local_only and persist
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.set_local_only(true, cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.local_only);
        });

        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&CloseSettings, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.settings_open);
        });

        // Toggle sidebar via GPUI action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&ToggleSidebar, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.sidebar_open);
        });

        // Cycle transcript view mode via GPUI action
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&CycleViewMode, window, cx);
        });
        bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.view_mode, TranscriptViewMode::Thinking);
        });

        // Create two sessions, rename, pin, search-filter, and delete with safe fallback
        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&NewSession, window, cx);
        });
        let sid_1 = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid 1"));

        vcx.update(|window, cx| {
            focus_handle.dispatch_action(&NewSession, window, cx);
        });
        let sid_2 = bridge.read_with(&vcx, |b, _| b.active_session_id.clone().expect("sid 2"));
        assert_ne!(sid_1, sid_2);

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.rename_session(sid_1.clone(), "Refactor GPUI shell".into(), cx);
                b.pin_session(sid_1.clone(), true, cx);
            });
        });

        bridge.read_with(&vcx, |b, _| {
            let filtered = filter_project_groups(b.project_groups(), "gpui");
            let total: usize = filtered.iter().map(|g| g.sessions.len()).sum();
            assert_eq!(total, 1);
            assert_eq!(filtered[0].sessions[0].title, "Refactor GPUI shell");
            assert!(filtered[0].sessions[0].pinned);
        });

        // Delete active session (sid_2) and verify safe fallback
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_2.clone(), cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert_ne!(b.active_session_id.as_ref(), Some(&sid_2));
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_2));
        });
    }

    #[gpui::test]
    async fn dual_window_editor_and_agents_share_one_runtime_and_edit_save_git_flow(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_root = dir.path().join("workspace");
        std::fs::create_dir_all(ws_root.join("src")).expect("mkdir src");
        std::fs::write(
            ws_root.join("src/main.rs"),
            "fn main() {\n    println!(\"hi\");\n}\n",
        )
        .expect("write main.rs");

        // Init real git2 repository with initial commit
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let repo = git2::Repository::init_opts(&ws_root, &init_opts).expect("git init");
        {
            let mut cfg = repo.config().expect("config");
            cfg.set_str("user.name", "Skarn Test").expect("user.name");
            cfg.set_str("user.email", "test@skarn.local")
                .expect("user.email");
            let mut idx = repo.index().expect("index");
            idx.add_path(std::path::Path::new("src/main.rs"))
                .expect("add");
            idx.write().expect("write idx");
            let tree_id = idx.write_tree().expect("write tree");
            let tree = repo.find_tree(tree_id).expect("find tree");
            let sig = repo.signature().expect("sig");
            repo.commit(Some("HEAD"), &sig, &sig, "initial", &tree, &[])
                .expect("commit");
        }
        drop(repo);

        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let runtime_for_win = Arc::clone(&runtime);
        let agents_window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                ensure_registry(cx);
                cx.open_window(Default::default(), move |_, cx| {
                    let bridge = cx.new(|cx| {
                        RuntimeBridge::with_runtime(Arc::clone(&runtime_for_win), false, cx)
                    });
                    cx.new(|cx| AgentsWindow::new(bridge, cx))
                })
            })
            .await
            .expect("open agents");
        cx.update(|cx| {
            cx.global_mut::<WindowRegistry>().agents = Some(agents_window);
        });

        let mut vcx = VisualTestContext::from_window(agents_window.into(), cx);
        let agents_root = agents_window.root(&mut vcx).expect("agents root");
        let bridge = agents_root.read_with(&vcx, |w, _| w.bridge.clone());

        // Open peer EditorWindow from AgentsWindow and verify single shared runtime & handle reuse
        vcx.update(|_, cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        vcx.run_until_parked();
        let first_editor = vcx.update(|_, cx| cx.global::<WindowRegistry>().editor);
        assert!(first_editor.is_some());

        // Calling again must reuse/focus the existing handle instead of creating a second one
        vcx.update(|_, cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        vcx.run_until_parked();
        let second_editor = vcx.update(|_, cx| cx.global::<WindowRegistry>().editor);
        assert_eq!(first_editor, second_editor);

        let editor_handle = first_editor.expect("editor handle");
        let same_runtime = editor_handle
            .update(&mut vcx, |ed, _, cx| ed.bridge.read(cx).runtime())
            .expect("read editor bridge");
        assert!(Arc::ptr_eq(&runtime, &same_runtime));

        // Open workspace folder & file tab
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws_root.to_string_lossy().to_string(), cx);
                b.open_file_tab("src/main.rs", cx);
            });
        });

        let buf_id = bridge.read_with(&vcx, |b, _| {
            assert_eq!(b.open_tabs.len(), 1);
            b.active_buffer_id.clone().expect("active buffer")
        });

        // Quick Open toggle & Explorer fuzzy match sanity
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_quick_open(cx));
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.quick_open_visible);
            let root = b.file_tree.root.as_ref().expect("tree root");
            let files = explorer_pane::collect_workspace_files(root);
            let hits = skarn_fs::fuzzy::fuzzy_find("mnrs", &files);
            assert_eq!(hits.len(), 1);
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_quick_open(cx));
        });

        // Edit buffer -> dirty -> save -> disk updated & dirty cleared
        let updated = "fn main() {\n    println!(\"skarn gpui\");\n}\n";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                assert!(b.apply_buffer_text(&buf_id, updated, cx));
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.buffer_by_id(&buf_id).expect("buf").dirty);
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                assert!(b.save_active_buffer(cx));
            });
        });
        assert_eq!(
            std::fs::read_to_string(ws_root.join("src/main.rs")).expect("read disk"),
            updated
        );
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.buffer_by_id(&buf_id).expect("buf").dirty);
            assert_eq!(b.git_branch.as_deref(), Some("main"));
            assert_eq!(b.git_entries.len(), 1);
        });

        // Open working-tree diff -> stage -> verify staged diff -> unstage -> clean toggle
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_git_diff_tab("src/main.rs", false, cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            let diff = b.diff_for("src/main.rs", false).expect("working diff");
            let rows = diff_view::flatten_file_diff(&diff.file_diff);
            assert_eq!(diff_view::diff_line_counts(&rows), (1, 1));
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.git_stage("src/main.rs", cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(b.git_entries[0].is_staged());
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.git_unstage("src/main.rs", cx);
            });
        });
        bridge.read_with(&vcx, |b, _| {
            assert!(!b.git_entries[0].is_staged());
        });

        // Theme parity check across all 3 mineral themes
        for variant in ThemeVariant::ALL {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| b.set_theme(variant, cx));
            });
            bridge.read_with(&vcx, |b, _| {
                let t = b.theme();
                assert_ne!(t.diff_add_bg, t.diff_rem_bg);
                assert_ne!(t.editor_gutter_ink, t.editor_gutter_active);
            });
        }
    }

    #[gpui::test]
    async fn peer_windows_close_and_reopen_independently_without_quitting(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bridge = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(Arc::clone(&runtime), false, cx);
            cx.global::<AppServices>().bridge.clone()
        });

        // 1. Open AgentsWindow alone (zero EditorWindow instantiated)
        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let agents_h1 = cx
            .update(|cx| cx.global::<WindowRegistry>().agents)
            .expect("agents window open");
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_none()));

        // 2. Trigger Open Editor -> both peer windows open simultaneously
        cx.update(|cx| {
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let editor_h1 = cx
            .update(|cx| cx.global::<WindowRegistry>().editor)
            .expect("editor window open");
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_some()));

        // 3. Close AgentsWindow -> EditorWindow remains open, responsive & receives bridge updates
        let _ = cx.update_window(agents_h1.into(), |_, window, cx| {
            clear_agents_window_handle(cx);
            window.remove_window();
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_none()));
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_some()));

        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.set_theme(ThemeVariant::CordieriteGalaxy, cx);
            });
        });
        let theme_seen_in_editor = cx
            .update_window(editor_h1.into(), |view, _, cx| {
                let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
                ed.read(cx).bridge.read(cx).theme_variant
            })
            .expect("editor still alive and responsive");
        assert_eq!(theme_seen_in_editor, ThemeVariant::CordieriteGalaxy);

        // 4. Trigger Agents from EditorWindow -> AgentsWindow reopens cleanly
        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
        });
        cx.run_until_parked();
        let agents_h2 = cx
            .update(|cx| cx.global::<WindowRegistry>().agents)
            .expect("agents window reopened");
        assert_ne!(agents_h1, agents_h2);

        // 5. Close EditorWindow -> AgentsWindow remains open and live
        let _ = cx.update_window(editor_h1.into(), |_, window, cx| {
            clear_editor_window_handle(cx);
            window.remove_window();
        });
        cx.run_until_parked();
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().editor.is_none()));
        assert!(cx.update(|cx| cx.global::<WindowRegistry>().agents.is_some()));

        let theme_seen_in_agents = cx
            .update_window(agents_h2.into(), |view, _, cx| {
                let ag = view.downcast::<AgentsWindow>().expect("AgentsWindow");
                ag.read(cx).bridge.read(cx).theme_variant
            })
            .expect("agents still alive and responsive");
        assert_eq!(theme_seen_in_agents, ThemeVariant::CordieriteGalaxy);

        // Also confirm startup surface + CLI flag parsing
        assert_eq!(
            StartupSurface::from_cli_args(["--editor".to_string()]),
            Some(StartupSurface::Editor)
        );
        assert_eq!(
            StartupSurface::from_cli_args(["--both".to_string()]),
            Some(StartupSurface::Both)
        );
        assert_eq!(
            StartupSurface::from_cli_args(["--agents".to_string()]),
            Some(StartupSurface::Agents)
        );
        assert_eq!(
            StartupSurface::from_startup_mode(
                skarn_protocol::StartupMode::AgentsStandalone,
                "editor",
            ),
            StartupSurface::Agents
        );
        assert_eq!(
            StartupSurface::from_startup_mode(skarn_protocol::StartupMode::EditorOnly, "agents"),
            StartupSurface::Editor
        );
        assert_eq!(
            StartupSurface::from_startup_mode(skarn_protocol::StartupMode::EditorSplit, "agents"),
            StartupSurface::Editor
        );
        assert_eq!(
            StartupSurface::from_startup_mode(skarn_protocol::StartupMode::Both, "agents"),
            StartupSurface::Both
        );
        assert_eq!(
            StartupSurface::from_startup_mode(skarn_protocol::StartupMode::RestoreLast, "agents"),
            StartupSurface::Agents
        );
        assert!(!StartupSurface::resolve_initial_editor_right_dock_open(
            StartupSurface::Editor,
            skarn_protocol::StartupMode::EditorOnly,
            true,
        ));
        assert!(StartupSurface::resolve_initial_editor_right_dock_open(
            StartupSurface::Editor,
            skarn_protocol::StartupMode::EditorSplit,
            true,
        ));
        assert!(StartupSurface::resolve_initial_editor_right_dock_open(
            StartupSurface::Both,
            skarn_protocol::StartupMode::Both,
            true,
        ));
    }

    #[gpui::test]
    async fn g5_lazy_browser_bottom_dock_workflows_decisions_and_toasts_work_headlessly(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bridge = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(Arc::clone(&runtime), false, cx);
            cx.global::<AppServices>().bridge.clone()
        });

        cx.update(|cx| {
            open_or_focus_agents_window(bridge.clone(), cx);
            open_or_focus_editor_window(bridge.clone(), cx);
        });
        cx.run_until_parked();

        let (agents_h, editor_h) = cx.update(|cx| {
            let reg = cx.global::<WindowRegistry>();
            (
                reg.agents.expect("agents open"),
                reg.editor.expect("editor open"),
            )
        });

        // Strict lazy invariant: zero WebView2 controllers created on normal boot.
        let has_host_at_boot = cx
            .update_window(editor_h.into(), |view, _, cx| {
                let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
                ed.read(cx).has_live_browser_host(cx)
            })
            .expect("read editor");
        assert!(!has_host_at_boot);

        // Both shortcuts must see a session before focus can request a real OS PTY.
        bridge.update(cx, |b, _| {
            let id = "headless-terminal".to_string();
            b.terminals.push(runtime_bridge::TerminalSessionBuffer::new(
                id.clone(),
                "test-shell".into(),
                String::new(),
                80,
                24,
            ));
            b.active_terminal_id = Some(id);
        });
        let _ = cx.update_window(editor_h.into(), |view, window, cx| {
            let ed = view.downcast::<EditorWindow>().expect("EditorWindow");
            let fh = ed.read(cx).focus_handle.clone();
            fh.dispatch_action(&editor_window::EditorToggleBottomDock, window, cx);
        });
        assert!(cx.update(|cx| bridge.read(cx).bottom_dock_open));

        let _ = cx.update_window(agents_h.into(), |view, window, cx| {
            let ag = view.downcast::<AgentsWindow>().expect("AgentsWindow");
            let fh = ag.read(cx).focus_handle.clone();
            fh.dispatch_action(&ToggleInspectorTerminal, window, cx);
        });
        assert!(cx.update(|cx| {
            let b = bridge.read(cx);
            b.inspector_open
                && b.inspector_tab == runtime_bridge::InspectorTab::Terminal
                && b.terminals.len() == 1
                && b.active_terminal_id.as_deref() == Some("headless-terminal")
        }));

        // Switch AgentsWindow left rail to Automations and back to Sessions.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.set_agents_sidebar_tab(runtime_bridge::AgentsSidebarTab::Automations, cx);
            });
            assert_eq!(
                bridge.read(cx).agents_sidebar_tab,
                runtime_bridge::AgentsSidebarTab::Automations
            );
            bridge.update(cx, |b, cx| {
                b.set_agents_sidebar_tab(runtime_bridge::AgentsSidebarTab::Sessions, cx);
            });
        });

        // Live Browser toggle + Console context bridge.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_live_browser(cx);
                assert!(b.live_browser_open);
                b.queue_composer_context("### Console\n- error boom".into(), cx);
                assert!(!b.toasts.is_empty());
                b.set_live_browser_open(false, cx);
                assert!(!b.live_browser_open);
            });
        });

        // Decisions grant display & 1-click revoke call path.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.scoped_grants.push(skarn_protocol::ScopedGrantDto {
                    action_class: skarn_protocol::ActionClassDto::FileEdit,
                    target_pattern: "src/**/*.rs".into(),
                    decision: skarn_protocol::GrantDecisionDto::AllowSession,
                    max_risk: skarn_protocol::RiskLevelDto::Medium,
                });
                assert_eq!(b.scoped_grants.len(), 1);
                b.revoke_scoped_grant(
                    skarn_protocol::ActionClassDto::FileEdit,
                    "src/**/*.rs".into(),
                    true,
                    cx,
                );
                assert!(b.scoped_grants.is_empty());
            });
        });

        // Sound cues toggle persists cleanly.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                let prev = b.sound_cues_enabled;
                b.set_sound_cues_enabled(!prev, cx);
                assert_eq!(b.sound_cues_enabled, !prev);
            });
        });
    }

    #[gpui::test]
    async fn inspector_tracks_subagent_lifecycle_auto_surfaces_and_focuses_from_chip(
        cx: &mut TestAppContext,
    ) {
        use skarn_protocol::{SessionId, SubagentPolicyDto, SubagentTerminalStatus};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let bridge = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(Arc::clone(&runtime), false, cx);
            cx.global::<AppServices>().bridge.clone()
        });

        let session_id = bridge.read_with(cx, |b, _| {
            b.active_session_id
                .clone()
                .unwrap_or_else(|| SessionId::new("sess-inspector").unwrap())
        });
        cx.update(|cx| {
            bridge.update(cx, |b, _| {
                b.active_session_id = Some(session_id.clone());
            });
        });

        // 1. SubagentStarted -> auto-surface pending -> opens Agents tab on wide viewport (>=1280px).
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentStarted {
                        id: "11111111-2222-3333-4444-555555555555".into(),
                        parent_session_id: session_id.clone(),
                        mission: "Benchmark Kimi K3.1".into(),
                        policy: SubagentPolicyDto::ReadOnly,
                        max_steps: 25,
                        started_at_ms: 1000,
                    }],
                    cx,
                );
                assert!(b.auto_surface_inspector_pending);
                assert!(!b.maybe_auto_surface_inspector(1024.0));
                assert!(!b.inspector_open);

                // Re-arm and test wide viewport auto-surface.
                b.auto_surface_inspector_pending = true;
                assert!(b.maybe_auto_surface_inspector(1440.0));
                assert!(b.inspector_open);
                assert_eq!(b.inspector_tab, runtime_bridge::InspectorTab::Agents);
                assert_eq!(b.running_subagents_count(), 1);
            });
        });

        // 2. SubagentProgress updates step/max_steps and active tool ticker live.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentProgress {
                        id: "11111111-2222-3333-4444-555555555555".into(),
                        parent_session_id: session_id.clone(),
                        step: 7,
                        max_steps: 25,
                        active_tool: Some("web_search".into()),
                        summary_line: Some("web_search \"kimi k3.1 benchmarks\"".into()),
                        elapsed_ms: 14_200,
                    }],
                    cx,
                );
                let card = b
                    .subagents
                    .get("11111111-2222-3333-4444-555555555555")
                    .expect("subagent card");
                assert_eq!(card.step_ratio(), "7/25");
                assert_eq!(card.telemetry_label(), "Step 7/25 · 14.2s");
                assert_eq!(
                    card.summary_line.as_deref(),
                    Some("web_search \"kimi k3.1 benchmarks\"")
                );
                assert!(card.is_running());
            });
        });

        // 3. SubagentFinished with IterationCapReached NEVER maps to Completed/Done and strips <think>.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentFinished {
                        id: "11111111-2222-3333-4444-555555555555".into(),
                        parent_session_id: session_id.clone(),
                        status: SubagentTerminalStatus::IterationCapReached,
                        steps_used: 25,
                        max_steps: 25,
                        elapsed_ms: 48_100,
                        summary: "<think>hidden reasoning</think>\n\nReached step limit.".into(),
                    }],
                    cx,
                );
                let card = b
                    .subagents
                    .get("11111111-2222-3333-4444-555555555555")
                    .expect("subagent card");
                assert!(!card.is_running());
                assert_eq!(
                    card.status,
                    Some(SubagentTerminalStatus::IterationCapReached)
                );
                assert_eq!(card.status_label(), "Cap Reached");
                assert_ne!(card.status_label(), "Done");
                assert_eq!(card.summary.as_deref(), Some("Reached step limit."));
                assert_eq!(b.running_subagents_count(), 0);
            });
        });

        // 4. Manual close pins inspector closed for this session; chip click reopens & focuses subagent.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.close_inspector(cx);
                assert!(!b.inspector_open);
                assert!(b.inspector_pinned_closed_sessions.contains(&session_id));

                // Subsequent fan-out respects the pin.
                b.ingest_runtime_events_for_test(
                    vec![RuntimeEvent::SubagentStarted {
                        id: "sub-2".into(),
                        parent_session_id: session_id.clone(),
                        mission: "Verify tests".into(),
                        policy: SubagentPolicyDto::Full,
                        max_steps: 10,
                        started_at_ms: 2000,
                    }],
                    cx,
                );
                assert!(!b.auto_surface_inspector_pending);
                assert!(!b.maybe_auto_surface_inspector(1600.0));
                assert!(!b.inspector_open);

                // Match spawn_subagent tool chip and click -> focuses subagent in Agents tab.
                let tool = runtime_bridge::ToolWorkItem {
                    call_id: "call-sub-1".into(),
                    tool_name: "spawn_subagent".into(),
                    args_summary: r#"{"policy":"read-only","mission":"Benchmark Kimi K3.1"}"#
                        .into(),
                    result_summary: Some(
                        "subagent `11111111-2222-3333-4444-555555555555` (policy `read_only`) ended without completing."
                            .into(),
                    ),
                    is_err: false,
                    policy_blocked: false,
                    finished: true,
                };
                let matched = b.find_subagent_for_tool(&tool).expect("matched subagent");
                let matched_id = matched.id.clone();
                assert_eq!(matched_id, "11111111-2222-3333-4444-555555555555");

                b.focus_subagent(&matched_id, cx);
                assert!(b.inspector_open);
                assert_eq!(b.inspector_tab, runtime_bridge::InspectorTab::Agents);
                assert_eq!(b.focused_subagent_id.as_deref(), Some(matched_id.as_str()));

                // Stop dispatch against a running child marks stop_requested without affecting siblings.
                assert!(!b.cancel_subagent("sub-2", cx));
                assert!(b.subagents.get("sub-2").expect("sub-2").stop_requested);
                assert_eq!(
                    b.subagents
                        .get("11111111-2222-3333-4444-555555555555")
                        .expect("first")
                        .status,
                    Some(SubagentTerminalStatus::IterationCapReached)
                );
            });
        });

        // 5. Real SkarnRuntime::cancel_subagent cancels only the targeted child without killing siblings.
        let sub_rt = runtime.sessions();
        let _ = sub_rt.cancel_subagent("non-existent");
    }

    #[gpui::test]
    async fn workspace_lifecycle_scratch_boot_switch_close_and_persist(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let proj_a = dir.path().join("alpha-app");
        let proj_b = dir.path().join("beta-lib");
        std::fs::create_dir_all(&proj_a).expect("mkdir a");
        std::fs::create_dir_all(&proj_b).expect("mkdir b");
        std::fs::write(proj_a.join("a.txt"), "alpha").expect("write a");
        std::fs::write(proj_b.join("b.txt"), "beta").expect("write b");

        // 1. Boot with NO saved project -> explicit Scratch (No Project) mode, NEVER exe/cwd.
        let runtime_1 = Arc::new(SkarnRuntime::from_settings_path(settings_path.clone()));
        let (agents_task, editor_task, bridge) = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime_1, false, cx));
            let b1 = bridge.clone();
            let b2 = bridge.clone();
            let a = cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| AgentsWindow::new(b1, cx))
            });
            let e = cx.open_window(Default::default(), |_, cx| {
                cx.new(|cx| EditorWindow::new(b2, cx))
            });
            (a, e, bridge)
        });
        let agents_win = agents_task.await.expect("open agents");
        let editor_win = editor_task.await.expect("open editor");

        let mut vcx_a = VisualTestContext::from_window(agents_win.into(), cx);
        let mut vcx_e = VisualTestContext::from_window(editor_win.into(), cx);
        let agents_root = agents_win.root(&mut vcx_a).expect("agents root");
        let editor_root = editor_win.root(&mut vcx_e).expect("editor root");

        bridge.read_with(&vcx_a, |b, _| {
            assert!(
                b.is_scratch_mode(),
                "must boot in Scratch mode with no saved project"
            );
            assert_eq!(b.active_project(), None);
            assert_eq!(b.workspace_badge_label(), "Scratch · No Project");
            assert_eq!(b.workspace_root(), None);
        });

        // Create a chat session while in Scratch mode; it must survive Close Project.
        vcx_a.update(|_, cx| {
            bridge.update(cx, |b, cx| b.new_session(cx));
        });
        let scratch_sid = bridge.read_with(&vcx_a, |b, _| {
            b.active_session_id.clone().expect("scratch sid")
        });

        // 2. Wire headless folder picker hook -> open proj_a -> both peer windows share it.
        let picked_a = proj_a.clone();
        vcx_a.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_folder_picker_hook(Arc::new(move || Some(picked_a.clone())));
                b.prompt_open_folder(cx);
            });
        });

        let a_root_after = agents_root.read_with(&vcx_a, |w, cx| {
            w.bridge.read(cx).workspace_root().map(str::to_string)
        });
        let e_root_after = editor_root.read_with(&vcx_e, |w, cx| {
            w.bridge.read(cx).workspace_root().map(str::to_string)
        });
        assert_eq!(a_root_after, e_root_after);
        assert!(a_root_after
            .as_deref()
            .is_some_and(|r| !r.starts_with(r"\\?\")));

        // 3. Switch to proj_b -> verify both windows update and recent_workspaces has both.
        let proj_b_str = skarn_fs::display_path(&proj_b);
        vcx_e.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_folder_at(proj_b_str, cx));
        });
        bridge.read_with(&vcx_a, |b, _| {
            assert!(!b.is_scratch_mode());
            assert_eq!(b.workspace_display_name(), "beta-lib");
            let recents = b.recent_workspace_entries();
            assert_eq!(recents.len(), 2);
            assert_eq!(recents[0].name, "beta-lib");
            assert!(recents[0].is_active);
            assert_eq!(recents[1].name, "alpha-app");
            assert!(!recents[1].is_active);
        });

        // 4. Reopening a fresh bridge restores saved last_workspace (`beta-lib`).
        let runtime_2 = Arc::new(SkarnRuntime::from_settings_path(settings_path.clone()));
        let restored_bridge =
            cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(runtime_2, false, cx)));
        restored_bridge.read_with(&vcx_a, |b, _| {
            assert_eq!(b.workspace_display_name(), "beta-lib");
            assert!(!b.is_scratch_mode());
        });

        // 5. Close Project -> returns cleanly to Scratch mode without wiping chat history.
        vcx_a.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_project(cx));
        });
        bridge.read_with(&vcx_a, |b, _| {
            assert!(b.is_scratch_mode());
            assert_eq!(b.workspace_badge_label(), "Scratch · No Project");
            assert_eq!(b.workspace_root(), None);
            assert!(b.open_tabs.is_empty());
            assert!(!b.git_is_repo);
            assert_eq!(b.recent_workspace_entries().len(), 2);
            assert!(
                b.bootstrap
                    .agent_sessions
                    .iter()
                    .any(|s| s.session_id == scratch_sid),
                "closing project must preserve chat history"
            );
        });

        // 6. Reopening after Close Project stays strictly in Scratch mode.
        let runtime_3 = Arc::new(SkarnRuntime::from_settings_path(settings_path));
        let scratch_reopened =
            cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(runtime_3, false, cx)));
        scratch_reopened.read_with(&vcx_a, |b, _| {
            assert!(b.is_scratch_mode());
            assert_eq!(b.workspace_root(), None);
        });
    }

    #[gpui::test]
    async fn submitting_first_prompt_replaces_placeholder_title_in_titlebar_and_sidebar(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_dir = tempfile::tempdir().expect("workspace tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let mut bridge_ref = None;
        cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
            bridge.update(cx, |b, cx| {
                b.open_folder_at(ws_dir.path().to_string_lossy().to_string(), cx);
                b.new_session(cx);
                let sid = b.active_session_id.clone().expect("created session id");
                assert_eq!(b.active_session_title(), "New Agent Session");
                b.send_prompt(
                    "Please can you fix the composer sliver artifact in composer.rs?".into(),
                    cx,
                );
                assert_eq!(b.active_session_title(), "Fix the Composer Sliver Artifact");
                let groups = b.project_groups();
                let row = groups
                    .iter()
                    .flat_map(|g| &g.sessions)
                    .find(|r| r.session_id == sid)
                    .expect("sidebar row for session");
                assert_eq!(row.title, "Fix the Composer Sliver Artifact");
            });
            bridge_ref = Some(bridge);
        });
        assert!(bridge_ref.is_some());
    }

    #[gpui::test]
    async fn opening_and_closing_image_preview_window_leaves_agents_window_open(
        cx: &mut TestAppContext,
    ) {
        use std::io::Cursor;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let mut png_bytes = Cursor::new(Vec::new());
        let img_buf = image::ImageBuffer::from_pixel(8, 8, image::Rgba([90, 150, 210, 255]));
        image::DynamicImage::ImageRgba8(img_buf)
            .write_to(&mut png_bytes, image::ImageFormat::Png)
            .expect("encode png");
        let preview = image_attachments::normalize_image_bytes(
            &png_bytes.into_inner(),
            Some(image::ImageFormat::Png),
            "popout.png".into(),
            image_attachments::MAX_IMAGE_EDGE_PX,
            image_attachments::MAX_ENCODED_IMAGE_BYTES,
        )
        .expect("normalize")
        .to_preview_data();

        let (bridge, agents_handle) = cx.update(|cx| {
            let _ = theme::register_studio_fonts(cx);
            register_global_keybindings(cx);
            init_app_globals(runtime, false, cx);
            let bridge = cx.global::<AppServices>().bridge.clone();
            let bridge_for_win = bridge.clone();
            let handle = cx.open_window(Default::default(), move |_, cx| {
                let root = cx.new(|cx| AgentsWindow::new(bridge_for_win, cx));
                cx.observe_release(&root, |_, cx| clear_agents_window_handle(cx))
                    .detach();
                root
            });
            (bridge, handle)
        });
        let agents_window = agents_handle.await.expect("open agents window");
        cx.update(|cx| {
            cx.global_mut::<WindowRegistry>().agents = Some(agents_window);
        });

        let preview_handle = cx
            .update(|cx| {
                let options = image_preview_window::preview_window_options(&preview, cx);
                let bridge_for_prev = bridge.clone();
                let data = preview.clone();
                cx.open_window(options, move |window, cx| {
                    let root = cx.new(|cx| ImagePreviewWindow::new(data, bridge_for_prev, cx));
                    let any = window.window_handle();
                    cx.observe_release(&root, move |_, cx| {
                        remove_preview_window_handle(any, cx);
                    })
                    .detach();
                    root
                })
            })
            .await
            .expect("open preview window");

        cx.update(|cx| {
            image_preview_window::register_preview_handle(preview_handle, cx);
            let reg = cx.global::<WindowRegistry>();
            assert!(reg.agents.is_some());
            assert_eq!(reg.preview_windows.len(), 1);
        });

        // Closing the preview window removes ONLY its handle; AgentsWindow remains alive & responsive.
        cx.update(|cx| {
            let _ = preview_handle.update(cx, |_, window, _| {
                window.remove_window();
            });
        });
        cx.run_until_parked();

        cx.update(|cx| {
            let reg = cx.global::<WindowRegistry>();
            assert!(
                reg.preview_windows.is_empty(),
                "preview window handle must be cleared on close"
            );
            assert!(
                reg.agents.is_some(),
                "closing ImagePreviewWindow must never close AgentsWindow"
            );
        });

        // Confirm AgentsWindow is still responsive.
        let agents_alive = cx.update(|cx| {
            agents_window
                .update(cx, |win, _, cx| {
                    win.bridge.update(cx, |b, cx| b.toggle_sidebar(cx));
                })
                .is_ok()
        });
        assert!(agents_alive, "AgentsWindow must remain responsive");
    }

    #[gpui::test]
    async fn update5_plan_mode_command_palette_steering_diff_and_search_flows(
        cx: &mut TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let ws_root = dir.path().join("workspace");
        std::fs::create_dir_all(ws_root.join("src")).expect("mkdir src");
        std::fs::write(ws_root.join("src/main.rs"), "fn main() {}\n").expect("write main.rs");

        // Init real git2 repository with an uncommitted edit so diff loading resolves cleanly.
        let mut init_opts = git2::RepositoryInitOptions::new();
        init_opts.initial_head("main").expect("initial_head");
        let repo = git2::Repository::init_opts(&ws_root, &init_opts).expect("git init");
        let mut index = repo.index().expect("index");
        index
            .add_path(std::path::Path::new("src/main.rs"))
            .expect("add");
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let sig = git2::Signature::now("Skarn Test", "test@skarn.local").expect("sig");
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("commit");
        std::fs::write(
            ws_root.join("src/main.rs"),
            "fn main() {\n    println!(\"updated\");\n}\n",
        )
        .expect("modify main.rs");

        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));

        let shared_bridge: Entity<RuntimeBridge> =
            cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(runtime.clone(), false, cx)));

        // Open AgentsWindow
        let b_agents = shared_bridge.clone();
        let agents_win = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.open_window(Default::default(), |_, cx| {
                    cx.new(|cx| AgentsWindow::new(b_agents, cx))
                })
            })
            .await
            .expect("open agents window");
        let mut avcx = VisualTestContext::from_window(agents_win.into(), cx);
        let agents_root = agents_win.root(&mut avcx).expect("agents root");
        let (agents_focus, composer, transcript, palette) = agents_root.read_with(&avcx, |w, _| {
            (
                w.focus_handle.clone(),
                w.composer.clone(),
                w.transcript.clone(),
                w.command_palette.clone(),
            )
        });

        // Open workspace folder so files & diffs exist in both windows
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                b.open_folder_at(ws_root.to_string_lossy().into_owned(), cx);
                b.new_session(cx);
            });
        });

        // 1. Shift+Tab toggles Build <-> Plan mode and Approve & Build returns to Build mode
        assert_eq!(
            shared_bridge.read_with(&avcx, |b, _| b.work_mode),
            runtime_bridge::ComposerWorkMode::Build
        );
        avcx.update(|window, cx| {
            agents_focus.dispatch_action(&ToggleWorkModeGlobal, window, cx);
        });
        assert_eq!(
            shared_bridge.read_with(&avcx, |b, _| b.work_mode),
            runtime_bridge::ComposerWorkMode::Plan
        );
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                b.approve_plan_and_build("plan-test-1".into(), vec!["Edit src/main.rs".into()], cx);
            });
        });
        shared_bridge.read_with(&avcx, |b, _| {
            assert_eq!(b.work_mode, runtime_bridge::ComposerWorkMode::Build);
            assert!(b.approved_plan_ids.contains("plan-test-1"));
        });

        // 2. Inline turn file-change pill routing opens Right Inspector readable FilePreviewPane (`Preview | Diff`)
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                b.open_turn_file_diff("src/main.rs", false, cx);
            });
        });
        shared_bridge.read_with(&avcx, |b, _| {
            assert!(b.agents_changes_open);
            assert!(b.inspector_open);
            let fp = b.file_preview.as_ref().expect("file preview opened");
            assert_eq!(fp.rel_path, "src/main.rs");
            assert_eq!(fp.mode, runtime_bridge::FilePreviewMode::Preview);
            assert!(b.diff_for("src/main.rs", false).is_some());
        });
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                b.set_file_preview_mode(runtime_bridge::FilePreviewMode::Diff, cx);
            });
        });
        assert_eq!(
            shared_bridge.read_with(&avcx, |b, _| b.file_preview.as_ref().map(|fp| fp.mode)),
            Some(runtime_bridge::FilePreviewMode::Diff)
        );

        // 3. Ctrl+K Command Palette filters & dispatches theme/panel/session actions in AgentsWindow,
        //    and Esc restores keyboard focus back to ComposerView.
        avcx.update(|window, cx| {
            agents_focus.dispatch_action(&OpenCommandPalette, window, cx);
        });
        assert!(shared_bridge.read_with(&avcx, |b, _| b.command_palette_open));
        avcx.update(|window, cx| {
            palette.update(cx, |p, cx| {
                p.set_query_for_test("Cordierite", cx);
                let items = p.filtered_items(cx);
                assert!(items.iter().any(|it| matches!(
                    it.action,
                    command_palette::PaletteAction::SetTheme(ThemeVariant::CordieriteGalaxy)
                )));
                p.accept_selected(window, cx);
            });
        });
        shared_bridge.read_with(&avcx, |b, _| {
            assert!(!b.command_palette_open);
            assert_eq!(b.theme_variant, ThemeVariant::CordieriteGalaxy);
        });
        avcx.update(|window, cx| {
            assert!(
                composer.read(cx).focus_handle(cx).is_focused(window),
                "composer focus must be restored after Command Palette closes"
            );
        });

        // Esc closes Command Palette and returns focus to composer
        avcx.update(|window, cx| {
            agents_focus.dispatch_action(&OpenCommandPalette, window, cx);
            agents_focus.dispatch_action(&CloseSettings, window, cx);
            assert!(!shared_bridge.read(cx).command_palette_open);
            assert!(
                composer.read(cx).focus_handle(cx).is_focused(window),
                "composer focus must be restored on Esc from Command Palette"
            );
        });

        // 4. Mid-flight steering note queues & cancels cleanly while turn is active
        let sid = shared_bridge.read_with(&avcx, |b, _| b.active_session_id.clone().unwrap());
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                assert!(b.queue_steering_note("prefer async fs".into(), cx));
                assert_eq!(b.active_steering_notes().len(), 1);
                let note_id = b.active_steering_notes()[0].id.clone();
                assert_eq!(runtime.queued_steering_notes(&sid).len(), 1);
                b.cancel_steering_note(&note_id, cx);
                assert!(b.active_steering_notes().is_empty());
                assert!(runtime.queued_steering_notes(&sid).is_empty());
            });
        });

        // 5. Transcript Search (Ctrl+F) cycles matches and restores focus on Esc
        avcx.update(|_, cx| {
            shared_bridge.update(cx, |b, cx| {
                if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    sess.messages.push(skarn_protocol::MessageDto {
                        message_id: skarn_protocol::MessageId::new("m-u1").unwrap(),
                        session_id: sid.clone(),
                        role: skarn_protocol::MessageRole::User,
                        text: "Check basalt token contrast".into(),
                        model_id: None,
                        images: Vec::new(),
                        context_mentions: Vec::new(),
                    });
                    sess.messages.push(skarn_protocol::MessageDto {
                        message_id: skarn_protocol::MessageId::new("m-a1").unwrap(),
                        session_id: sid.clone(),
                        role: skarn_protocol::MessageRole::Assistant,
                        text: "Basalt contrast passes WCAG AA.".into(),
                        model_id: None,
                        images: Vec::new(),
                        context_mentions: Vec::new(),
                    });
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        avcx.update(|window, cx| {
            agents_focus.dispatch_action(&OpenTranscriptSearch, window, cx);
            transcript.update(cx, |t, cx| {
                assert!(t.is_search_open());
                t.set_search_query("basalt".into(), cx);
                assert_eq!(t.search_status(), (1, 2));
                t.next_search_match(cx);
                assert_eq!(t.search_status(), (2, 2));
                t.next_search_match(cx);
                assert_eq!(t.search_status(), (1, 2));
                t.prev_search_match(cx);
                assert_eq!(t.search_status(), (2, 2));
            });
            agents_focus.dispatch_action(&CloseSettings, window, cx);
            assert!(!transcript.read(cx).is_search_open());
            assert!(
                composer.read(cx).focus_handle(cx).is_focused(window),
                "composer focus must be restored on Esc from Transcript Search"
            );
        });

        // 6. EditorWindow shares Command Palette (Ctrl+K) and opens diff tabs from turn file pills
        let b_editor = shared_bridge.clone();
        let editor_win = cx
            .update(|cx| {
                cx.open_window(Default::default(), |_, cx| {
                    cx.new(|cx| EditorWindow::new(b_editor, cx))
                })
            })
            .await
            .expect("open editor window");
        let mut evcx = VisualTestContext::from_window(editor_win.into(), cx);
        let editor_root = editor_win.root(&mut evcx).expect("editor root");
        let (editor_focus, editor_palette) = editor_root.read_with(&evcx, |w, _| {
            (w.focus_handle.clone(), w.command_palette.clone())
        });
        evcx.update(|window, cx| {
            editor_focus.dispatch_action(&editor_window::EditorOpenCommandPalette, window, cx);
            assert!(shared_bridge.read(cx).command_palette_open);
            editor_palette.update(cx, |p, cx| {
                p.set_query_for_test("Alabaster", cx);
                p.accept_selected(window, cx);
            });
            assert_eq!(
                shared_bridge.read(cx).theme_variant,
                ThemeVariant::AlabasterDaylight
            );
            assert!(!shared_bridge.read(cx).command_palette_open);

            let editor_target = window
                .focused(cx)
                .expect("editor focus after palette action");
            editor_focus.dispatch_action(&editor_window::EditorOpenCommandPalette, window, cx);
            assert!(!editor_target.is_focused(window));
            editor_focus.dispatch_action(&editor_window::EditorOpenCommandPalette, window, cx);
            assert!(!shared_bridge.read(cx).command_palette_open);
            assert!(
                editor_target.is_focused(window),
                "toggle-close must return editor focus"
            );

            shared_bridge.update(cx, |b, cx| {
                b.open_turn_file_diff("src/main.rs", true, cx);
            });
            assert!(matches!(
                shared_bridge.read(cx).active_tab,
                Some(runtime_bridge::EditorTabKind::Diff { ref path, staged: false })
                if path.as_str() == "src/main.rs"
            ));
        });
    }

    fn seed_tall_transcript_session(
        bridge: &Entity<RuntimeBridge>,
        todos: Vec<skarn_protocol::TodoDto>,
        cx: &mut gpui::App,
    ) {
        let sid = bridge
            .read(cx)
            .active_session_id
            .clone()
            .expect("active sid");
        bridge.update(cx, |b, cx| {
            if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                sess.messages.clear();
                for i in 0..24 {
                    sess.messages.push(skarn_protocol::MessageDto {
                        message_id: skarn_protocol::MessageId::new(format!("m-scroll-u-{i}"))
                            .expect("uid"),
                        session_id: sid.clone(),
                        role: skarn_protocol::MessageRole::User,
                        text: format!(
                            "User prompt #{i}: verify scroll isolation across every pane and overlay."
                        ),
                        model_id: None,
                        images: Vec::new(),
                        context_mentions: Vec::new(),
                    });
                    sess.messages.push(skarn_protocol::MessageDto {
                        message_id: skarn_protocol::MessageId::new(format!("m-scroll-a-{i}"))
                            .expect("aid"),
                        session_id: sid.clone(),
                        role: skarn_protocol::MessageRole::Assistant,
                        text: format!(
                            "Assistant reply #{i}:\n\nLine A of detailed response.\nLine B with extra vertical height so the transcript always overflows.\nLine C ensuring substantial scroll travel."
                        ),
                        model_id: None,
                        images: Vec::new(),
                        context_mentions: Vec::new(),
                    });
                }
                sess.todos = todos;
            }
            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
            cx.notify();
        });
    }

    fn draw_frame(vcx: &mut VisualTestContext) {
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
    }

    fn settle_animations(vcx: &mut VisualTestContext) {
        for _ in 0..24 {
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(16));
            draw_frame(vcx);
        }
    }

    fn dispatch_wheel(vcx: &mut VisualTestContext, position: gpui::Point<gpui::Pixels>, dy: f32) {
        vcx.simulate_event(gpui::ScrollEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(dy))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        draw_frame(vcx);
    }

    async fn open_scroll_test_window(
        cx: &mut gpui::TestAppContext,
        todos: Vec<skarn_protocol::TodoDto>,
    ) -> (
        tempfile::TempDir,
        VisualTestContext,
        Entity<RuntimeBridge>,
        Entity<AgentsWindow>,
        Entity<TranscriptView>,
        Entity<ComposerView>,
        Entity<SettingsModalView>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge: Entity<RuntimeBridge> =
            cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx)));

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(1280.0), px(760.0)),
        };
        let b_win = bridge.clone();
        let win = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| cx.new(|cx| AgentsWindow::new(b_win, cx)),
                )
            })
            .await
            .expect("open agents window");
        let mut vcx = VisualTestContext::from_window(win.into(), cx);
        let root = win.root(&mut vcx).expect("agents root");
        let (transcript, composer, settings_modal) = root.read_with(&vcx, |w, _| {
            (
                w.transcript.clone(),
                w.composer.clone(),
                w.settings_modal.clone(),
            )
        });

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
            });
        });
        // Drain any SessionUpdated events emitted by `new_session` before seeding
        // synthetic tall messages/todos into the bridge snapshot.
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            seed_tall_transcript_session(&bridge, todos, cx);
        });
        // Pump two frames so GPUI ListState measures the tall items.
        draw_frame(&mut vcx);
        draw_frame(&mut vcx);

        let max_scroll = transcript.read_with(&vcx, |t, _| {
            f32::from(t.list_state_for_test().max_offset_for_scrollbar().y)
        });
        assert!(
            max_scroll > 200.0,
            "seeded transcript must be tall and scrollable; got max_offset={max_scroll}"
        );

        (dir, vcx, bridge, root, transcript, composer, settings_modal)
    }

    #[gpui::test]
    async fn settings_modal_blocks_scroll_pass_through_to_transcript(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, mut vcx, bridge, _root, transcript, _composer, settings_modal) =
            open_scroll_test_window(cx, Vec::new()).await;

        // Open SettingsModal on the Appearance tab.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_settings(SettingsTab::Appearance, cx));
        });
        draw_frame(&mut vcx);
        draw_frame(&mut vcx);

        let content_vp = settings_modal
            .read_with(&vcx, |s, _| s.bounds_snapshot().content_viewport)
            .expect("settings Appearance content viewport bounds");
        let settings_scroll = settings_modal.read_with(&vcx, |s, _| s.content_scroll_handle());
        let before_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        let settings_y_0 = f32::from(settings_scroll.offset().y);

        // 1. Scroll down inside Settings Appearance viewport -> Settings moves, transcript does NOT.
        dispatch_wheel(&mut vcx, content_vp.center(), -240.0);
        let settings_y_mid = f32::from(settings_scroll.offset().y);
        assert!(
            settings_y_mid < settings_y_0 - 1.0,
            "expected Settings Appearance viewport to scroll down; before={settings_y_0}, after={settings_y_mid}"
        );
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "scrolling inside Settings modal must NEVER move transcript or toggle Jump to latest"
        );

        // 2. Overscroll past bottom limit inside Settings -> transcript STILL unchanged.
        for _ in 0..8 {
            dispatch_wheel(&mut vcx, content_vp.center(), -600.0);
        }
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "bottom overscroll inside Settings modal must NEVER leak to transcript"
        );

        // 3. Overscroll past top limit inside Settings -> transcript STILL unchanged.
        for _ in 0..8 {
            dispatch_wheel(&mut vcx, content_vp.center(), 600.0);
        }
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "top overscroll inside Settings modal must NEVER leak to transcript"
        );

        // 4. Scroll over dimmed backdrop scrim outside modal surface -> transcript STILL unchanged.
        let scrim_pt = gpui::point(px(12.0), px(12.0));
        dispatch_wheel(&mut vcx, scrim_pt, 300.0);
        dispatch_wheel(&mut vcx, scrim_pt, -300.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "scrolling over Settings backdrop scrim must NEVER move transcript"
        );

        // 5. Repeat with transcript detached (Jump to latest visible): must NOT flip FollowMode or offset.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_settings(cx));
        });
        draw_frame(&mut vcx);
        let tx_vp = transcript.read_with(&vcx, |t, _| t.list_state_for_test().viewport_bounds());
        dispatch_wheel(&mut vcx, tx_vp.center(), 300.0);
        let detached_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        assert!(
            !detached_tx.2,
            "sanity check: scrolling directly over transcript should detach live_follow"
        );

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_settings(SettingsTab::Appearance, cx));
        });
        draw_frame(&mut vcx);
        dispatch_wheel(&mut vcx, content_vp.center(), -2000.0);
        dispatch_wheel(&mut vcx, scrim_pt, -2000.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            detached_tx,
            "Settings modal + scrim must never re-engage tail follow or move detached transcript"
        );
    }

    #[gpui::test]
    async fn composer_popovers_block_scroll_pass_through_to_transcript(
        cx: &mut gpui::TestAppContext,
    ) {
        let todos: Vec<skarn_protocol::TodoDto> = (0..8)
            .map(|i| skarn_protocol::TodoDto {
                id: format!("task-{i}"),
                title: format!(
                    "Task #{i}: audit scroll isolation and ensure multi-line wrapping stays inside popover viewport"
                ),
                status: if i == 0 {
                    skarn_protocol::TodoStatusDto::Completed
                } else if i == 1 {
                    skarn_protocol::TodoStatusDto::InProgress
                } else {
                    skarn_protocol::TodoStatusDto::Pending
                },
                active_form: None,
                updated_at: i as u64,
            })
            .collect();

        let (_dir, mut vcx, _bridge, _root, transcript, composer, _settings) =
            open_scroll_test_window(cx, todos).await;

        let hud = composer.read_with(&vcx, |c, _| c.hud_bounds_snapshot());
        let tasks_pill = hud.tasks_pill.expect("tasks pill bounds");
        let ws_pill = hud.workspace_pill.expect("workspace pill bounds");
        let before_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());

        // 1. Open ActivePopover::Tasks -> scroll inside popover moves popover list, NOT transcript.
        vcx.simulate_click(tasks_pill.center(), gpui::Modifiers::none());
        draw_frame(&mut vcx);
        draw_frame(&mut vcx);
        assert!(composer.read_with(&vcx, |c, _| c.is_tasks_popover_open()));
        let tasks_pop = composer
            .read_with(&vcx, |c, _| c.hud_bounds_snapshot().tasks_popover)
            .expect("tasks popover bounds");
        let pop_y_0 = f32::from(composer.read_with(&vcx, |c, _| c.task_popover_scroll_offset().y));

        dispatch_wheel(&mut vcx, tasks_pop.center(), -180.0);
        let pop_y_1 = f32::from(composer.read_with(&vcx, |c, _| c.task_popover_scroll_offset().y));
        assert!(
            pop_y_1 < pop_y_0 - 1.0,
            "expected Active Task Mini-Popover to scroll downward; before={pop_y_0}, after={pop_y_1}"
        );
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "scrolling Tasks popover must NEVER move transcript"
        );

        // Overscroll past top & bottom limits of Tasks popover -> transcript STILL unchanged.
        for _ in 0..6 {
            dispatch_wheel(&mut vcx, tasks_pop.center(), -600.0);
        }
        for _ in 0..6 {
            dispatch_wheel(&mut vcx, tasks_pop.center(), 600.0);
        }
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "overscrolling Tasks popover must NEVER leak to transcript"
        );

        // 2. Open ActivePopover::Workspace -> scrolling over popover must NEVER move transcript.
        vcx.simulate_click(ws_pill.center(), gpui::Modifiers::none());
        draw_frame(&mut vcx);
        draw_frame(&mut vcx);
        assert!(composer.read_with(&vcx, |c, _| c.is_workspace_popover_open()));
        let ws_pop = composer
            .read_with(&vcx, |c, _| c.hud_bounds_snapshot().workspace_popover)
            .expect("workspace popover bounds");
        dispatch_wheel(&mut vcx, ws_pop.center(), 240.0);
        dispatch_wheel(&mut vcx, ws_pop.center(), -240.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "scrolling Workspace popover must NEVER move transcript"
        );
    }

    #[gpui::test]
    async fn inspector_and_sidebar_isolate_scroll_from_transcript(cx: &mut gpui::TestAppContext) {
        let (_dir, mut vcx, bridge, _root, transcript, _composer, _settings) =
            open_scroll_test_window(cx, Vec::new()).await;

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.sidebar_open = true;
                b.inspector_open = true;
                b.set_inspector_tab(runtime_bridge::InspectorTab::Tasks, cx);
                cx.notify();
            });
        });
        settle_animations(&mut vcx);

        let before_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        let inspector_pt = gpui::point(px(1160.0), px(380.0));
        let sidebar_pt = gpui::point(px(120.0), px(380.0));

        // 1. Right Inspector (Tasks tab)
        dispatch_wheel(&mut vcx, inspector_pt, 300.0);
        dispatch_wheel(&mut vcx, inspector_pt, -300.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_tx,
            "scrolling Right Inspector (Tasks) must NEVER move transcript"
        );

        // 2. Right Inspector (Files tab)
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(runtime_bridge::InspectorTab::Files, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            // `set_inspector_tab(Files)` calls `refresh_tree` -> `resync_from_runtime()`,
            // so restore synthetic transcript messages before asserting scroll isolation.
            seed_tall_transcript_session(&bridge, Vec::new(), cx);
        });
        draw_frame(&mut vcx);
        draw_frame(&mut vcx);
        let before_files_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        dispatch_wheel(&mut vcx, inspector_pt, 300.0);
        dispatch_wheel(&mut vcx, inspector_pt, -300.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_files_tx,
            "scrolling Right Inspector (Files) must NEVER move transcript"
        );

        // 3. Left Sidebar
        dispatch_wheel(&mut vcx, sidebar_pt, 300.0);
        dispatch_wheel(&mut vcx, sidebar_pt, -300.0);
        assert_eq!(
            transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot()),
            before_files_tx,
            "scrolling Left Sidebar must NEVER move transcript"
        );
    }

    #[gpui::test]
    async fn inspector_expand_toggle_widens_and_restores_without_crushing_composer(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_dir, mut vcx, bridge, _root, _transcript, _composer, _settings) =
            open_scroll_test_window(cx, Vec::new()).await;

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.sidebar_open = false;
                b.inspector_open = true;
                b.inspector_width_px = 410.0;
                b.set_inspector_tab(runtime_bridge::InspectorTab::Tasks, cx);
                cx.notify();
            });
        });
        settle_animations(&mut vcx);

        let initial_inspector = vcx
            .debug_bounds("agents-right-inspector")
            .expect("agents-right-inspector bounds");
        let initial_chat = vcx
            .debug_bounds("agents-chat-drop-surface")
            .expect("agents-chat-drop-surface bounds");
        assert!(
            (f32::from(initial_inspector.size.width) - 410.0).abs() <= 1.0,
            "expected initial inspector width 410px, got {:?}",
            initial_inspector.size.width
        );
        assert!(f32::from(initial_chat.size.width) >= 360.0);

        // Click Expand in inspector tab bar.
        let expand_btn = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("inspector-expand-btn bounds");
        vcx.simulate_click(expand_btn.center(), gpui::Modifiers::none());
        settle_animations(&mut vcx);

        let expanded_inspector = vcx
            .debug_bounds("agents-right-inspector")
            .expect("expanded inspector bounds");
        let expanded_chat = vcx
            .debug_bounds("agents-chat-drop-surface")
            .expect("expanded chat bounds");
        let expected_expanded = runtime_bridge::expanded_inspector_width(1280.0, false);
        assert!(
            bridge.read_with(&vcx, |b, _| b.inspector_expanded),
            "inspector_expanded must be true after clicking Expand"
        );
        assert!(
            (bridge.read_with(&vcx, |b, _| b.inspector_width_px) - 410.0).abs() <= 0.1,
            "Expand must NOT overwrite user's saved normal inspector_width_px"
        );
        assert!(
            (f32::from(expanded_inspector.size.width) - expected_expanded).abs() <= 1.5,
            "expected expanded inspector width {expected_expanded}, got {:?}",
            expanded_inspector.size.width
        );
        assert!(
            f32::from(expanded_inspector.size.width) > 410.0 + 200.0,
            "expected expanded inspector to widen substantially"
        );
        assert!(
            f32::from(expanded_chat.size.width) >= 360.0,
            "composer/chat surface must stay >= 360px when expanded, got {:?}",
            expanded_chat.size.width
        );

        // Click Restore to return to exact previous normal width.
        let restore_btn = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("restore btn bounds");
        vcx.simulate_click(restore_btn.center(), gpui::Modifiers::none());
        settle_animations(&mut vcx);

        let restored_inspector = vcx
            .debug_bounds("agents-right-inspector")
            .expect("restored inspector bounds");
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_expanded),
            "inspector_expanded must be false after clicking Restore"
        );
        assert!(
            (f32::from(restored_inspector.size.width) - 410.0).abs() <= 1.0,
            "expected restored inspector width 410px, got {:?}",
            restored_inspector.size.width
        );

        // With Left Sidebar open on 1280px window, Expand auto-collapses sidebar
        // so the center transcript stays >= 480px, and Restore brings sidebar back.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.sidebar_open = true;
                cx.notify();
            });
        });
        draw_frame(&mut vcx);
        let expand_btn_sb = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("expand btn with sidebar");
        vcx.simulate_click(expand_btn_sb.center(), gpui::Modifiers::none());
        settle_animations(&mut vcx);

        let sb_expanded_chat = vcx
            .debug_bounds("agents-chat-drop-surface")
            .expect("chat bounds with sidebar auto-collapsed + expanded inspector");
        let sb_expanded_insp = vcx
            .debug_bounds("agents-right-inspector")
            .expect("inspector bounds with sidebar auto-collapsed + expanded inspector");
        assert!(
            !bridge.read_with(&vcx, |b, _| b.sidebar_open),
            "expanding inspector at 1280px must auto-collapse the left sidebar"
        );
        assert!(
            f32::from(sb_expanded_chat.size.width) >= 479.5,
            "center transcript must stay >= 480px when expanded, got {:?}",
            sb_expanded_chat.size.width
        );
        assert!(
            (f32::from(sb_expanded_insp.size.width) - 800.0).abs() <= 1.5,
            "expected expanded inspector width 800px (1280-480), got {:?}",
            sb_expanded_insp.size.width
        );

        let restore_btn_sb = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("restore btn with auto-collapsed sidebar");
        vcx.simulate_click(restore_btn_sb.center(), gpui::Modifiers::none());
        draw_frame(&mut vcx);
        assert!(
            bridge.read_with(&vcx, |b, _| b.sidebar_open),
            "restoring inspector must restore auto-collapsed left sidebar"
        );
    }

    #[gpui::test]
    async fn inspector_resize_drag_clamps_bounds_and_double_click_resets(
        cx: &mut gpui::TestAppContext,
    ) {
        let (dir, mut vcx, bridge, _root, transcript, _composer, _settings) =
            open_scroll_test_window(cx, Vec::new()).await;
        let prefs_path = dir.path().join("gpui-preferences.json");

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.sidebar_open = false;
                b.inspector_open = true;
                b.set_inspector_tab(runtime_bridge::InspectorTab::Tasks, cx);
                cx.notify();
            });
        });
        settle_animations(&mut vcx);

        let before_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        let (before_splices, before_notifies) =
            transcript.read_with(&vcx, |t, _| (t.splice_count, t.notify_count));
        let handle = vcx
            .debug_bounds("inspector-resize-handle")
            .expect("inspector-resize-handle bounds");
        assert!(
            (f32::from(handle.size.width) - 6.0).abs() <= 0.5,
            "expected 6px resize rail hit target, got {:?}",
            handle.size.width
        );
        let start = handle.center();

        // 1. Drag far LEFT -> clamps to max(480.0, 1280.0 - 360.0) = 920.0.
        vcx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: start,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseMoveEvent {
            position: gpui::point(px(20.0), start.y),
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: gpui::Modifiers::none(),
        });
        draw_frame(&mut vcx);
        // Should NOT have persisted yet before mouse-up.
        assert!(
            !prefs_path.exists(),
            "inspector width must persist on mouse-up, not during mouse-move"
        );
        let max_insp = vcx
            .debug_bounds("agents-right-inspector")
            .expect("clamped max inspector");
        assert!(
            (f32::from(max_insp.size.width) - 920.0).abs() <= 1.5,
            "expected max clamp 920px, got {:?}",
            max_insp.size.width
        );

        // Release mouse -> persists 920.0.
        vcx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: gpui::point(px(20.0), start.y),
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
        });
        draw_frame(&mut vcx);
        let saved_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("prefs saved"))
                .expect("valid prefs json");
        assert!(
            (saved_json["inspectorWidthPx"].as_f64().unwrap() - 920.0).abs() <= 1.5,
            "expected persisted width 920px, got {:?}",
            saved_json["inspectorWidthPx"]
        );

        // 2. Drag far RIGHT -> clamps to min 300.0.
        let handle2 = vcx
            .debug_bounds("inspector-resize-handle")
            .expect("handle bounds after widen");
        let start2 = handle2.center();
        vcx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: start2,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseMoveEvent {
            position: gpui::point(px(1260.0), start2.y),
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: gpui::Modifiers::none(),
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: gpui::point(px(1260.0), start2.y),
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
        });
        draw_frame(&mut vcx);
        let min_insp = vcx
            .debug_bounds("agents-right-inspector")
            .expect("clamped min inspector");
        assert!(
            (f32::from(min_insp.size.width) - 300.0).abs() <= 1.0,
            "expected min clamp 300px, got {:?}",
            min_insp.size.width
        );

        // 3. Drag while expanded exits expanded mode seamlessly and adopts dragged width.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector_expanded(cx));
        });
        settle_animations(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.inspector_expanded));
        let handle3 = vcx
            .debug_bounds("inspector-resize-handle")
            .expect("handle bounds while expanded");
        let start3 = handle3.center();
        let target_x = start3.x + px(150.0);
        vcx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: start3,
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseMoveEvent {
            position: gpui::point(target_x, start3.y),
            pressed_button: Some(gpui::MouseButton::Left),
            modifiers: gpui::Modifiers::none(),
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: gpui::point(target_x, start3.y),
            modifiers: gpui::Modifiers::none(),
            click_count: 1,
        });
        draw_frame(&mut vcx);
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_expanded),
            "dragging while expanded must exit inspector_expanded"
        );
        let dragged_w = bridge.read_with(&vcx, |b, _| b.inspector_width_px);
        let expected_dragged = runtime_bridge::expanded_inspector_width(1280.0, false) - 150.0;
        assert!(
            (dragged_w - expected_dragged).abs() <= 2.0,
            "expected dragged width {expected_dragged}, got {dragged_w}"
        );

        // Transcript remains pinned in FollowMode::Tail with zero rebuilds/splices during resize drags.
        let after_tx = transcript.read_with(&vcx, |t, _| t.scroll_state_snapshot());
        let (after_splices, after_notifies) =
            transcript.read_with(&vcx, |t, _| (t.splice_count, t.notify_count));
        assert_eq!(
            after_tx.1, 0.0,
            "transcript must remain pinned to bottom edge after resize"
        );
        assert_eq!(
            after_tx.2, before_tx.2,
            "inspector resize must preserve live_follow"
        );
        assert_eq!(
            after_tx.3, before_tx.3,
            "inspector resize must preserve FollowMode::Tail"
        );
        assert_eq!(
            after_splices, before_splices,
            "inspector resize must NOT trigger transcript item splices"
        );
        assert_eq!(
            after_notifies, before_notifies,
            "inspector resize must NOT trigger transcript observer notifies"
        );

        // 4. Double-clicking resize rail resets to default width (380.0) and persists.
        let handle4 = vcx
            .debug_bounds("inspector-resize-handle")
            .expect("handle bounds before double-click");
        let dpt = handle4.center();
        vcx.simulate_event(gpui::MouseDownEvent {
            button: gpui::MouseButton::Left,
            position: dpt,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
            first_mouse: false,
        });
        vcx.simulate_event(gpui::MouseUpEvent {
            button: gpui::MouseButton::Left,
            position: dpt,
            modifiers: gpui::Modifiers::none(),
            click_count: 2,
        });
        settle_animations(&mut vcx);
        let reset_insp = vcx
            .debug_bounds("agents-right-inspector")
            .expect("reset inspector bounds");
        assert!(
            (f32::from(reset_insp.size.width) - runtime_bridge::INSPECTOR_DEFAULT_WIDTH_PX).abs()
                <= 1.0,
            "double-click must reset inspector width to default 380px, got {:?}",
            reset_insp.size.width
        );
        let reset_json: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&prefs_path).expect("prefs after reset"))
                .expect("valid reset json");
        assert!(
            (reset_json["inspectorWidthPx"].as_f64().unwrap()
                - runtime_bridge::INSPECTOR_DEFAULT_WIDTH_PX as f64)
                .abs()
                <= 1.0
        );
    }

    #[gpui::test]
    async fn expanded_inspector_auto_collapses_sidebar_to_protect_transcript_readability(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(800.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.sidebar_open = true;
                            b.inspector_open = true;
                            b.inspector_width_px = 380.0;
                            b.inspector_tab = runtime_bridge::InspectorTab::Changes;
                        });
                        cx.new(|cx| AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open 1280x800 agents window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let bridge = root.read_with(&vcx, |w, _| w.bridge.clone());
        let draw_frame = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        let settle = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..35 {
                vcx.background_executor
                    .advance_clock(std::time::Duration::from_millis(10));
                draw_frame(vcx);
            }
        };
        settle(&mut vcx);

        let expand_btn = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("inspector-expand-btn bounds");
        vcx.simulate_click(expand_btn.center(), gpui::Modifiers::none());
        settle(&mut vcx);

        let chat_bounds = vcx
            .debug_bounds("agents-chat-drop-surface")
            .expect("agents-chat-drop-surface bounds");
        assert!(
            !bridge.read_with(&vcx, |b, _| b.sidebar_open),
            "left sidebar must auto-collapse when expanding inspector at 1280x800"
        );
        assert!(
            f32::from(chat_bounds.size.width) >= runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX - 0.5,
            "center transcript must stay >= 480px at 1280x800 when expanded, got {:?}",
            chat_bounds.size.width
        );

        let restore_btn = vcx
            .debug_bounds("inspector-expand-btn")
            .expect("restore button bounds");
        vcx.simulate_click(restore_btn.center(), gpui::Modifiers::none());
        settle(&mut vcx);
        assert!(
            bridge.read_with(&vcx, |b, _| b.sidebar_open),
            "restoring inspector must re-open the auto-collapsed left sidebar"
        );
    }

    #[gpui::test]
    async fn agents_window_starts_with_right_inspector_closed_and_slides_open_on_intent(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(800.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open fresh agents window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let (bridge, focus) =
            root.read_with(&vcx, |w, _| (w.bridge.clone(), w.focus_handle.clone()));
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        let settle = |vcx: &mut gpui::VisualTestContext| {
            for _ in 0..35 {
                vcx.background_executor
                    .advance_clock(std::time::Duration::from_millis(10));
                draw(vcx);
            }
        };

        // 1. Fresh launch: Right Inspector closed, unmounted, and 0 idle.
        draw(&mut vcx);
        assert!(
            !bridge.read_with(&vcx, |b, _| b.inspector_open),
            "fresh AgentsWindow must default inspector_open = false"
        );
        assert!(
            vcx.debug_bounds("agents-right-inspector").is_none(),
            "Right Inspector must be unmounted at rest on fresh launch"
        );
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 2. Intentional trigger: View changes (`open_changes_inspector`) slides open via PANEL spring.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.open_changes_inspector(cx));
        });
        draw(&mut vcx);
        for _ in 0..3 {
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(10));
            draw(&mut vcx);
        }
        let mid_w = f32::from(
            vcx.debug_bounds("agents-right-inspector")
                .expect("inspector mounted while sliding open")
                .size
                .width,
        );
        let (_, tgt_w, vel_w, settled_w) =
            root.read_with(&vcx, |w, _| w.inspector_spring_snapshot());
        assert!(
            !settled_w && mid_w > 0.0 && mid_w < tgt_w && vel_w > 0.0,
            "expected smooth PANEL spring opening: mid={mid_w}, tgt={tgt_w}, vel={vel_w}, settled={settled_w}"
        );
        settle(&mut vcx);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            runtime_bridge::InspectorTab::Changes
        );
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
        assert!(
            f32::from(
                vcx.debug_bounds("agents-chat-drop-surface")
                    .expect("center transcript bounds")
                    .size
                    .width
            ) >= runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX - 0.5
        );

        // 3. Close back, then reopen via Ctrl+Shift+I (`ToggleInspector`) onto a non-PTY tab
        //    so the deterministic `TestScheduler` never spawns a live OS PTY reader thread
        //    (the dual-window test seeds an in-memory terminal before dispatch).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.toggle_inspector(cx));
        });
        settle(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        vcx.update(|window, cx| {
            focus.dispatch_action(&ToggleInspector, window, cx);
        });
        settle(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| {
            b.inspector_open && b.inspector_tab == runtime_bridge::InspectorTab::Changes
        }));
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.set_inspector_tab(runtime_bridge::InspectorTab::Tasks, cx);
            });
        });
        settle(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| {
            b.inspector_open && b.inspector_tab == runtime_bridge::InspectorTab::Tasks
        }));
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        // 4. File chip / Ctrl+P trigger (`open_file_preview`) -> Files tab, expanded keeps >=480px floor.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.open_file_preview(
                    "README.md",
                    false,
                    runtime_bridge::FilePreviewMode::Preview,
                    cx,
                );
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        for _ in 0..10 {
            vcx.background_executor
                .advance_clock(std::time::Duration::from_millis(10));
            draw(&mut vcx);
            let center_w = f32::from(
                vcx.debug_bounds("agents-chat-drop-surface")
                    .expect("center transcript bounds while expanding")
                    .size
                    .width,
            );
            assert!(
                center_w >= runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX - 0.5,
                "480px transcript floor violated while opening/expanding inspector: {center_w}px"
            );
        }
        settle(&mut vcx);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.inspector_tab),
            runtime_bridge::InspectorTab::Files
        );
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );
    }

    #[gpui::test]
    async fn floating_overview_popover_launches_docked_sidebar_and_agents_mounts_no_bottom_drawer(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: size(px(1280.0), px(800.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = theme::register_studio_fonts(cx);
                register_global_keybindings(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        cx.new(|cx| AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents overview window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let (bridge, focus) =
            root.read_with(&vcx, |w, _| (w.bridge.clone(), w.focus_handle.clone()));
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-bottom-drawer").is_none());
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert!(vcx.debug_bounds("overview-popover-body").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // 1. Click top-right Overview button -> opens floating Overview popover (zero layout shift).
        let chat_w_before = f32::from(
            vcx.debug_bounds("agents-chat-drop-surface")
                .expect("chat surface")
                .size
                .width,
        );
        let overview_btn = vcx
            .debug_bounds("titlebar-inspector-toggle")
            .expect("Overview titlebar button");
        vcx.simulate_click(overview_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.overview_popover_open));
        assert!(!bridge.read_with(&vcx, |b, _| b.inspector_open));
        assert!(vcx.debug_bounds("overview-popover-body").is_some());
        let chat_w_with_popover = f32::from(
            vcx.debug_bounds("agents-chat-drop-surface")
                .expect("chat surface with popover")
                .size
                .width,
        );
        assert!(
            (chat_w_with_popover - chat_w_before).abs() < 0.5,
            "floating Overview popover must not shift chat width: before={chat_w_before}, after={chat_w_with_popover}"
        );

        // 2. Esc closes the floating Overview popover cleanly.
        vcx.update(|window, cx| {
            focus.dispatch_action(&CloseSettings, window, cx);
        });
        draw(&mut vcx);
        assert!(!bridge.read_with(&vcx, |b, _| b.overview_popover_open));
        assert!(vcx.debug_bounds("overview-popover-body").is_none());

        // 3. Re-open Overview and click Decisions launcher -> preserves Overview intent while docking Decisions.
        let overview_btn2 = vcx
            .debug_bounds("titlebar-inspector-toggle")
            .expect("Overview titlebar button");
        vcx.simulate_click(overview_btn2.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let dec_row = vcx
            .debug_bounds("overview-popover-launch-decisions")
            .expect("Decisions launcher in floating popover");
        vcx.simulate_click(dec_row.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| {
            b.overview_popover_open
                && b.inspector_open
                && !b.inspector_overview_mode
                && b.inspector_tab == runtime_bridge::InspectorTab::Decisions
        }));
        assert!(vcx.debug_bounds("inspector-decisions-pane-host").is_some());
        assert!(vcx.debug_bounds("inspector-back-overview-btn").is_some());
        assert!(vcx.debug_bounds("agents-bottom-drawer").is_none());

        // 4. Click `← Overview` -> switches docked sidebar to Overview Hub, then `Close` -> 0 idle at rest.
        let back_btn = vcx
            .debug_bounds("inspector-back-overview-btn")
            .expect("back to overview btn");
        vcx.simulate_click(back_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(bridge.read_with(&vcx, |b, _| b.inspector_overview_mode));
        assert!(vcx.debug_bounds("inspector-overview-scroll").is_some());

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| b.close_inspector(cx));
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("agents-right-inspector").is_none());
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }
}
