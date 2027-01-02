#[cfg(test)]
mod cases {
    use super::super::api_key::mask_key;
    use super::super::event_log::EVENT_RETENTION_CAP;
    use super::super::layout_lifecycle::{validate_external_url, ExternalUrlRejection};
    use super::super::settings_helpers::lsp_server_paths;
    use super::super::workflow_history::workflow_terminal_status;
    use super::super::workflow_stream::WorkflowHostBundle;
    use super::super::*;
    use crate::hot_exit;
    use skarn_protocol::{
        ApprovalId, BufferSnapshotDto, CommandResultDto, CoreInstanceId, DecisionCommandReplyDto,
        DecisionDto, DecisionProviderKindDto, EventEnvelope, FrontendCommand, FrontendEvent,
        GitCommandReplyDto, LayaLifecycleStateDto, LayaProfileDto, LayoutConstraintsDto, RegionId,
        RequestEnvelope, RequestId, SettingsPatchDto, SurfaceId, ToastDto, ToastSeverity,
        WorkflowSpecDto, WorkflowStatus, WorkspaceId, WorkspacePath, PROTOCOL_VERSION,
    };
    use skarn_settings::LayoutSettings;
    use skarn_workflow::{CommandOutput, GitCommit, GrepMatch, Host, HostError};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    use uuid::Uuid;

    /// A unique temp settings file per test Ã¢â‚¬â€ hermetic, never the real
    /// `%APPDATA%` profile (the settings crate's own test pattern).
    fn temp_settings_path(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "skarn-desktop-state-test-{label}-{}",
            std::process::id()
        ))
    }

    fn envelope(
        state: &SkarnRuntime,
        command: FrontendCommand,
    ) -> RequestEnvelope<FrontendCommand> {
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(WorkspaceId::new("no-workspace").expect("valid id")),
            core_instance_id: Some(state.core_instance_id()),
            request_id: RequestId::new("request-1").expect("valid id"),
            session_id: None,
            payload: command,
        }
    }

    fn toggle(surface: SurfaceId) -> FrontendCommand {
        FrontendCommand::ToggleSurface { surface }
    }

    /// The last recorded event's payload, for event-order assertions.
    fn last_event(state: &SkarnRuntime) -> EventEnvelope<FrontendEvent> {
        state
            .events_after(0)
            .pop()
            .expect("at least one event recorded")
    }

    fn layout(state: &SkarnRuntime) -> LayoutDto {
        state.layout.lock().expect("layout lock").clone()
    }

    // ------------------------------------------------------------------
    // Ã‚Â§2.2's toggle routing table.
    // ------------------------------------------------------------------

    #[cfg(unix)]
    #[test]
    fn recent_projects_preserve_distinct_posix_paths() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = tempfile::tempdir().unwrap();
        for name in ["Case", "case", "Case"] {
            state.record_recent_project(&dir.path().join(name));
        }
        let recent = state.recent_projects.lock().unwrap();
        assert_eq!(recent.len(), 2);
        assert!(recent[0].path.ends_with("/Case"));
        assert!(recent[1].path.ends_with("/case"));
    }

    #[test]
    fn toggle_table_routes_each_surface() {
        // Sidebar surfaces, from the default (open, activity_view = Files):
        // toggle(S) closes the sidebar when it already shows S, otherwise
        // switches to S; a closed sidebar opens on S. Three consecutive
        // toggles walk all three cases for every surface.
        for surface in [
            SurfaceId::Files,
            SurfaceId::Search,
            SurfaceId::Git,
            SurfaceId::Workflows,
        ] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let step = |state: &SkarnRuntime, expect_open: bool, note: &str| {
                state
                    .dispatch(envelope(state, toggle(surface)))
                    .expect("toggle succeeds");
                let after = layout(state);
                assert_eq!(
                    after.primary_sidebar_open, expect_open,
                    "{surface:?}: {note}"
                );
                assert_eq!(
                    after.activity_view, surface,
                    "{surface:?}: {note} keeps the view"
                );
            };
            if surface == SurfaceId::Files {
                // (a) open + same view Ã¢â€ â€™ closed.
                step(&state, false, "same-view open Ã¢â€ â€™ closed");
                // (c) closed Ã¢â€ â€™ open.
                step(&state, true, "closed Ã¢â€ â€™ open");
                // (a) again.
                step(&state, false, "same-view open Ã¢â€ â€™ closed (second lap)");
            } else {
                // (b) open + different view Ã¢â€ â€™ switched.
                step(&state, true, "different view Ã¢â€ â€™ switched");
                // (a) open + same view Ã¢â€ â€™ closed.
                step(&state, false, "same-view open Ã¢â€ â€™ closed");
                // (c) closed Ã¢â€ â€™ open.
                step(&state, true, "closed Ã¢â€ â€™ open");
            }
        }

        // Agent: flips the dock Ã¢â‚¬â€ from closed (the default) it opens, and
        // from open it closes.
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        assert!(layout(&state).agent_dock_open, "closed Ã¢â€ â€™ open");

        let mut settings = skarn_settings::Settings::default();
        settings.layout.agent_dock_open = true;
        let state = SkarnRuntime::with_settings(settings);
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        assert!(!layout(&state).agent_dock_open, "open Ã¢â€ â€™ closed");

        // Bottom-dock surfaces, from the default (closed, bottom_view =
        // Terminal): the same three cases.
        for surface in [SurfaceId::Problems, SurfaceId::Terminal] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let step = |state: &SkarnRuntime, expect_open: bool, note: &str| {
                state
                    .dispatch(envelope(state, toggle(surface)))
                    .expect("toggle succeeds");
                let after = layout(state);
                assert_eq!(after.bottom_dock_open, expect_open, "{surface:?}: {note}");
                assert_eq!(
                    after.bottom_view, surface,
                    "{surface:?}: {note} keeps the view"
                );
            };
            // (c) closed -> open on this view.
            step(&state, true, "closed -> open");
            // (a) open + same view -> closed.
            step(&state, false, "same-view open -> closed");
            // (c) closed -> open.
            step(&state, true, "closed -> open (second lap)");
        }
        // (b) open + different view -> switched.
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Problems)))
            .expect("open problems");
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Terminal)))
            .expect("switch to terminal");
        let after = layout(&state);
        assert!(after.bottom_dock_open, "different view stays open");
        assert_eq!(after.bottom_view, SurfaceId::Terminal);
    }

    #[test]
    fn every_accepted_toggle_emits_layout_changed_with_request_id() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        let event = last_event(&state);
        assert_eq!(event.request_id, Some(RequestId::new("request-1").unwrap()));
        match event.payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload, layout(&state), "the event carries the new layout");
            }
            other => panic!("expected WorkspaceLayoutChanged, got {other:?}"),
        }
    }

    // ------------------------------------------------------------------
    // ResizeRegion: clamp + no-op + closed regions.
    // ------------------------------------------------------------------

    #[test]
    fn resize_clamps_into_bounds_and_emits() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let result = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 9999.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(
            layout(&state).primary_sidebar_width_px,
            480.0,
            "clamped to max"
        );
        assert_eq!(
            result.layout.primary_sidebar_width_px, 480.0,
            "response carries it too"
        );
        match last_event(&state).payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload.primary_sidebar_width_px, 480.0);
            }
            other => panic!("expected WorkspaceLayoutChanged, got {other:?}"),
        }

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::AgentDock,
                    size_px: 100.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(layout(&state).agent_dock_width_px, 240.0, "clamped to min");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::BottomDock,
                    size_px: 0.0,
                },
            ))
            .expect("resize succeeds");
        assert_eq!(
            layout(&state).bottom_dock_height_px,
            120.0,
            "clamped to min"
        );
    }

    #[test]
    fn idempotent_resize_emits_no_event() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 480.0,
                },
            ))
            .expect("first resize succeeds");
        let events_before = state.events_after(0).len();
        assert_eq!(
            events_before, 1,
            "the changing resize emitted exactly one event"
        );

        // Same value Ã¢â€ â€™ success, no event (idempotent drag end).
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 480.0,
                },
            ))
            .expect("no-op resize still succeeds");
        assert_eq!(
            state.events_after(0).len(),
            events_before,
            "an idempotent drag end emits nothing"
        );

        // A value that clamps to the stored one is equally a no-op.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 90_000.0,
                },
            ))
            .expect("clamped no-op succeeds");
        assert_eq!(state.events_after(0).len(), events_before);
        assert_eq!(layout(&state).primary_sidebar_width_px, 480.0);
    }

    #[test]
    fn resizing_a_closed_region_is_allowed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        // Bottom dock is closed first-run; the size applies when it next opens.
        assert!(!layout(&state).bottom_dock_open);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::BottomDock,
                    size_px: 480.0,
                },
            ))
            .expect("resize succeeds");
        let after = layout(&state);
        assert!(!after.bottom_dock_open, "resize does not open the region");
        assert_eq!(after.bottom_dock_height_px, 480.0);
    }

    // ------------------------------------------------------------------
    // Envelope rejection (Ã‚Â§2.3 steps 1Ã¢â‚¬â€œ3) for the three Z2 commands.
    // ------------------------------------------------------------------

    #[test]
    fn z2_commands_reject_stale_envelopes() {
        for command in [
            toggle(SurfaceId::Agent),
            FrontendCommand::ResizeRegion {
                region: RegionId::AgentDock,
                size_px: 300.0,
            },
            FrontendCommand::SaveLayout,
        ] {
            let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
            let base = envelope(&state, command.clone());

            // (1) protocol version mismatch.
            let mut bad = base.clone();
            bad.protocol_version = PROTOCOL_VERSION + 1;
            let error = state.dispatch(bad).expect_err("version mismatch");
            assert_eq!(error.code, "protocol_version_mismatch");
            assert!(!error.retryable);

            // (2) stale core instance.
            let mut bad = base.clone();
            bad.core_instance_id = Some(CoreInstanceId::new("other-core").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale core");
            assert_eq!(error.code, "stale_core_instance");
            assert!(error.retryable);

            // (3a) wrong workspace id.
            let mut bad = base.clone();
            bad.workspace_id = Some(WorkspaceId::new("a-real-workspace").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale workspace");
            assert_eq!(error.code, "stale_workspace_or_session");

            // (3b) a session id present.
            let mut bad = base;
            bad.session_id = Some(skarn_protocol::SessionId::new("session-1").expect("valid id"));
            let error = state.dispatch(bad).expect_err("stale session");
            assert_eq!(error.code, "stale_workspace_or_session");

            // No mutation, no events on any rejection.
            assert_eq!(
                layout(&state),
                LayoutStore::load_layout(&skarn_settings::Settings::default()),
                "rejections never mutate the layout"
            );
            assert!(
                state.events_after(0).is_empty(),
                "rejections never record events"
            );
        }
    }

    #[test]
    fn commands_outside_z4_stay_unsupported() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::FindInBuffer {
                    buffer_id: skarn_protocol::BufferId::new("buf_test").expect("valid id"),
                    query: "fn".into(),
                    options: skarn_protocol::FindOptionsDto::default(),
                },
            ))
            .expect_err("in-buffer find is not a Z4 protocol command");
        assert_eq!(error.code, "unsupported_phase_slice");
        assert!(!error.retryable);
        assert!(state.events_after(0).is_empty());
    }

    #[test]
    fn settings_update_round_trips_to_disk_and_bootstrap_event() {
        let path = temp_settings_path("settings-update-round-trip");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        reduced_motion: Some(true),
                        theme: Some("light".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("settings update succeeds");

        assert!(returned.settings.reduced_motion);
        assert_eq!(returned.settings.theme, "light");
        assert!(state.bootstrap().settings.reduced_motion);
        assert_eq!(state.bootstrap().settings.theme, "light");

        let published = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BootstrapState(snapshot) => Some(snapshot.settings),
                _ => None,
            })
            .expect("the refreshed bootstrap is published");
        assert!(published.reduced_motion);
        assert_eq!(published.theme, "light");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.ui.reduce_motion);
        assert_eq!(persisted.ui.theme, "light");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn active_model_selection_updates_engine_settings_and_bootstrap() {
        let path = temp_settings_path("active-model-selection");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        state.sessions().set_models_and_connection(
            vec![skarn_ai::Model {
                id: "provider/new-model".into(),
                display_name: "New Model".into(),
                context_window: Some(32_000),
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: skarn_ai::ToolCapability::Supported,
                tool_support_status: skarn_ai::ToolSupportStatus::Verified,
                model_category: skarn_ai::ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: false,
                available: true,
                family: String::new(),
            }],
            skarn_protocol::ConnectionStatus::Connected,
            Some("provider/old-model".into()),
        );

        let canonical = state
            .set_active_model("provider/new-model")
            .expect("model selection succeeds");

        assert_eq!(canonical, "provider/new-model");
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("provider/new-model"),
            "the live request fallback follows the selection"
        );
        assert_eq!(
            state.bootstrap().active_model_id.as_deref(),
            Some("provider/new-model"),
            "the bootstrap reports the selected model"
        );
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            persisted.skarn.active_model.as_deref(),
            Some("provider/new-model"),
            "the selection is durable"
        );
        assert!(
            state.events_after(0).iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BootstrapState(snapshot)
                    if snapshot.active_model_id.as_deref() == Some("provider/new-model")
            )),
            "both windows receive the authoritative selection"
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn lsp_cannot_restart_against_the_outgoing_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.attach_workspace(dir.path().to_owned()).unwrap();
        state.trust.set_trusted(true);
        state.begin_workspace_switch();
        assert!(state.workspace_root_path().is_some());
        assert!(state.with_lsp_result(|_| ()).is_none());
        assert!(state.lsp.lock().unwrap().is_none());
    }

    #[test]
    fn rejected_patch_cannot_grant_workspace_trust_or_change_privacy() {
        let dir = tempfile::tempdir().unwrap();
        let state =
            SkarnRuntime::from_settings_path_without_keyring(dir.path().join("settings.json"));
        state.attach_workspace(dir.path().to_owned()).unwrap();
        assert!(!state.trust.is_trusted());
        let before = state.trust.global_local_only();
        let error = state
            .apply_settings_update(
                SettingsPatchDto {
                    workspace_trusted: Some(true),
                    local_only: Some(!before),
                    workspace_local_only: Some(true),
                    plane_install_root: Some("relative/install".into()),
                    ..Default::default()
                },
                None,
            )
            .unwrap_err();
        assert_eq!(error.code, "invalid_install_dir");
        assert!(!state.trust.is_trusted());
        assert_eq!(state.trust.global_local_only(), before);
        assert_eq!(state.trust.workspace_local_only(), None);
    }

    #[test]
    fn settings_update_rejects_invalid_theme_without_mutation() {
        let path = temp_settings_path("settings-update-invalid-theme");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        reduced_motion: Some(true),
                        theme: Some("not-a-theme".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect_err("an unknown theme is rejected");

        assert_eq!(error.code, "invalid_settings_theme");
        assert!(!error.retryable);
        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    #[test]
    fn settings_update_accepts_system_theme_and_round_trips_to_disk() {
        let path = temp_settings_path("settings-update-system-theme");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        theme: Some("system".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("the system theme is an accepted spelling");

        // The view keeps the preference; the frontend resolves it against the
        // OS once it lands in the document root.
        assert_eq!(returned.settings.theme, "system");
        assert_eq!(state.bootstrap().settings.theme, "system");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(persisted.ui.theme, "system");

        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(reopened.bootstrap().settings.theme, "system");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_persists_editor_preferences_and_all_four_keybinds() {
        let path = temp_settings_path("settings-editor-keybinds");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        editor_font_size: Some(18),
                        editor_tab_size: Some(2),
                        editor_word_wrap: Some(true),
                        keybind_command_palette: Some("f2".into()),
                        keybind_fuzzy_find: Some("ctrl + shift + f".into()),
                        keybind_toggle_chat: Some("Alt+L".into()),
                        keybind_save: Some("Ctrl+Alt+S".into()),
                        ..Default::default()
                    },
                },
            ))
            .expect("editor settings update succeeds");

        // The view carries the persisted values and canonical keybinds.
        assert_eq!(returned.settings.editor_font_size, 18);
        assert_eq!(returned.settings.editor_tab_size, 2);
        assert!(returned.settings.editor_word_wrap);
        assert_eq!(returned.settings.keybind_command_palette, "F2");
        assert_eq!(returned.settings.keybind_fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(returned.settings.keybind_toggle_chat, "Alt+L");
        assert_eq!(returned.settings.keybind_save, "Ctrl+Alt+S");

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(persisted.editor.font_size, 18);
        assert_eq!(persisted.editor.tab_size, 2);
        assert!(persisted.editor.word_wrap);
        assert_eq!(persisted.keybinds.command_palette, "F2");
        assert_eq!(persisted.keybinds.fuzzy_find, "Ctrl+Shift+F");
        assert_eq!(persisted.keybinds.toggle_chat, "Alt+L");
        assert_eq!(persisted.keybinds.save, "Ctrl+Alt+S");
        // A save preserves the unrelated sections.
        assert_eq!(persisted.ui.theme, "skarn-dark");
        assert_eq!(persisted.agent.max_iterations, 100);

        // A fresh state over the same file boots with the saved values.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(reopened.bootstrap().settings, returned.settings);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn untrusted_workspace_blocks_auto_modes_and_lsp_until_trusted_and_persists() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let ws_dir = dir.path().join("untrusted-proj");
        std::fs::create_dir_all(&ws_dir).expect("mkdir ws");

        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: ws_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("open untrusted folder");

        assert!(!state.is_workspace_trusted(&ws_dir));
        assert!(!state.trust.is_trusted());
        assert!(
            state.with_lsp_result(|_| ()).is_none(),
            "LSP must NOT auto-spawn in an untrusted workspace"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .unwrap_err()
                .code,
            "workspace_untrusted"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Autopilot)
                .unwrap_err()
                .code,
            "workspace_untrusted"
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::ReadOnly)
                .expect("ReadOnly always allowed"),
            skarn_protocol::AgentModeDto::ReadOnly
        );

        // Trust workspace -> persists normalized path and unlocks Auto / Autopilot.
        state
            .trust_workspace(&ws_dir)
            .expect("trust workspace succeeds");
        assert!(state.is_workspace_trusted(&ws_dir));
        assert!(state.trust.is_trusted());
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .expect("Auto allowed after trust"),
            skarn_protocol::AgentModeDto::Auto
        );

        // Reload fresh runtime -> trust + permission mode persist.
        let reloaded = SkarnRuntime::from_settings_path(settings_path);
        assert!(reloaded.is_workspace_trusted(&ws_dir));
        reloaded
            .dispatch(envelope(
                &reloaded,
                FrontendCommand::OpenFolderAt {
                    root: ws_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("reopen trusted folder");
        assert!(reloaded.trust.is_trusted());

        // Revoking trust downgrades live state and clamps effective permission mode.
        reloaded
            .revoke_workspace_trust(&ws_dir)
            .expect("revoke trust");
        assert!(!reloaded.is_workspace_trusted(&ws_dir));
        assert!(!reloaded.trust.is_trusted());
        assert_eq!(
            reloaded.effective_permission_mode(),
            skarn_protocol::AgentModeDto::Review
        );
    }

    #[test]
    fn settings_update_persists_disabled_providers_and_bootstrap_event() {
        let path = temp_settings_path("settings-disabled-providers");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(vec![
                            "deepseek".into(),
                            "ollama".into(),
                            "deepseek".into(),
                        ]),
                        ..Default::default()
                    },
                },
            ))
            .expect("disabling providers succeeds");
        assert_eq!(
            returned.settings.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()],
            "known ids keep the user's order and duplicates collapse"
        );

        let published = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BootstrapState(snapshot) => Some(snapshot.settings),
                _ => None,
            })
            .expect("the refreshed bootstrap is published");
        assert_eq!(
            published.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert_eq!(
            persisted.skarn.disabled_providers,
            vec!["deepseek".to_string(), "ollama".to_string()]
        );

        // The unrelated stored sections survive the save.
        assert_eq!(persisted.skarn.base_url, "");
        assert_eq!(persisted.ui.theme, "skarn-dark");

        let reenabled = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(Vec::new()),
                        ..Default::default()
                    },
                },
            ))
            .expect("re-enabling providers succeeds");
        assert!(reenabled.settings.disabled_providers.is_empty());
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.skarn.disabled_providers.is_empty());

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_rejects_unknown_provider_without_mutation() {
        let path = temp_settings_path("settings-bad-provider");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        disabled_providers: Some(vec!["deepseek".into(), "nope".into()]),
                        ..Default::default()
                    },
                },
            ))
            .expect_err("an unknown provider id is rejected");

        assert_eq!(error.code, "invalid_settings_providers");
        assert!(!error.retryable);
        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    /// A hand-edited settings.json with an unknown id still boots: the view
    /// shows only known ids and never exposes a bogus provider.
    #[test]
    fn settings_view_filters_unknown_disabled_providers_from_disk() {
        let path = temp_settings_path("settings-known-provider-filter");
        let _ = std::fs::remove_file(&path);
        std::fs::write(
            &path,
            br#"{"_v":1,"skarn":{"disabled_providers":["deepseek","bogus","deepseek"]}}"#,
        )
        .expect("write settings");
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().settings.disabled_providers,
            vec!["deepseek".to_string()]
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_persists_workspace_trust_and_bootstrap_reports_it() {
        let path = temp_settings_path("settings-workspace-trust");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(
            !state.bootstrap().settings.workspace_trusted,
            "a fresh workspace is untrusted"
        );

        let granted = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("trust grant persists");
        assert!(granted.settings.workspace_trusted);
        assert!(state.bootstrap().settings.workspace_trusted);

        let persisted = skarn_settings::Settings::load_from(&path).expect("reload settings");
        assert!(persisted.agent.workspace_trusted);

        // A restart reads the same grant from settings.json into bootstrap.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert!(reopened.bootstrap().settings.workspace_trusted);

        let revoked = reopened
            .dispatch(envelope(
                &reopened,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(false),
                        ..Default::default()
                    },
                },
            ))
            .expect("trust revocation persists");
        assert!(!revoked.settings.workspace_trusted);
        assert!(
            !skarn_settings::Settings::load_from(&path)
                .unwrap()
                .agent
                .workspace_trusted
        );

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn workspace_trust_updates_live_without_restart() {
        let path = temp_settings_path("settings-trust-live-update");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":1,"agent":{"workspace_trusted":true}}"#)
            .expect("write trusted settings");
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(state.trust.is_trusted());
        let epoch1 = state.trust.epoch();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(false),
                        ..Default::default()
                    },
                },
            ))
            .expect("revocation persists live without restart");

        assert!(!state.trust.is_trusted());
        assert!(state.trust.epoch() > epoch1);
        assert!(!state.bootstrap().settings.workspace_trusted);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("re-trust applies live without restart");
        assert!(state.trust.is_trusted());
        assert!(state.bootstrap().settings.workspace_trusted);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_update_rejects_editor_ranges_and_bad_keybinds_without_mutation() {
        let path = temp_settings_path("settings-editor-ranges");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        let before = state.bootstrap().settings;

        let patches = [
            (
                SettingsPatchDto {
                    editor_font_size: Some(skarn_settings::EDITOR_FONT_SIZE_MIN - 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_font_size: Some(skarn_settings::EDITOR_FONT_SIZE_MAX + 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_tab_size: Some(0),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    editor_tab_size: Some(skarn_settings::EDITOR_TAB_SIZE_MAX + 1),
                    ..Default::default()
                },
                "invalid_settings_editor",
            ),
            (
                SettingsPatchDto {
                    keybind_save: Some("Ctrl+Shift+P+L".into()),
                    ..Default::default()
                },
                "invalid_settings_keybind",
            ),
            (
                SettingsPatchDto {
                    keybind_fuzzy_find: Some("   ".into()),
                    ..Default::default()
                },
                "invalid_settings_keybind",
            ),
        ];

        for (patch, code) in patches {
            let error = state
                .dispatch(envelope(&state, FrontendCommand::SettingsUpdate { patch }))
                .expect_err("invalid patch is rejected");
            assert_eq!(error.code, code);
            assert!(!error.retryable);
        }

        let empty = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto::default(),
                },
            ))
            .expect_err("an empty patch is rejected");
        assert_eq!(empty.code, "invalid_settings_patch");

        assert_eq!(state.bootstrap().settings, before, "memory is unchanged");
        assert!(state.events_after(0).is_empty(), "no event is published");
        assert!(!path.exists(), "invalid input never writes settings.json");
    }

    // ------------------------------------------------------------------
    // OpenExternal (About dialog + update toast): the pure allowlist check
    // and the typed rejection. No test reaches the process spawn.
    // ------------------------------------------------------------------

    #[test]
    fn open_external_allowlist_accepts_github_and_rejects_dangerous_urls() {
        assert_eq!(
            validate_external_url("https://github.com/codeREDxbt/Skarn")
                .expect("the repository link is allowlisted"),
            "https://github.com/codeREDxbt/Skarn"
        );
        assert_eq!(
            validate_external_url("https://api.github.com/repos/codeREDxbt/Skarn/releases/latest")
                .expect("the Releases API link is allowlisted"),
            "https://api.github.com/repos/codeREDxbt/Skarn/releases/latest"
        );

        assert_eq!(
            validate_external_url("javascript:alert(1)"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("file:///C:/Windows"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("data:text/html,<script>alert(1)</script>"),
            Err(ExternalUrlRejection::Scheme)
        );
        assert_eq!(
            validate_external_url("https://evil.example"),
            Err(ExternalUrlRejection::HostNotAllowed)
        );
        // A userinfo trick and a look-alike sibling host both fail.
        assert_eq!(
            validate_external_url("https://github.com@evil.example/"),
            Err(ExternalUrlRejection::Credentials)
        );
        assert_eq!(
            validate_external_url("https://github.com.evil.example/"),
            Err(ExternalUrlRejection::HostNotAllowed)
        );
        // UNC paths and backslash escapes never reach the URL parser.
        assert_eq!(
            validate_external_url(r"\\fileserver\share\evil.exe"),
            Err(ExternalUrlRejection::Backslash)
        );
        assert_eq!(
            validate_external_url("https://github.com\\@evil.example/"),
            Err(ExternalUrlRejection::Backslash)
        );
    }

    #[test]
    fn open_external_rejections_surface_as_typed_errors() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        for url in [
            "javascript:alert(1)",
            "file:///C:/Windows",
            "data:text/html,<script>alert(1)</script>",
            "https://evil.example",
            "https://github.com.evil.example/",
        ] {
            let error = state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::OpenExternal { url: url.into() },
                ))
                .expect_err("a rejected link never opens");
            assert_eq!(error.code, "external_url_rejected", "for {url}");
            assert!(!error.retryable);
        }
        assert!(
            state.events_after(0).is_empty(),
            "rejections never record events"
        );
    }

    // ------------------------------------------------------------------
    // Persistence: round-trip, bootstrap reconstruction, close-time save,
    // failure mapping.
    // ------------------------------------------------------------------

    #[test]
    fn dispatch_persists_round_trip_and_bootstrap_reconstruction() {
        let path = temp_settings_path("round-trip");
        let _ = std::fs::remove_file(&path);

        // First run: defaults on disk absent Ã¢â€ â€™ bootstrap carries Ã‚Â§1.1 defaults.
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().layout,
            LayoutDto::from(LayoutSettings::default())
        );

        // Mutate through the Z2 commands, then SaveLayout.
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Search)))
            .expect("toggle succeeds");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::AgentDock,
                    size_px: 512.0,
                },
            ))
            .expect("resize succeeds");
        state
            .dispatch(envelope(&state, FrontendCommand::SaveLayout))
            .expect("save succeeds");

        // Bootstrap reconstruction after a save: a fresh state over the same
        // file reflects exactly what was saved.
        let reopened = SkarnRuntime::from_settings_path(path.clone());
        let persisted = layout(&state);
        assert_eq!(reopened.bootstrap().layout, persisted);
        assert_eq!(persisted.agent_dock_width_px, 512.0);
        assert!(persisted.primary_sidebar_open);
        assert_eq!(persisted.activity_view, SurfaceId::Search);
        // ...and the other settings sections survive the layout save.
        let settings = LayoutStore::new(path.clone())
            .load_settings()
            .expect("settings reload");
        assert_eq!(settings.keybinds.toggle_chat, "Ctrl+L");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn close_time_persist_function_saves_the_live_layout() {
        let path = temp_settings_path("close-persist");
        let _ = std::fs::remove_file(&path);

        let state = SkarnRuntime::from_settings_path(path.clone());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        // No SaveLayout Ã¢â‚¬â€ the close-time save (Ã‚Â§3.3) owns this write.
        state.persist_layout().expect("close-time persist");

        let reopened = SkarnRuntime::from_settings_path(path.clone());
        assert!(
            reopened.bootstrap().layout.agent_dock_open,
            "the live layout was saved"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn save_failure_maps_to_layout_save_failed_and_keeps_memory() {
        // A settings path whose parent is a regular file: every write via
        // `save_to` fails at `create_dir_all`, deterministically.
        let parent = temp_settings_path("save-fail-parent");
        let _ = std::fs::remove_file(&parent);
        std::fs::write(&parent, b"i am a file, not a directory").expect("write blocker file");
        let settings_path = parent.join("settings.json");

        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle succeeds");
        let before = layout(&state);

        let error = state
            .dispatch(envelope(&state, FrontendCommand::SaveLayout))
            .expect_err("SaveLayout fails on an unwritable path");
        assert_eq!(error.code, "layout_save_failed");
        assert!(
            error.retryable,
            "the caller may retry after fixing the cause"
        );
        // Ã‚Â§2.3 item 7: the in-memory layout is unaffected.
        assert_eq!(layout(&state), before);
        assert!(!settings_path.exists(), "nothing was written");

        let _ = std::fs::remove_file(&parent);
    }

    #[test]
    fn persisted_out_of_range_values_are_sanitized_on_load() {
        let path = temp_settings_path("sanitize-on-load");
        let _ = std::fs::remove_file(&path);
        let mut settings = skarn_settings::Settings::default();
        settings.layout.primary_sidebar_width_px = 9999.0;
        settings.layout.bottom_view = SurfaceId::Agent; // not a bottom view
        settings.layout.editor_splits = 0;
        settings.save_to(&path).expect("save wedged layout");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let boot = state.bootstrap().layout;
        assert_eq!(
            boot.primary_sidebar_width_px, 480.0,
            "clamped to max on load"
        );
        assert_eq!(
            boot.bottom_view,
            SurfaceId::Terminal,
            "reset into the valid set"
        );
        assert_eq!(boot.editor_splits, 1, "clamped to the split floor");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn persisted_removed_surfaces_normalize_on_state_load() {
        let path = temp_settings_path("legacy-surfaces-load");
        let _ = std::fs::remove_file(&path);
        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"problems","bottom_view":"output","primary_sidebar_open":true,"bottom_dock_open":true}}"#,
        )
        .expect("write legacy settings");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let boot = state.bootstrap().layout;
        assert_eq!(boot.activity_view, SurfaceId::Files);
        assert_eq!(boot.bottom_view, SurfaceId::Terminal);

        std::fs::write(
            &path,
            br#"{"_v":1,"layout":{"activity_view":"settings","bottom_view":"terminal_placeholder"}}"#,
        )
        .expect("write placeholder settings");
        let state2 = SkarnRuntime::from_settings_path(path.clone());
        let boot2 = state2.bootstrap().layout;
        assert_eq!(boot2.activity_view, SurfaceId::Files);
        assert_eq!(boot2.bottom_view, SurfaceId::Terminal);

        let _ = std::fs::remove_file(&path);
    }

    // ------------------------------------------------------------------
    // Event log: ordering, retention cap, boot toast.
    // ------------------------------------------------------------------

    #[test]
    fn events_are_recorded_in_dispatch_order() {
        let state = SkarnRuntime::from_settings_path(temp_settings_path("ordering"));
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Agent)))
            .expect("toggle 1");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ResizeRegion {
                    region: RegionId::PrimarySidebar,
                    size_px: 320.0,
                },
            ))
            .expect("resize");
        state
            .dispatch(envelope(&state, toggle(SurfaceId::Terminal)))
            .expect("toggle 2");

        let events = state.events_after(0);
        assert_eq!(events.len(), 3);
        assert_eq!(
            events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2, 3],
            "sequences are monotonic in dispatch order"
        );
        // Every dispatch here emits, and each event carries the request_id of
        // the command that caused it (Ã‚Â§2.4).
        for event in &events {
            assert_eq!(
                event.request_id,
                Some(RequestId::new("request-1").expect("valid id"))
            );
            assert!(matches!(
                event.payload,
                FrontendEvent::WorkspaceLayoutChanged(_)
            ));
        }
        // The final recorded layout is the last event's layout Ã¢â‚¬â€ rapid
        // successive commands converge on the last one (Ã‚Â§3.2).
        match &events.last().expect("three events").payload {
            FrontendEvent::WorkspaceLayoutChanged(payload) => {
                assert_eq!(payload.bottom_view, SurfaceId::Terminal);
                assert_eq!(payload, &layout(&state));
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn event_retention_cap_keeps_the_most_recent_1024() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let total = EVENT_RETENTION_CAP + 76;
        for i in 0..u64::try_from(total).expect("fits") {
            state.push_event(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Info,
                    message: format!("event {i}"),
                }),
                None,
            );
        }
        let retained = state.events_after(0);
        assert_eq!(
            retained.len(),
            EVENT_RETENTION_CAP,
            "exactly the cap retained"
        );
        let first = retained.first().expect("non-empty").sequence;
        let last = retained.last().expect("non-empty").sequence;
        assert_eq!(
            first,
            u64::try_from(total - EVENT_RETENTION_CAP + 1).expect("fits")
        );
        assert_eq!(last, u64::try_from(total).expect("fits"));
        // The drop is prefix-only: sequences stay strictly increasing.
        assert!(retained
            .windows(2)
            .all(|pair| pair[0].sequence < pair[1].sequence));
    }

    #[test]
    fn settings_load_error_is_recorded_as_the_boot_toast() {
        let path = temp_settings_path("boot-toast");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":2,"editor":{"font_size":99}}"#).expect("write v2 file");

        let state = SkarnRuntime::from_settings_path(path.clone());
        let events = state.events_after(0);
        assert_eq!(events.len(), 1, "exactly the boot toast");
        match &events[0].payload {
            FrontendEvent::Toast(toast) => {
                assert_eq!(toast.severity, ToastSeverity::Error);
                assert!(!toast.message.is_empty());
            }
            other => panic!("expected a toast, got {other:?}"),
        }
        // Ã‚Â§3.4: recorded during construction, so its sequence is Ã¢â€°Â¤ the
        // bootstrap's snapshot_sequence Ã¢â‚¬â€ the replay flow delivers it.
        assert_eq!(events[0].sequence, 1);
        assert!(state.bootstrap().snapshot_sequence >= events[0].sequence);
        assert_eq!(events[0].request_id, None);

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clean_settings_load_records_no_boot_toast() {
        let path = temp_settings_path("no-boot-toast");
        let _ = std::fs::remove_file(&path);
        let state = SkarnRuntime::from_settings_path(path.clone());
        assert!(state.events_after(0).is_empty());
        assert_eq!(state.bootstrap().snapshot_sequence, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bootstrap_carries_constraints_and_keybinds() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let boot = state.bootstrap();
        assert_eq!(
            boot.layout_constraints,
            LayoutConstraintsDto::from_constants()
        );
        assert_eq!(boot.settings.keybind_command_palette, "Ctrl+Shift+P");
        assert_eq!(boot.settings.keybind_toggle_chat, "Ctrl+L");
        // A user's egui-side rebind carries into the shell (Ã‚Â§5.1).
        let mut settings = skarn_settings::Settings::default();
        settings.keybinds.toggle_chat = "Ctrl+K".into();
        let state = SkarnRuntime::with_settings(settings);
        assert_eq!(state.bootstrap().settings.keybind_toggle_chat, "Ctrl+K");
    }

    #[test]
    fn layout_store_routes_through_one_settings_path() {
        let path = temp_settings_path("store-path");
        let _ = std::fs::remove_file(&path);
        let store = LayoutStore::new(path.clone());
        let mut settings = store.load_settings().expect("first run = defaults");
        let layout = LayoutStore::load_layout(&settings);
        store
            .persist_layout(&mut settings, &layout)
            .expect("save through the seam");
        assert!(path.is_file(), "the store writes to exactly its own path");
        let reloaded = store.load_settings().expect("reload");
        assert_eq!(reloaded.layout, settings.layout);
        let _ = std::fs::remove_file(&path);
    }
    // ------------------------------------------------------------------
    // Phase Z4: the workspace service through the real dispatch path.
    // ------------------------------------------------------------------

    fn seed_workspace() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("hello.rs"), "fn main() {}\n").expect("seed");
        std::fs::create_dir(dir.path().join("src")).expect("dir");
        std::fs::write(
            dir.path().join("src").join("lib.rs"),
            "pub fn add(a: i32) -> i32 { a }\n",
        )
        .expect("seed lib");
        dir
    }

    fn open_workspace(state: &SkarnRuntime) -> tempfile::TempDir {
        let dir = seed_workspace();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        dir
    }

    // ------------------------------------------------------------------
    // Daily Git: every bridge command must reach the workspace and answer
    // the shape `GitPanelView` validates. The backend's own behavior is
    // covered in `workspace.rs`; this test locks the IPC seam so a merge
    // cannot leave a variant dispatched to `unsupported_phase_slice` or a
    // read reply behind the `Ack` arm.
    // ------------------------------------------------------------------

    /// A one-commit repository so `git_log` / `git_show_commit` have data.
    fn git_workspace_with_commit() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("README.md"), "# Project\n").expect("seed");
        let repo = git2::Repository::init(dir.path()).expect("init repo");
        {
            let mut config = repo.config().expect("config");
            config
                .set_str("user.name", "Skarn Test")
                .expect("user.name");
            config
                .set_str("user.email", "test@skarn.invalid")
                .expect("user.email");
        }
        let mut index = repo.index().expect("index");
        index
            .add_path(std::path::Path::new("README.md"))
            .expect("add");
        index.write().expect("index write");
        let tree_id = index.write_tree().expect("tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let signature = repo.signature().expect("signature");
        repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
            .expect("commit");
        dir
    }

    #[test]
    fn every_bridge_git_command_dispatches_and_answers_the_panel_shapes() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = git_workspace_with_commit();
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open git workspace");

        let readme = WorkspacePath::new("README.md").expect("path");
        let dispatch = |command: FrontendCommand| {
            state
                .dispatch_result(envelope(&state, command))
                .expect("dispatch")
        };
        let ack = |command: FrontendCommand| match dispatch(command) {
            CommandResultDto::Ack(ack) => assert!(ack.acknowledged),
            other => panic!("expected an ack, got {other:?}"),
        };
        let status_event = |state: &SkarnRuntime| match last_event(state).payload {
            FrontendEvent::GitStatusChanged(status) => status,
            other => panic!("expected git_status_changed, got {other:?}"),
        };

        // Read commands answer the named-key objects the React panel parses.
        let main = match dispatch(FrontendCommand::GitBranches) {
            CommandResultDto::Git(GitCommandReplyDto::Branches(reply)) => {
                assert_eq!(reply.branches.len(), 1);
                assert!(reply.branches[0].current);
                reply.branches[0].name.clone()
            }
            other => panic!("git_branches must answer typed data, got {other:?}"),
        };
        let commits = match dispatch(FrontendCommand::GitLog {
            count: 10,
            path: None,
        }) {
            CommandResultDto::Git(GitCommandReplyDto::Log(reply)) => reply.commits,
            other => panic!("git_log must answer typed data, got {other:?}"),
        };
        assert_eq!(commits.len(), 1);
        let sha = commits[0].sha.clone();
        match dispatch(FrontendCommand::GitShowCommit { sha: sha.clone() }) {
            CommandResultDto::Git(GitCommandReplyDto::Commit(reply)) => {
                assert_eq!(reply.sha, sha);
                assert!(!reply.message.is_empty());
                assert!(reply.unified_diff.contains("README.md"));
            }
            other => panic!("git_show_commit must answer typed data, got {other:?}"),
        }

        // Stage / unstage / commit and the diff each publish the authoritative
        // status (or diff) event after its ack.
        std::fs::write(dir.path().join("README.md"), "# Project\nchanged\n").expect("edit");
        ack(FrontendCommand::GitStage {
            path: readme.clone(),
        });
        let staged = status_event(&state);
        assert!(staged
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md" && file.staged));
        ack(FrontendCommand::GitUnstage {
            path: readme.clone(),
        });
        assert!(status_event(&state).staged_paths.is_empty());
        ack(FrontendCommand::GitStage {
            path: readme.clone(),
        });
        ack(FrontendCommand::OpenGitDiff {
            path: readme.clone(),
        });
        match last_event(&state).payload {
            FrontendEvent::GitDiffReady(diff) => assert_eq!(diff.path.as_str(), "README.md"),
            other => panic!("expected git_diff_ready, got {other:?}"),
        }
        ack(FrontendCommand::GitCommit {
            message: "bridge commit".into(),
        });
        assert!(status_event(&state).files.is_empty());

        // Branch create / switch / delete and merge all dispatch.
        ack(FrontendCommand::GitCreateBranch {
            name: "topic".into(),
            checkout: true,
        });
        assert_eq!(status_event(&state).branch.as_deref(), Some("topic"));
        ack(FrontendCommand::GitSwitchBranch { name: main.clone() });
        assert_eq!(status_event(&state).branch.as_deref(), Some(main.as_str()));
        ack(FrontendCommand::GitMerge {
            branch: "topic".into(),
        });
        assert_eq!(status_event(&state).branch.as_deref(), Some(main.as_str()));
        ack(FrontendCommand::GitDeleteBranch {
            name: "topic".into(),
        });

        // Discard / stage-all / unstage-all.
        std::fs::write(dir.path().join("README.md"), "# Project\ndiscard me\n").expect("edit");
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });
        assert!(status_event(&state).files.is_empty());
        std::fs::write(dir.path().join("README.md"), "# Project\nstage all\n").expect("edit");
        ack(FrontendCommand::GitStageAll);
        assert!(!status_event(&state).staged_paths.is_empty());
        ack(FrontendCommand::GitUnstageAll);
        assert!(status_event(&state).staged_paths.is_empty());

        // Stash save / list / apply / pop / drop.
        std::fs::write(dir.path().join("README.md"), "# Project\nstash me\n").expect("edit");
        ack(FrontendCommand::GitStashSave {
            message: Some("bridge stash".into()),
        });
        assert!(status_event(&state).files.is_empty());
        match dispatch(FrontendCommand::GitStashList) {
            CommandResultDto::Git(GitCommandReplyDto::Stashes(reply)) => {
                assert_eq!(reply.stashes.len(), 1);
                assert_eq!(reply.stashes[0].index, 0);
            }
            other => panic!("git_stash_list must answer typed data, got {other:?}"),
        }
        ack(FrontendCommand::GitStashApply { index: 0 });
        assert!(!status_event(&state).files.is_empty());
        ack(FrontendCommand::GitStashDrop { index: 0 });
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });

        std::fs::write(dir.path().join("README.md"), "# Project\npop me\n").expect("edit");
        ack(FrontendCommand::GitStashSave { message: None });
        ack(FrontendCommand::GitStashPop { index: 0 });
        assert!(status_event(&state)
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md"));
        ack(FrontendCommand::GitDiscard {
            path: readme.clone(),
        });

        // Conflict resolution and the network commands are routed too; with
        // no conflict and no remote they fail with a typed protocol error,
        // never an "unsupported" reply the panel would misread as empty data.
        let conflict = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::GitResolveConflict {
                    path: readme.clone(),
                    resolution: skarn_protocol::GitConflictSideDto::Ours,
                },
            ))
            .expect_err("no conflict is in progress");
        assert_eq!(conflict.code, "git_error", "{conflict:?}");
        for command in [
            FrontendCommand::GitFetch,
            FrontendCommand::GitPull,
            FrontendCommand::GitPush,
        ] {
            let error = state
                .dispatch_result(envelope(&state, command))
                .expect_err("no remote is configured");
            assert_eq!(error.code, "git_error", "{error:?}");
            assert!(error.message.contains("remote"), "{error:?}");
        }
    }

    #[test]
    fn bootstrap_prefers_the_users_active_buffer_over_path_order() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);

        // `hello.rs` sorts before `src/lib.rs`; opening both would report
        // `hello.rs` under the old first-alphabetical rule.
        let hello = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open hello");
        let lib = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("src/lib.rs").expect("path"),
                },
            ))
            .expect("open lib");
        let hello_id = hello
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "hello.rs")
            .expect("hello buffer")
            .buffer_id
            .clone();
        let lib_id = lib
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "src/lib.rs")
            .expect("lib buffer")
            .buffer_id
            .clone();

        // OpenFile records the opened buffer as active.
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));

        // The user clicking the other tab records it explicitly.
        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: hello_id.clone(),
                },
            ))
            .expect("set active");
        assert!(matches!(reply, CommandResultDto::Ack(_)));
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&hello_id));

        // Closing the active buffer falls back to the remaining one.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: hello_id.clone(),
                },
            ))
            .expect("close hello");
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));

        // An unknown buffer is refused, not stored.
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: skarn_protocol::BufferId::new("no-such-buffer").expect("id"),
                },
            ))
            .expect_err("unknown buffer");
        assert_eq!(error.code, "unknown_buffer");
        assert_eq!(state.bootstrap().active_buffer_id.as_ref(), Some(&lib_id));
    }

    /// Open `path`, insert `insert` at the start, and return the dirty buffer id.
    fn open_and_dirty(state: &SkarnRuntime, path: &str, insert: &str) -> skarn_protocol::BufferId {
        let opened = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new(path).expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == path)
            .expect("buffer present")
            .clone();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        replacement: insert.into(),
                    }],
                },
            ))
            .expect("apply edit");
        buffer.buffer_id
    }

    #[test]
    fn z4_close_prompt_cancel_keeps_edits_and_stays_open() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let id = open_and_dirty(&state, "hello.rs", "// cancel\n");
        let prompted = std::sync::Arc::new(AtomicBool::new(false));
        let seen = prompted.clone();

        let outcome = state.handle_close_request(|dirty| {
            seen.store(true, Ordering::SeqCst);
            assert_eq!(dirty.len(), 1);
            assert_eq!(dirty[0].path.as_str(), "hello.rs");
            CloseChoice::Cancel
        });

        assert_eq!(outcome, CloseOutcome::Stay);
        assert!(prompted.load(Ordering::SeqCst), "the prompt ran");
        assert!(state
            .bootstrap()
            .buffers
            .iter()
            .any(|buffer| buffer.buffer_id == id && buffer.dirty));
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn main() {}\n",
            "cancel never writes"
        );
    }

    #[test]
    fn z4_close_prompt_discard_closes_without_saving() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        open_and_dirty(&state, "hello.rs", "// discard\n");

        let outcome = state.handle_close_request(|_| CloseChoice::Discard);

        assert_eq!(outcome, CloseOutcome::Close { saved: 0 });
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn main() {}\n",
            "discard never writes"
        );
    }

    #[test]
    fn z4_close_prompt_save_writes_every_dirty_buffer_then_closes() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        open_and_dirty(&state, "hello.rs", "// save hello\n");
        open_and_dirty(&state, "src/lib.rs", "// save lib\n");
        assert_eq!(state.dirty_buffers().len(), 2);

        let outcome = state.handle_close_request(|dirty| {
            assert_eq!(dirty.len(), 2);
            CloseChoice::Save
        });

        assert_eq!(outcome, CloseOutcome::Close { saved: 2 });
        assert!(state.dirty_buffers().is_empty(), "every save cleared dirty");
        assert!(std::fs::read_to_string(dir.path().join("hello.rs"))
            .expect("read")
            .starts_with("// save hello\n"));
        assert!(
            std::fs::read_to_string(dir.path().join("src").join("lib.rs"))
                .expect("read")
                .starts_with("// save lib\n")
        );
    }

    #[test]
    fn z4_close_with_no_dirty_buffers_skips_the_prompt() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open clean file");

        let outcome = state.handle_close_request(|_| panic!("no prompt for clean buffers"));
        assert_eq!(outcome, CloseOutcome::Close { saved: 0 });
    }

    #[test]
    fn z4_bootstrap_reports_switched_and_neighbor_active_buffer() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join("aaa.txt"), "a\n").expect("seed aaa");
        std::fs::write(dir.path().join("zzz.txt"), "z\n").expect("seed zzz");

        let open = |path: &str| {
            state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::OpenFile {
                        path: skarn_protocol::WorkspacePath::new(path).expect("path"),
                    },
                ))
                .expect("open file")
        };

        let aaa = open("aaa.txt");
        let aaa_id = aaa
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "aaa.txt")
            .expect("aaa")
            .buffer_id
            .clone();
        let zzz = open("zzz.txt");
        let zzz_id = zzz
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "zzz.txt")
            .expect("zzz")
            .buffer_id
            .clone();
        // The last opened buffer is active.
        assert_eq!(zzz.active_buffer_id, Some(zzz_id.clone()));

        // A tab switch is recorded and the next bootstrap reports it.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetActiveBuffer {
                    buffer_id: aaa_id.clone(),
                },
            ))
            .expect("switch tab");
        assert_eq!(state.bootstrap().active_buffer_id, Some(aaa_id.clone()));

        // Close the non-active zzz; active stays aaa.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: zzz_id.clone(),
                },
            ))
            .expect("close zzz");
        assert_eq!(state.bootstrap().active_buffer_id, Some(aaa_id.clone()));

        // Closing the active tab reports a real neighbor, never a stale id.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: aaa_id.clone(),
                },
            ))
            .expect("close aaa");
        let after = state.bootstrap();
        assert_ne!(after.active_buffer_id, Some(aaa_id));
        assert!(after
            .active_buffer_id
            .as_ref()
            .is_none_or(|id| after.buffers.iter().any(|buffer| &buffer.buffer_id == id)));
    }

    #[test]
    fn dispatch_result_returns_a_small_ack_for_event_backed_mutations() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());

        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::ToggleSurface {
                    surface: SurfaceId::Agent,
                },
            ))
            .expect("toggle");
        match reply {
            CommandResultDto::Ack(ack) => {
                assert!(ack.acknowledged);
                assert_eq!(ack.core_instance_id, state.core_instance_id());
                assert_eq!(ack.snapshot_sequence, state.bootstrap().snapshot_sequence);
            }
            CommandResultDto::Snapshot(_) => panic!("a toggle answers the small ack"),
            CommandResultDto::Git(_) => panic!("a toggle answers no git data"),
            CommandResultDto::NewSession(_) => panic!("a toggle does not create a session"),
            CommandResultDto::Decision(_) => panic!("a toggle does not answer a decision reply"),
            CommandResultDto::Mentions(_) => panic!("a toggle does not answer mentions"),
        }

        // The read path still answers the full bootstrap shape unchanged.
        let reply = state
            .dispatch_result(envelope(&state, FrontendCommand::GetBootstrapState))
            .expect("bootstrap");
        assert!(matches!(reply, CommandResultDto::Snapshot(_)));
    }

    /// The two per-keystroke commands answer the ack, never the bootstrap: no
    /// tree walk, no git status read, and no buffer-text clone in the IPC body.
    #[test]
    fn keystroke_commands_answer_the_ack_not_a_bootstrap() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _workspace = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");

        let edit = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        replacement: "x".into(),
                    }],
                },
            ))
            .expect("edit");
        match edit {
            CommandResultDto::Ack(ack) => assert!(ack.acknowledged),
            CommandResultDto::Snapshot(_) => panic!("an edit answers the small ack"),
            CommandResultDto::Git(_) => panic!("an edit answers no git data"),
            CommandResultDto::NewSession(_) => panic!("an edit does not create a session"),
            CommandResultDto::Decision(_) => panic!("an edit does not answer a decision reply"),
            CommandResultDto::Mentions(_) => panic!("an edit does not answer mentions"),
        }

        let selection = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetSelection {
                    buffer_id: opened.buffer_id.clone(),
                    selection: skarn_protocol::Selection {
                        anchor: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        active: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 1,
                        },
                        version: opened.version + 1,
                    },
                },
            ))
            .expect("selection");
        assert!(matches!(selection, CommandResultDto::Ack(_)));
    }

    #[test]
    fn concurrent_emitters_deliver_in_assigned_sequence_order() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let log = state.event_log();
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for worker in 0..8u32 {
            let log = std::sync::Arc::clone(&log);
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for index in 0..25u32 {
                    log.record(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Info,
                            message: format!("worker {worker} event {index}"),
                        }),
                        None,
                    );
                }
            }));
        }
        for handle in handles {
            handle.join().expect("producer thread");
        }

        let emitted = log.emitted_sequences();
        assert_eq!(emitted.len(), 200);
        assert!(
            emitted.windows(2).all(|pair| pair[0] < pair[1]),
            "emission order must be strictly increasing: {emitted:?}"
        );
        assert_eq!(emitted, (1..=200).collect::<Vec<u64>>());

        // The replay ring carries the same order.
        let logged: Vec<u64> = state
            .events_after(0)
            .iter()
            .map(|event| event.sequence)
            .collect();
        assert_eq!(logged, emitted);
    }

    #[test]
    fn z4_open_folder_publishes_tree_and_bootstrap() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let bootstrap = state.bootstrap();
        assert_ne!(bootstrap.workspace.id.as_str(), "no-workspace");
        assert!(bootstrap.workspace.root.is_some());
        assert_eq!(
            bootstrap.workspace.display_name,
            dir.path()
                .file_name()
                .expect("tempdir name")
                .to_string_lossy()
                .to_string()
        );
        assert!(bootstrap.file_tree.root.is_some(), "the tree is real");
        assert!(bootstrap.feature_flags.editor && bootstrap.feature_flags.git);
        let events = state.events_after(0);
        assert!(events
            .iter()
            .any(|event| matches!(event.payload, FrontendEvent::BootstrapState(_))));
    }

    #[test]
    fn z4_close_buffer_publishes_a_bootstrap_event() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer_id = opened.buffers[0].buffer_id.clone();
        let before = state.events_after(0).len();

        let after = state
            .dispatch(envelope(
                &state,
                FrontendCommand::CloseBuffer {
                    buffer_id: buffer_id.clone(),
                },
            ))
            .expect("close buffer");
        assert!(
            after
                .buffers
                .iter()
                .all(|buffer| buffer.buffer_id.as_str() != buffer_id.as_str()),
            "the returned bootstrap no longer lists the buffer"
        );

        let events = state.events_after(before as u64);
        let published = events.iter().any(|event| match &event.payload {
            FrontendEvent::BootstrapState(snapshot) => snapshot
                .buffers
                .iter()
                .all(|buffer| buffer.buffer_id.as_str() != buffer_id.as_str()),
            _ => false,
        });
        assert!(
            published,
            "the close emits a bootstrap the frontend can apply"
        );
    }

    #[test]
    fn z4_open_edit_save_round_trip() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "hello.rs")
            .expect("buffer present")
            .clone();
        assert_eq!(buffer.text, "fn main() {}\n");
        assert_eq!(buffer.language, "rust");
        assert!(!buffer.dirty);

        let edited = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 3,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 7,
                        },
                        replacement: "boot".into(),
                    }],
                },
            ))
            .expect("apply change");
        let changed = edited
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("buffer");
        assert_eq!(changed.text, "fn boot() {}\n");
        assert!(changed.dirty);
        assert_eq!(changed.version, buffer.version + 1);

        let saved = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id.clone(),
                },
            ))
            .expect("save");
        assert!(!saved.buffers[0].dirty);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).expect("read"),
            "fn boot() {}\n",
            "the change reached the disk"
        );
        assert!(state
            .events_after(0)
            .iter()
            .any(|event| matches!(event.payload, FrontendEvent::BufferChanged(_))));
    }

    #[test]
    fn z4_multi_change_edit_round_trips_pre_edit_coordinates() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join("multi.txt"), "alpha\nbeta\ngamma").expect("seed multi");
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("multi.txt").expect("path"),
                },
            ))
            .expect("open multi");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == "multi.txt")
            .expect("buffer present")
            .clone();
        assert_eq!(buffer.version, 1);

        // Two selections from one CodeMirror transaction: both ranges are
        // expressed in the pre-edit document ("alpha" and "gamma").
        let edited = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![
                        skarn_protocol::TextChange {
                            start: skarn_protocol::TextPosition {
                                line: 0,
                                utf16_column: 0,
                            },
                            end: skarn_protocol::TextPosition {
                                line: 0,
                                utf16_column: 5,
                            },
                            replacement: "one\ntwo".into(),
                        },
                        skarn_protocol::TextChange {
                            start: skarn_protocol::TextPosition {
                                line: 2,
                                utf16_column: 0,
                            },
                            end: skarn_protocol::TextPosition {
                                line: 2,
                                utf16_column: 5,
                            },
                            replacement: "omega".into(),
                        },
                    ],
                },
            ))
            .expect("apply multi change");
        let changed = edited
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("buffer after edit");
        assert_eq!(changed.text, "one\ntwo\nbeta\nomega");
        assert_eq!(changed.version, 2);
        assert!(changed.dirty);

        let echoed = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::BufferChanged(changed) => Some(changed),
                _ => None,
            })
            .expect("buffer_changed event");
        assert_eq!(echoed.version, 2);
        assert_eq!(echoed.changes.len(), 2);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id.clone(),
                },
            ))
            .expect("save");
        assert_eq!(
            std::fs::read_to_string(dir.path().join("multi.txt")).expect("read"),
            "one\ntwo\nbeta\nomega",
            "the full multi-selection edit reached the disk"
        );
    }

    #[test]
    fn z4_stale_version_is_rejected_but_dirty_state_survives() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer_id = opened.buffers[0].buffer_id.clone();
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id,
                    version: 999,
                    changes: Vec::new(),
                },
            ))
            .expect_err("stale version");
        assert_eq!(error.code, "stale_buffer_version");
        assert!(error.retryable);
    }

    #[test]
    fn a_new_search_cancels_the_running_one_before_taking_the_workspace_lock() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let root = state.workspace_root_path().expect("workspace root");
        let running = skarn_fs::search::start_interactive_search(&root);
        assert!(!running.is_cancelled());

        // Hold the workspace mutex: preparation must still reach the cancel
        // (it reads the lock-free root mirror first). If it took the workspace
        // lock it would block here and the signal would never be sent.
        let held = state
            .workspace
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let state_ref = &state;
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || {
                let prepared = state_ref.prepare_search().is_ok();
                let _ = done_tx.send(prepared);
            });
            done_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("search preparation blocked on the workspace mutex");
            worker.join().expect("preparation worker");
        });
        assert!(
            running.is_cancelled(),
            "the previous search must be cancelled before the lock is taken"
        );
        drop(held);
    }

    #[test]
    fn a_slow_git_network_operation_does_not_block_a_workspace_read() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let state_ref = &state;
        std::thread::scope(|scope| {
            // Fake the git network call: park it until the read below proved
            // it does not hold the workspace mutex. No real remote is used.
            let worker = scope.spawn(move || {
                state_ref.run_git_network(|_git| {
                    entered_tx.send(()).expect("signal entered");
                    release_rx.recv().expect("release git op");
                    Ok(())
                })
            });
            entered_rx
                .recv_timeout(Duration::from_secs(2))
                .expect("git operation did not start");
            let tree = state
                .with_workspace(|workspace| workspace.tree())
                .expect("tree read while the git operation is parked");
            assert!(
                tree.root
                    .as_ref()
                    .is_some_and(|root| !root.children.is_empty()),
                "workspace tree is readable"
            );
            release_tx.send(()).expect("release git op");
            let result = worker.join().expect("git worker");
            assert_eq!(result.expect("git result"), Some(()));
        });
    }

    #[test]
    fn z4_search_returns_real_hits() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::Search {
                    query: skarn_protocol::SearchQueryDto {
                        query: "pub fn add".into(),
                        case_sensitive: false,
                        whole_word: false,
                        use_regex: false,
                    },
                },
            ))
            .expect("search");
        let results = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::SearchResults(results) => Some(results),
                _ => None,
            })
            .expect("search results event");
        assert_eq!(results.hits.len(), 1);
        assert_eq!(results.hits[0].path.as_str(), "src/lib.rs");
    }

    #[test]
    fn z4_workspace_commands_without_a_folder_are_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("hello.rs").expect("path"),
                },
            ))
            .expect_err("no workspace");
        assert_eq!(error.code, "no_workspace");
        assert!(!error.retryable);
    }

    // ------------------------------------------------------------------
    // Phase 8 wave 2 Ã¢â‚¬â€ workflow dispatch and event mapping.
    //
    // The engine/facade contract is `skarn-workflow`'s own test suite; these
    // tests prove the desktop seam: validation before spawn, the event mapping
    // (run -> phase/step -> finished), the exactly-once terminal event, the
    // stop/decision addressing, and the concurrency policy.
    // ------------------------------------------------------------------

    /// A test-controlled park for `world.run`, so a run can be held live while
    /// the policy test dispatches more commands.
    #[derive(Default)]
    struct TestGate {
        open: Mutex<bool>,
        changed: std::sync::Condvar,
    }

    impl TestGate {
        fn wait(&self) {
            let mut open = self
                .open
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            while !*open {
                open = self
                    .changed
                    .wait(open)
                    .unwrap_or_else(|poison| poison.into_inner());
            }
        }

        fn open(&self) {
            *self
                .open
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = true;
            self.changed.notify_all();
        }
    }

    /// The dispatch-side fake: a working `Host` whose gates are controlled by
    /// the test (no gateway, no workspace writes).
    #[derive(Default)]
    struct FakeWorkflowHost {
        cancelled: AtomicBool,
        gate: Option<Arc<TestGate>>,
        logs: Mutex<Vec<String>>,
        world_calls: std::sync::atomic::AtomicU64,
        /// Make `ask` fail so a durable run can end with an unfinished ask
        /// (`incomplete_asks` then sees it).
        ask_fails: bool,
        /// The 1-based `report` call that fails; 0 never fails.
        report_fails_at: u64,
        report_calls: std::sync::atomic::AtomicU64,
        /// Disk edits the fake performs when `world.run` starts: `Some` writes,
        /// `None` deletes. This is how a test makes a "workflow edits disk"
        /// happen while the tab is open.
        writes: Vec<(PathBuf, Option<Vec<u8>>)>,
        /// Extra dollars charged per host call after the baseline 0.25. Zero
        /// keeps the historical constant-spend fake; a positive value lets a
        /// test cross a workflow cost cap between steps.
        cost_per_call: f64,
        /// Host calls billed so far (`cost_per_call` multiplier).
        charged: std::sync::atomic::AtomicU64,
    }

    impl FakeWorkflowHost {
        fn with_gate(gate: Arc<TestGate>) -> Self {
            Self {
                gate: Some(gate),
                ..Self::default()
            }
        }

        fn with_failing_ask() -> Self {
            Self {
                ask_fails: true,
                ..Self::default()
            }
        }

        fn with_report_failure(at: u64) -> Self {
            Self {
                report_fails_at: at,
                ..Self::default()
            }
        }

        fn with_writes(writes: Vec<(PathBuf, Option<Vec<u8>>)>) -> Self {
            Self {
                writes,
                ..Self::default()
            }
        }

        fn with_cost_per_call(cost_per_call: f64) -> Self {
            Self {
                cost_per_call,
                ..Self::default()
            }
        }

        fn with_gate_and_writes(
            gate: Arc<TestGate>,
            writes: Vec<(PathBuf, Option<Vec<u8>>)>,
        ) -> Self {
            Self {
                gate: Some(gate),
                writes,
                ..Self::default()
            }
        }
    }

    impl Host for FakeWorkflowHost {
        fn ask(
            &self,
            _agent: &str,
            _persona: Option<&str>,
            _instructions: &str,
        ) -> Result<serde_json::Value, HostError> {
            self.charged.fetch_add(1, Ordering::SeqCst);
            if self.ask_fails {
                return Err(HostError::new("workflow ask failed"));
            }
            Ok(serde_json::json!({ "ok": true }))
        }

        fn world_run(
            &self,
            _cmd: &str,
            _args: &[String],
            _timeout_ms: Option<u64>,
        ) -> Result<CommandOutput, HostError> {
            self.world_calls.fetch_add(1, Ordering::SeqCst);
            self.charged.fetch_add(1, Ordering::SeqCst);
            for (path, contents) in &self.writes {
                match contents {
                    Some(bytes) => {
                        std::fs::write(path, bytes).expect("fake workflow disk write");
                    }
                    None => {
                        std::fs::remove_file(path).expect("fake workflow disk delete");
                    }
                }
            }
            if let Some(gate) = &self.gate {
                gate.wait();
            }
            Ok(CommandOutput {
                exit_code: 0,
                stdout: "ok".into(),
                stderr: String::new(),
            })
        }

        fn files_glob(&self, _pattern: &str) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }

        fn files_grep(
            &self,
            _pattern: &str,
            _glob: Option<&str>,
        ) -> Result<Vec<GrepMatch>, HostError> {
            Ok(Vec::new())
        }

        fn files_read(&self, path: &str) -> Result<String, HostError> {
            Ok(format!("// {path}"))
        }

        fn git_changed_files(&self, _base: Option<&str>) -> Result<Vec<String>, HostError> {
            Ok(Vec::new())
        }

        fn git_diff(&self, _base: Option<&str>, _path: Option<&str>) -> Result<String, HostError> {
            Ok(String::new())
        }

        fn git_status(&self) -> Result<String, HostError> {
            Ok("clean".into())
        }

        fn git_log(&self, _count: Option<usize>) -> Result<Vec<GitCommit>, HostError> {
            Ok(Vec::new())
        }

        fn report(
            &self,
            _item: &serde_json::Value,
            _artifact_id: Option<&str>,
        ) -> Result<(), HostError> {
            let call = self.report_calls.fetch_add(1, Ordering::SeqCst) + 1;
            if self.report_fails_at == call {
                return Err(HostError::new("workflow report failed"));
            }
            Ok(())
        }

        fn artifact_markdown(
            &self,
            _id: &str,
            _title: Option<&str>,
            _content: &str,
        ) -> Result<(), HostError> {
            Ok(())
        }

        fn artifact_file(
            &self,
            _id: &str,
            _title: Option<&str>,
            _path: &str,
        ) -> Result<(), HostError> {
            Ok(())
        }

        fn log(&self, message: &str) {
            self.logs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(message.to_owned());
        }

        fn cost_usd(&self) -> f64 {
            0.25 + self.cost_per_call * self.charged.load(Ordering::SeqCst) as f64
        }

        fn tokens(&self) -> u64 {
            128
        }

        fn is_cancelled(&self) -> bool {
            self.cancelled.load(Ordering::SeqCst)
        }
    }

    fn fake_workflow_factory(host: Arc<FakeWorkflowHost>) -> WorkflowHostFactory {
        Arc::new(move |_root, _settings| {
            let cancel_host = Arc::clone(&host);
            WorkflowHostBundle {
                host: Arc::clone(&host) as Arc<dyn Host>,
                cancel: Arc::new(move || {
                    cancel_host.cancelled.store(true, Ordering::SeqCst);
                }),
                decide: None,
            }
        })
    }

    const WORKFLOW_TEST_TIMEOUT: Duration = Duration::from_secs(10);

    fn wait_for_workflow(
        state: &SkarnRuntime,
        predicate: impl Fn(&FrontendEvent) -> bool,
    ) -> Vec<EventEnvelope<FrontendEvent>> {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            let events = state.events_after(0);
            if events.iter().any(|event| predicate(&event.payload)) {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a workflow event; recorded so far:\n{events:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn finished_count(events: &[EventEnvelope<FrontendEvent>]) -> usize {
        events
            .iter()
            .filter(|event| matches!(event.payload, FrontendEvent::WorkflowFinished(_)))
            .count()
    }

    fn wait_for_finished_runs(
        state: &SkarnRuntime,
        count: usize,
    ) -> Vec<EventEnvelope<FrontendEvent>> {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            let events = state.events_after(0);
            if finished_count(&events) >= count {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {count} finished runs; recorded so far:\n{events:#?}"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The worker removes its map entry just after the terminal event; poll so
    /// the assertion does not race that cleanup.
    fn wait_for_no_active_runs(state: &SkarnRuntime) {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            if state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty()
            {
                return;
            }
            assert!(Instant::now() < deadline, "the run map never cleared");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn workflow_run(id: &str, script: &str, commands: Vec<String>) -> FrontendCommand {
        workflow_run_with_cap(id, script, commands, 3.5)
    }

    fn workflow_run_with_cap(
        id: &str,
        script: &str,
        commands: Vec<String>,
        max_cost_usd: f64,
    ) -> FrontendCommand {
        FrontendCommand::WorkflowRun {
            request_id: RequestId::new(id).expect("valid id"),
            spec: WorkflowSpecDto {
                name: "review".into(),
                script: script.into(),
                commands,
                max_cost_usd,
            },
        }
    }

    /// Open one file through the real dispatch path and return its snapshot.
    fn open_state_buffer(state: &SkarnRuntime, path: &str) -> BufferSnapshotDto {
        let snapshot = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new(path).expect("path"),
                },
            ))
            .expect("open file");
        snapshot
            .buffers
            .into_iter()
            .find(|buffer| buffer.path.as_str() == path)
            .expect("the opened buffer is in the bootstrap")
    }

    /// Replace the first line through the real edit command.
    fn apply_local_edit(state: &SkarnRuntime, buffer: &BufferSnapshotDto, replacement: &str) {
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id.clone(),
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: replacement.into(),
                    }],
                },
            ))
            .expect("local edit");
    }

    /// Poll until the fake workflow's disk write is visible, so a stop or a
    /// workspace switch provably happens while the run owns the file.
    fn wait_for_disk_text(path: &std::path::Path, expected: &str) {
        let deadline = Instant::now() + WORKFLOW_TEST_TIMEOUT;
        loop {
            if std::fs::read_to_string(path).is_ok_and(|text| text == expected) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for '{}' to contain {expected:?}",
                path.display()
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn snapshots_for(
        events: &[EventEnvelope<FrontendEvent>],
        id: &skarn_protocol::BufferId,
    ) -> Vec<BufferSnapshotDto> {
        events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::BufferSnapshot(snapshot) if &snapshot.buffer_id == id => {
                    Some(snapshot.clone())
                }
                _ => None,
            })
            .collect()
    }

    fn toast_messages(events: &[EventEnvelope<FrontendEvent>]) -> Vec<String> {
        events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::Toast(toast) => Some(toast.message.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn p8_workflow_run_streams_started_then_phase_step_finished() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));

        let request_id = RequestId::new("wf-run-1").expect("valid id");
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-run-1",
                    r##"
                            phase("scan");
                            report({ finding: "confirmed" });
                            artifact.markdown("summary", "# Review", { title: "Review" });
                            phase("done");
                        "##,
                    Vec::new(),
                ),
            ))
            .expect("workflow accepted");

        let events = wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowFinished(_))
        });
        let workflow: Vec<_> = events
            .iter()
            .filter(|event| {
                matches!(
                    event.payload,
                    FrontendEvent::WorkflowStarted(_)
                        | FrontendEvent::WorkflowPhase(_)
                        | FrontendEvent::WorkflowStep(_)
                        | FrontendEvent::WorkflowReport(_)
                        | FrontendEvent::WorkflowArtifact(_)
                        | FrontendEvent::WorkflowFinished(_)
                )
            })
            .collect();
        assert!(
            matches!(
                workflow.first().map(|event| &event.payload),
                Some(FrontendEvent::WorkflowStarted(_))
            ),
            "started is the first workflow event: {workflow:#?}"
        );
        assert_eq!(finished_count(&events), 1, "finished exactly once");
        let finished = workflow
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(dto) => Some(dto),
                _ => None,
            })
            .expect("finished payload");
        assert_eq!(finished.status, WorkflowStatus::Completed);
        assert_eq!(finished.request_id, request_id);
        assert_eq!(finished.max_cost_usd, 3.5);
        assert!(finished.error.is_none());

        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowPhase(dto) if dto.phase.name == "scan"
                && dto.phase.status == WorkflowStatus::Running
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowStep(dto) if dto.step.phase == "scan"
                && dto.step.label == "scan"
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowReport(dto)
                if dto.report.item == "{\"finding\":\"confirmed\"}"
        )));
        assert!(workflow.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowArtifact(dto)
                if dto.artifact.kind == "markdown" && dto.artifact.body == "# Review"
        )));
        // Every event names the same engine-minted run.
        let run_ids: Vec<_> = workflow
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::WorkflowStarted(dto) => Some(dto.run_id.clone()),
                FrontendEvent::WorkflowFinished(dto) => Some(dto.run_id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(run_ids.len(), 2);
        assert_eq!(run_ids[0], run_ids[1]);
        wait_for_no_active_runs(&state);
        assert!(!host.cancelled.load(Ordering::SeqCst));
    }

    #[test]
    fn p8_workflow_run_validates_script_size_and_commands_before_spawning() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        let oversized = state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-oversized",
                    &"x".repeat(skarn_workflow::MAX_SCRIPT_BYTES + 1),
                    Vec::new(),
                ),
            ))
            .expect_err("the size cap rejects before a run exists");
        assert_eq!(oversized.code, "workflow_script_too_large");
        assert!(!oversized.retryable);

        let unconfirmed = state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-unconfirmed",
                    r#"world.run("cargo", ["test"]);"#,
                    Vec::new(),
                ),
            ))
            .expect_err("an unconfirmed command never starts a run");
        assert_eq!(unconfirmed.code, "workflow_command_not_confirmed");
        assert!(!unconfirmed.retryable);

        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a rejected run reserves nothing"
        );
    }

    #[test]
    fn p8_workflow_failure_emits_one_failed_finished() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-fails",
                    r#"phase("scan"); throw new Error("boom");"#,
                    Vec::new(),
                ),
            ))
            .expect("accepted; the failure is a run event, not a dispatch error");

        let events = wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowFinished(_))
        });
        assert_eq!(finished_count(&events), 1, "finished exactly once");
        let finished = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(dto) => Some(dto),
                _ => None,
            })
            .expect("finished payload");
        assert_eq!(finished.status, WorkflowStatus::Failed);
        assert!(
            finished
                .error
                .as_deref()
                .is_some_and(|error| error.contains("boom")),
            "the script's failure rides the terminal event: {finished:#?}"
        );
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_stop_unknown_run_is_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-missing").expect("valid id"),
                },
            ))
            .expect_err("stopping an unknown run is a typed error");
        assert_eq!(error.code, "workflow_run_not_found");
        assert!(!error.retryable);
    }

    #[test]
    fn p8_workflow_resume_and_unknown_decision_are_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);

        let resume = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-resume").expect("valid id"),
                    run_id: "run-1".into(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a missing persisted spec cannot be resumed");
        assert_eq!(resume.code, "workflow_resume_rejected");
        assert!(!resume.retryable);

        let decision = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowDecision {
                    request_id: RequestId::new("wf-decision").expect("valid id"),
                    approval_id: ApprovalId::new("approval-1").expect("valid id"),
                    decision: DecisionDto::Approve,
                },
            ))
            .expect_err("no live run owns that approval");
        assert_eq!(decision.code, "workflow_run_not_found");
    }

    #[test]
    fn p8_workflow_decision_leaves_a_live_run_intact() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));
        let request_id = RequestId::new("wf-decide").expect("valid id");

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-decide",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowDecision {
                    request_id: request_id.clone(),
                    approval_id: ApprovalId::new("approval-1").expect("valid id"),
                    decision: DecisionDto::Approve,
                },
            ))
            .expect_err("approvals are not represented on the wave-2 host");
        assert_eq!(error.code, "workflow_approval_unavailable");
        assert!(!error.retryable);
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .contains_key(&request_id),
            "an unsupported decision must not evict the run"
        );

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_stop_flips_the_active_host_cancel() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        let host = Arc::new(FakeWorkflowHost::with_gate(Arc::clone(&gate)));
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stop",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stop").expect("valid id"),
                },
            ))
            .expect("the live run's cancel is flipped");
        assert!(
            host.cancelled.load(Ordering::SeqCst),
            "WorkflowStop calls the active host's cancel()"
        );

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    /// The documented policy: **concurrent runs are allowed** (events are
    /// run_id-scoped), but a live request id is unique because Stop/Decision
    /// address the run by it.
    #[test]
    fn p8_workflow_second_run_is_allowed_but_a_live_request_id_is_unique() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));

        let run = |id: &str| workflow_run(id, r#"world.run("sleep", []);"#, vec!["sleep".into()]);

        state
            .dispatch(envelope(&state, run("wf-a")))
            .expect("first run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });

        state
            .dispatch(envelope(&state, run("wf-b")))
            .expect("a second, differently-addressed run is allowed concurrently");
        let duplicate = state
            .dispatch(envelope(&state, run("wf-a")))
            .expect_err("the live request id stays unique");
        assert_eq!(duplicate.code, "workflow_run_already_active");
        assert!(!duplicate.retryable);

        gate.open();
        let events = wait_for_finished_runs(&state, 2);
        assert_eq!(finished_count(&events), 2);
        assert!(
            events
                .iter()
                .filter_map(|event| match &event.payload {
                    FrontendEvent::WorkflowFinished(dto) => Some(dto),
                    _ => None,
                })
                .all(|finished| finished.status == WorkflowStatus::Completed),
            "both concurrent runs complete"
        );
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_approval_maps_exact_diff_and_consumes_only_matching_id() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        let host = Arc::new(FakeWorkflowHost::with_gate(Arc::clone(&gate)));
        let callback = Arc::new(Mutex::new(
            None::<crate::workflows_host::WorkflowApprovalHandler>,
        ));
        let pending = Arc::new(AtomicBool::new(true));
        let approval = Uuid::new_v4();
        let capture = Arc::clone(&callback);
        let slot = Arc::clone(&pending);
        state.install_workflow_host_factory(Arc::new(move |_root, settings| {
            *capture.lock().unwrap() = Some(settings.on_approval);
            let cancel_host = Arc::clone(&host);
            let slot = Arc::clone(&slot);
            WorkflowHostBundle {
                host: Arc::clone(&host) as Arc<dyn Host>,
                cancel: Arc::new(move || cancel_host.cancelled.store(true, Ordering::SeqCst)),
                decide: Some(Arc::new(move |id, _decision| {
                    if id != approval || !slot.swap(false, Ordering::SeqCst) {
                        return Err(HostError::new("no matching pending approval"));
                    }
                    Ok(())
                })),
            }
        }));
        let request = RequestId::new("wf-approval").unwrap();
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    request.as_str(),
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .unwrap();
        wait_for_workflow(&state, |event| {
            matches!(event, FrontendEvent::WorkflowStarted(_))
        });
        callback.lock().unwrap().clone().unwrap()(
            approval,
            skarn_ai::ApprovalCard::Diff {
                path: "src/main.rs".into(),
                diff: "-old\n+new\n".into(),
            },
        );
        let events = state.events_after(0);
        let card = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowApprovalNeeded(card) => Some(card),
                _ => None,
            })
            .expect("approval reached protocol");
        assert_eq!(card.request_id, request);
        assert_eq!(card.path_or_command, "src/main.rs");
        assert_eq!(card.diff_or_input.as_deref(), Some("-old\n+new\n"));
        assert!(!card.can_approve_all_this_turn);
        let id = ApprovalId::new(approval.to_string()).unwrap();
        assert_eq!(
            state
                .workflow_decision(&request, &id, DecisionDto::ApproveAllThisTurn)
                .unwrap_err()
                .code,
            "workflow_blanket_approval_rejected"
        );
        assert!(pending.load(Ordering::SeqCst));
        let wrong = ApprovalId::new(Uuid::new_v4().to_string()).unwrap();
        assert_eq!(
            state
                .workflow_decision(&request, &wrong, DecisionDto::Approve)
                .unwrap_err()
                .code,
            "workflow_approval_not_found"
        );
        assert!(pending.load(Ordering::SeqCst));
        state
            .workflow_decision(&request, &id, DecisionDto::Deny)
            .unwrap();
        assert!(!pending.load(Ordering::SeqCst));
        assert_eq!(
            state
                .workflow_decision(&request, &id, DecisionDto::Approve)
                .unwrap_err()
                .code,
            "workflow_approval_not_found"
        );
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
    }

    #[test]
    fn p8_workflow_completed_run_is_durable_and_resume_never_reexecutes_it() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-durable",
                    r#"agent("reviewer").ask("inspect"); report("done");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        assert!(skarn_workflow::journal::journal_path(dir.path(), &id).exists());
        let spec = skarn_workflow::load_workflow_spec(dir.path(), &id).unwrap();
        assert_eq!(spec.name, "review");
        let resumed = state.dispatch(envelope(
            &state,
            FrontendCommand::WorkflowResume {
                request_id: RequestId::new("wf-completed-resume").unwrap(),
                run_id: summary.run_id.clone(),
                allow_incomplete_asks: false,
                acknowledge_partial_effects: false,
            },
        ));
        assert_eq!(resumed.unwrap_err().code, "workflow_already_completed");
        assert_eq!(finished_count(&state.events_after(0)), 1);
        let recovered = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a completed run is offered as history");
        assert_eq!(recovered.status, WorkflowStatus::Completed);
        assert!(
            !recovered.resumable,
            "a completed run is never offered for resume"
        );
        assert_eq!(recovered.reports.len(), 1);
        assert_eq!(recovered.reports[0].item, "done");
        assert_eq!(recovered.tokens, summary.tokens);
        assert_eq!(recovered.cost_usd, summary.cost_usd);
    }

    #[test]
    fn p9_workflow_budget_exhausted_resume_is_refused_before_worker() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::with_cost_per_call(1.0));
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run_with_cap(
                    "wf-budget",
                    r#"phase("one"); agent("reviewer").ask("spend"); phase("two");"#,
                    vec![],
                    0.1,
                ),
            ))
            .expect("run accepted");
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == "wf-budget" || run.name == "review")
            .expect("the budget run is listed as history");
        assert_eq!(saved.status, WorkflowStatus::Failed);
        assert!(!saved.resumable, "a cap trip is never offered for resume");
        let detail = saved.detail.as_deref().unwrap_or_default();
        assert!(
            detail.contains("budget") && detail.contains("0.10"),
            "the cap reason rides `detail`: {detail}"
        );

        let before = state.log.snapshot_sequence();
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-budget-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a budget-exhausted run cannot resume");
        assert_eq!(refused.code, "workflow_budget_exhausted");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("cost cap")
                && refused.message.contains("new run")
                && refused.message.contains("budget"),
            "the refusal explains the cap and the only continuation: {}",
            refused.message
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused budget resume starts no worker"
        );
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "a refused budget resume emits no event"
        );
        assert_eq!(finished_count(&state.events_after(0)), 1);
    }

    #[test]
    fn p9_workflow_budget_raw_terminal_is_refused_and_listed_with_cap_reason() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let run_id = skarn_workflow::RunId::from("budget-raw");
        let run_dir = skarn_workflow::journal::run_dir(dir.path(), &run_id);
        std::fs::create_dir_all(&run_dir).unwrap();
        let spec = skarn_workflow::prepare("raw-budget", r#"phase("one");"#, 2.0)
            .unwrap()
            .spec();
        std::fs::write(
            run_dir.join("spec.json"),
            serde_json::to_vec(&spec).unwrap(),
        )
        .unwrap();
        std::fs::write(run_dir.join("run.lock"), b"").unwrap();
        // A raw terminal record with no parseable report payload still proves
        // the cap fired; the preflight must not wait for the typed plan.
        std::fs::write(
            skarn_workflow::journal::journal_path(dir.path(), &run_id),
            b"{\"seq\":1,\"kind\":\"engine_run_finished\",\"payload\":{\"status\":\"budget_exceeded\"}}\n",
        )
        .unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == "budget-raw")
            .expect("the raw budget run is listed");
        assert_eq!(saved.status, WorkflowStatus::Failed);
        assert!(!saved.resumable);
        assert!(
            saved
                .detail
                .as_deref()
                .unwrap_or_default()
                .contains("cost cap"),
            "the listing carries the cap reason: {:?}",
            saved.detail
        );

        // The listing itself must not move the event log.
        let before = state.log.snapshot_sequence();
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-budget-raw-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("a raw budget terminal cannot resume");
        assert_eq!(refused.code, "workflow_budget_exhausted");
        assert!(!refused.retryable);
        assert!(refused.message.contains("2.00"), "{}", refused.message);
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "the refusal happens before any event"
        );
        assert!(state
            .workflow_runs
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty());
    }

    #[test]
    fn p9_workflow_budget_preflight_only_flags_a_budget_terminal() {
        use skarn_workflow::journal::{JournalEntry, LoadedJournal, RunStatus};

        let journal_with = |status: &str| LoadedJournal {
            path: PathBuf::new(),
            entries: vec![JournalEntry {
                seq: 1,
                kind: "engine_run_finished".into(),
                payload: serde_json::json!({ "status": status }),
            }],
            corrupt: Vec::new(),
        };
        assert_eq!(
            workflow_terminal_status(&journal_with("completed")),
            Some(RunStatus::Completed)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("failed")),
            Some(RunStatus::Failed)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("stopped")),
            Some(RunStatus::Stopped)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("budget_exceeded")),
            Some(RunStatus::BudgetExceeded)
        );
        assert_eq!(
            workflow_terminal_status(&journal_with("BudgetExceeded")),
            Some(RunStatus::BudgetExceeded),
            "raw legacy spelling is still a cap trip"
        );
        assert_eq!(workflow_terminal_status(&journal_with("unknown")), None);
    }

    #[test]
    fn p9_workflow_budget_preflight_keeps_corrupt_and_missing_journals_typed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-corrupt", r#"phase("scan"); report("kept");"#, vec![]),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        *lines.last_mut().expect("a terminal record") = "{not json";
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

        let before = state.log.snapshot_sequence();
        for (request_id, run_id) in [
            ("wf-corrupt-resume", summary.run_id.clone()),
            ("wf-missing-resume", "missing-run".to_owned()),
        ] {
            let refused = state
                .dispatch(envelope(
                    &state,
                    FrontendCommand::WorkflowResume {
                        request_id: RequestId::new(request_id).unwrap(),
                        run_id,
                        allow_incomplete_asks: false,
                        acknowledge_partial_effects: false,
                    },
                ))
                .expect_err("an unprovable journal cannot resume");
            assert_eq!(
                refused.code, "workflow_resume_rejected",
                "corruption is not misreported as a budget trip"
            );
            assert!(!refused.retryable);
        }
        assert_eq!(
            state.log.snapshot_sequence(),
            before,
            "refusals emit no event"
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "refusals start no worker"
        );
        // The damaged run stays listed but is not offered as resumable.
        let damaged = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a damaged journal stays listed");
        assert!(!damaged.resumable);
    }

    #[test]
    fn p9_workflow_stopped_run_still_resumes_without_the_budget_refusal() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate(Arc::clone(&gate)),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-resume",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-resume").unwrap(),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the stopped run is listed");
        assert_eq!(saved.status, WorkflowStatus::Stopped);
        assert!(saved.resumable, "a stopped run keeps its resume contract");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-stopped-resume-again").unwrap(),
                    run_id: saved.run_id,
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("a stopped run is not budget-exhausted");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-stopped-resume-again")));
    }

    #[test]
    fn p8_workflow_bootstrap_offers_only_safe_interrupted_runs() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-interrupted",
                    r#"phase("scan"); report("kept"); throw new Error("interrupted");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let recovered: Vec<_> = state.bootstrap().workflows;
        let saved = recovered
            .iter()
            .find(|run| run.name == "review")
            .expect("an interrupted durable run is offered");
        assert!(saved.resumable);
        assert_eq!(saved.status, WorkflowStatus::Failed);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-interrupted-resume").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("the safe interrupted run can resume");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-interrupted-resume")));
    }

    #[test]
    fn p8_workflow_resume_refuses_until_incomplete_asks_are_confirmed() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_failing_ask(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-ask-failed",
                    r#"agent("reviewer").ask("inspect src/lib.rs");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the failed run is listed");
        assert!(saved.resumable);
        assert_eq!(
            saved.detail.as_deref(),
            Some("workflow ask failed"),
            "the terminal journal error rides `detail` into the run model"
        );

        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-ask-unconfirmed").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("an unconfirmed re-dispatch is refused");
        assert_eq!(refused.code, "workflow_incomplete_asks");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("1 unfinished ask step"),
            "the refusal names the count: {}",
            refused.message
        );
        assert!(
            refused.message.contains("reviewer") && refused.message.contains("inspect"),
            "the refusal names the step/agent: {}",
            refused.message
        );
        assert!(
            refused.message.contains("may already have applied effects"),
            "the refusal states the effect risk: {}",
            refused.message
        );
        // No worker, no event: the refusal is a preflight.
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused resume starts no worker"
        );
        let events = state.events_after(0);
        assert_eq!(finished_count(&events), 1);
        assert!(
            !events.iter().any(|event| matches!(&event.payload,
                FrontendEvent::WorkflowStarted(started)
                    if started.request_id.as_str() == "wf-ask-unconfirmed")),
            "a refused resume emits no started event"
        );

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-ask-confirmed").unwrap(),
                    run_id: saved.run_id,
                    allow_incomplete_asks: true,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect("the explicit confirmation resumes");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(&event.payload,
            FrontendEvent::WorkflowFinished(done)
                if done.request_id.as_str() == "wf-ask-confirmed")));
    }

    #[test]
    fn p8_workflow_partial_effects_block_resume_until_acknowledged() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_failing_ask(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-effects",
                    r#"agent("reviewer").ask("inspect src/lib.rs");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert_eq!(finished_count(&events), 1);
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.name == "review")
            .expect("the failed run is listed");
        let run_id = skarn_workflow::RunId::from(saved.run_id.as_str());
        // Durable evidence: a tool effect started for the unfinished ask and
        // the process died before its finish line.
        let ledger = skarn_workflow::ToolEffectLedger::open_for_run(dir.path(), &run_id).unwrap();
        ledger
            .begin_effect(
                Some(&skarn_workflow::ToolEffectStep {
                    step_id: "1".into(),
                    agent: Some("reviewer".into()),
                }),
                "call-1",
                "write_file",
                serde_json::json!({"path": "src/lib.rs", "content_bytes": 12}),
            )
            .unwrap();
        drop(ledger);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == run_id.as_str())
            .expect("the partial-effect run is still listed");
        assert!(
            !saved.resumable,
            "partial effects make the run non-resumable"
        );
        assert!(saved.partial_effects);
        assert!(
            saved
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("Earlier tool effects")),
            "the detail names the risk: {:?}",
            saved.detail
        );

        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-unacked").unwrap(),
                    run_id: saved.run_id.clone(),
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: false,
                },
            ))
            .expect_err("ordinary Resume refuses partial effects");
        assert_eq!(refused.code, "workflow_partial_effects");
        assert!(!refused.retryable);
        assert!(
            refused.message.contains("may already have applied effects")
                && refused.message.contains("does not undo"),
            "the refusal states the effect risk: {}",
            refused.message
        );
        assert!(
            state
                .workflow_runs
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .is_empty(),
            "a refused resume starts no worker"
        );
        assert_eq!(finished_count(&state.events_after(0)), 1);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-acked").unwrap(),
                    run_id: saved.run_id,
                    // The separate action: ack alone covers the ask
                    // re-dispatch, because it names the same effects.
                    allow_incomplete_asks: false,
                    acknowledge_partial_effects: true,
                },
            ))
            .expect("the explicit partial-effect acknowledgement resumes");
        let events = wait_for_finished_runs(&state, 2);
        wait_for_no_active_runs(&state);
        assert!(
            events
                .iter()
                .filter(|event| matches!(&event.payload,
                FrontendEvent::WorkflowFinished(done)
                    if done.request_id.as_str() == "wf-effects-acked"))
                .count()
                == 1,
            "the acknowledgement starts exactly once"
        );

        // Corrupt evidence is a typed refusal even for a further explicit
        // acknowledgement: it can never be read as an empty ledger.
        let path = skarn_workflow::tool_effects_path(dir.path(), &run_id);
        let mut bytes = std::fs::read(&path).expect("ledger");
        bytes.extend_from_slice(b"not json\n");
        std::fs::write(&path, bytes).expect("corrupt ledger");
        let refused = state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowResume {
                    request_id: RequestId::new("wf-effects-corrupt").unwrap(),
                    run_id: run_id.to_string(),
                    allow_incomplete_asks: true,
                    acknowledge_partial_effects: true,
                },
            ))
            .expect_err("corrupt ledger is never empty evidence");
        assert_eq!(refused.code, "workflow_effect_ledger_corrupt");
        assert!(!refused.retryable);
    }

    #[test]
    fn p8_workflow_completed_run_history_reconstructs_from_the_journal() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-history",
                    r###"phase("scan");
                           agent("reviewer").ask("inspect src/lib.rs");
                           artifact.markdown("summary", "## Findings", { title: "Review summary" });
                           report("kept", "summary");"###,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a completed run appears as history");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert!(!saved.resumable, "completed history is not resumable");
        assert!(saved.detail.is_none());
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert_eq!(saved.steps.len(), 4, "phase/ask/artifact/report steps");
        assert_eq!(saved.steps[0].label, "scan");
        assert_eq!(saved.steps[1].agent.as_deref(), Some("reviewer"));
        assert_eq!(saved.reports.len(), 1);
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.artifacts.len(), 1);
        assert_eq!(saved.artifacts[0].id, "summary");
        assert_eq!(saved.artifacts[0].kind, "markdown");
        assert_eq!(saved.artifacts[0].title, "Review summary");
        assert_eq!(saved.artifacts[0].body, "## Findings");
        assert_eq!(saved.tokens, summary.tokens);
        assert_eq!(saved.cost_usd, summary.cost_usd);
    }

    #[test]
    fn p8_workflow_damaged_history_is_not_fabricated() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-damaged-history",
                    r#"phase("scan"); report("kept");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<&str> = text.lines().collect();
        *lines.last_mut().expect("a terminal record") = "{not json";
        std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a damaged journal stays listed");
        assert!(!saved.resumable);
        assert!(
            saved
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("damaged")),
            "the damage is explained: {:?}",
            saved.detail
        );
        // Only the corrupt terminal record is omitted: the explicit step,
        // phase and report records still reconstruct what actually happened.
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert_eq!(saved.steps.len(), 2, "phase step and report step");
        assert_eq!(saved.steps[1].phase, "scan");
        assert_eq!(saved.steps[1].status, WorkflowStatus::Completed);
        assert_eq!(saved.reports.len(), 1, "the report that happened is kept");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].phase.as_deref(), Some("scan"));
        assert!(saved.artifacts.is_empty(), "no artifact is invented");
        assert_eq!(saved.tokens, 0, "the fake host pre-charges before the run");
        assert_eq!(saved.cost_usd, 0.0);
    }

    #[test]
    fn p8_workflow_multi_phase_history_keeps_reports_phases_and_artifact_content() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-multi-phase-history",
                    r#"
                            report("pre");
                            phase("scan");
                            files.read("a");
                            report("scan item", "summary");
                            artifact.markdown("summary", "Body without title");
                            phase("fix");
                            files.read("b");
                            report({ stage: "fix" });
                            phase("verify");
                            report("final");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);

        // A fresh bootstrap is the reload path: everything comes from the journal.
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the completed run reloads as history");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert!(saved.detail.is_none(), "{:?}", saved.detail);
        assert_eq!(
            saved.phases,
            vec!["scan".to_string(), "fix".to_string(), "verify".to_string()]
        );
        assert_eq!(saved.steps.len(), 10);
        assert_eq!(saved.steps[0].phase, "", "the first report has no phase");
        assert_eq!(
            saved.steps[1].phase, "scan",
            "a phase step lands in its phase"
        );
        assert_eq!(saved.steps[3].phase, "scan");
        assert_eq!(saved.steps[4].phase, "scan", "artifact phase");
        assert_eq!(saved.steps[6].phase, "fix");
        assert_eq!(saved.steps[9].phase, "verify");
        assert_eq!(saved.reports.len(), 4);
        assert_eq!(
            saved
                .reports
                .iter()
                .map(|report| (report.id.as_str(), report.phase.as_deref()))
                .collect::<Vec<_>>(),
            vec![
                ("report-1", None),
                ("report-2", Some("scan")),
                ("report-3", Some("fix")),
                ("report-4", Some("verify")),
            ]
        );
        assert_eq!(saved.reports[1].item, "scan item");
        assert_eq!(saved.reports[1].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.reports[2].item, r#"{"stage":"fix"}"#);
        assert_eq!(saved.artifacts.len(), 1);
        assert_eq!(saved.artifacts[0].id, "summary");
        assert_eq!(
            saved.artifacts[0].title, "",
            "an empty title is not invented"
        );
        assert_eq!(saved.artifacts[0].kind, "markdown");
        assert_eq!(saved.artifacts[0].body, "Body without title");
        assert_eq!(saved.artifacts[0].phase.as_deref(), Some("scan"));
        assert_eq!(saved.tokens, summary.tokens);
        assert_eq!(saved.cost_usd, summary.cost_usd);
        assert!(
            saved.phase_usage.is_empty(),
            "a run that billed no step must not invent per-phase spend: {:?}",
            saved.phase_usage
        );
    }

    #[test]
    fn p8_workflow_phase_usage_sums_reported_spend_and_zeroes_quiet_phases() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_cost_per_call(0.5),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-phase-usage",
                    r#"
                            phase("scan");
                            agent("reviewer").ask("inspect");
                            phase("apply");
                            agent("reviewer").ask("patch");
                            phase("verify");
                            report("done");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Completed);
        let emitted_usage: Vec<(&str, u64, f64)> = summary
            .phase_usage
            .iter()
            .map(|usage| (usage.phase.as_str(), usage.tokens, usage.cost_usd))
            .collect();
        assert_eq!(
            emitted_usage,
            vec![("scan", 0, 0.5), ("apply", 0, 0.5), ("verify", 0, 0.0)],
            "the terminal event carries the journaled per-phase receipt, not an estimate"
        );

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the completed run reloads as history");
        let phase_usage: Vec<(&str, u64, f64)> = saved
            .phase_usage
            .iter()
            .map(|usage| (usage.phase.as_str(), usage.tokens, usage.cost_usd))
            .collect();
        assert_eq!(
            phase_usage,
            vec![("scan", 0, 0.5), ("apply", 0, 0.5), ("verify", 0, 0.0)],
            "each ask's delta lands in its phase; the quiet phase is an explicit 0"
        );
        let phase_total: f64 = saved.phase_usage.iter().map(|usage| usage.cost_usd).sum();
        assert!(
            (phase_total - saved.cost_usd).abs() < 1e-9,
            "phase totals must equal the run total, never a second estimate: {phase_total} vs {}",
            saved.cost_usd
        );
        assert!((saved.cost_usd - summary.cost_usd).abs() < 1e-9);
    }

    #[test]
    fn p8_workflow_old_journal_without_phase_usage_falls_back_to_step_deltas() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_cost_per_call(0.5),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-phase-usage-fallback",
                    r#"
                            phase("scan");
                            agent("reviewer").ask("inspect");
                            phase("apply");
                            agent("reviewer").ask("patch");
                        "#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        // Keep only the explicit deltas whose step passes `keep`, then renumber
        // the sequence so the file is what the older writer would have emitted.
        fn rewrite(path: &std::path::Path, keep: impl Fn(u64) -> bool) {
            let text = std::fs::read_to_string(path).unwrap();
            let mut kept = Vec::new();
            for line in text.lines() {
                let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
                if value["kind"] == "engine_phase_usage" {
                    if let Some(step_id) = value["payload"]["step_id"].as_u64() {
                        if !keep(step_id) {
                            continue;
                        }
                    }
                }
                value["seq"] = serde_json::json!(kept.len() as u64 + 1);
                kept.push(value.to_string());
            }
            std::fs::write(path, format!("{}\n", kept.join("\n"))).unwrap();
        }

        fn phase_costs(saved: &skarn_protocol::WorkflowPersistedRunDto) -> Vec<(String, f64)> {
            saved
                .phase_usage
                .iter()
                .map(|usage| (usage.phase.clone(), usage.cost_usd))
                .collect()
        }

        // Mixed journal: the first ask keeps its explicit delta, the second
        // ask's is gone. The kept step must not also be counted from its step
        // record, and the missing one must still be attributed.
        rewrite(&path, |step_id| step_id == 2);
        let mixed = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("a mixed journal still loads");
        assert_eq!(
            phase_costs(&mixed),
            vec![("scan".to_owned(), 0.5), ("apply".to_owned(), 0.5)],
            "explicit and fallback deltas never overlap"
        );

        // A journal with no explicit phase usage at all falls back entirely to
        // the step records' own deltas.
        rewrite(&path, |_| false);
        assert!(!std::fs::read_to_string(&path)
            .unwrap()
            .contains("engine_phase_usage"));
        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("an old journal still loads");
        assert_eq!(
            phase_costs(&saved),
            vec![("scan".to_owned(), 0.5), ("apply".to_owned(), 0.5)],
            "the fallback groups the step records' own deltas by phase"
        );
        let phase_total: f64 = saved.phase_usage.iter().map(|usage| usage.cost_usd).sum();
        assert!((phase_total - saved.cost_usd).abs() < 1e-9);
    }

    #[test]
    fn p8_workflow_failed_report_step_never_appears_as_reported() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let _dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_report_failure(2),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-report",
                    r#"phase("scan"); report("kept"); report("lost");"#,
                    vec![],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        assert_eq!(summary.status, WorkflowStatus::Failed);

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("the failed run reloads as history");
        assert_eq!(saved.reports.len(), 1, "the failed report is not claimed");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        let failed = saved
            .steps
            .iter()
            .find(|step| step.status == WorkflowStatus::Failed)
            .expect("the failed report step is in history");
        assert_eq!(failed.detail.as_deref(), Some("workflow report failed"));
        assert_eq!(failed.phase, "scan");
    }

    #[test]
    fn p8_workflow_old_format_journal_still_loads_with_unknown_phase() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::default(),
        )));
        state
            .dispatch(
                envelope(
                    &state,
                    workflow_run(
                        "wf-old-format",
                        r#"phase("scan"); artifact.markdown("summary", "Body", { title: "T" }); report("kept", "summary");"#,
                        vec![],
                    ),
                ),
            )
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let summary = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::WorkflowFinished(summary) => Some(summary),
                _ => None,
            })
            .unwrap();
        let id = skarn_workflow::RunId::from(summary.run_id.as_str());
        let path = skarn_workflow::journal::journal_path(dir.path(), &id);
        let text = std::fs::read_to_string(&path).unwrap();
        // Strip the additive history records and every phase field, leaving the
        // pre-history vocabulary (step records + terminal report).
        let mut kept = Vec::new();
        for line in text.lines() {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            if matches!(
                value["kind"].as_str(),
                Some("engine_report_item" | "engine_artifact" | "engine_phase_usage")
            ) {
                continue;
            }
            if matches!(
                value["kind"].as_str(),
                Some(
                    "engine_step_started"
                        | "engine_step_finished"
                        | "engine_report_item"
                        | "engine_artifact"
                )
            ) {
                if let Some(payload) = value.get_mut("payload").and_then(|p| p.as_object_mut()) {
                    payload.remove("phase");
                }
            }
            value["seq"] = serde_json::json!(kept.len() as u64 + 1);
            kept.push(value.to_string());
        }
        std::fs::write(&path, format!("{}\n", kept.join("\n"))).unwrap();

        let saved = state
            .bootstrap()
            .workflows
            .into_iter()
            .find(|run| run.run_id == summary.run_id)
            .expect("an old-format journal still loads");
        assert_eq!(saved.status, WorkflowStatus::Completed);
        assert_eq!(saved.phases, vec!["scan".to_string()]);
        assert!(
            saved.steps.iter().all(|step| step.phase.is_empty()),
            "the old format has no per-step phase"
        );
        assert_eq!(saved.reports.len(), 1, "reports come from step inputs");
        assert_eq!(saved.reports[0].id, "report-1");
        assert_eq!(saved.reports[0].item, "kept");
        assert_eq!(saved.reports[0].artifact_id.as_deref(), Some("summary"));
        assert_eq!(saved.artifacts.len(), 1, "artifacts come from the terminal");
        assert_eq!(saved.artifacts[0].title, "T");
        assert_eq!(saved.artifacts[0].body, "Body");
        assert!(
            saved.phase_usage.is_empty(),
            "no phase fields means no phase-attributed usage: {:?}",
            saved.phase_usage
        );
        assert!(saved.detail.is_none(), "{:?}", saved.detail);
    }

    #[test]
    fn p8_workflow_persistence_failure_is_visible_and_executes_nothing() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        std::fs::write(dir.path().join(".skarn"), "not a directory").unwrap();
        let host = Arc::new(FakeWorkflowHost::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::clone(&host)));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-no-journal",
                    r#"world.run("anything", []);"#,
                    vec!["anything".into()],
                ),
            ))
            .unwrap();
        let events = wait_for_finished_runs(&state, 1);
        let started = events
            .iter()
            .position(|event| matches!(&event.payload, FrontendEvent::WorkflowStarted(_)))
            .unwrap();
        let finished = events.iter().position(|event| matches!(
            &event.payload, FrontendEvent::WorkflowFinished(done) if done.status == WorkflowStatus::Failed)).unwrap();
        assert!(started < finished);
        assert_eq!(finished_count(&events), 1);
        assert_eq!(host.world_calls.load(Ordering::SeqCst), 0);
        wait_for_no_active_runs(&state);
    }

    // ------------------------------------------------------------------
    // Phase 8 gap 3 Ã¢â‚¬â€ the post-run disk refresh.
    //
    // A workflow edits files behind the editor's back; the terminal event must
    // reload clean tabs (one version bump each), never overwrite a dirty tab,
    // keep a deleted tab alive, and never touch a workspace the run did not
    // start in.
    // ------------------------------------------------------------------

    #[test]
    fn p8_workflow_completion_refreshes_clean_buffers_and_emits_snapshot() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { println!(\"workflow wrote this\"); }\n";
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-refresh",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        let snapshots = snapshots_for(&events, &opened.buffer_id);
        assert_eq!(
            snapshots.len(),
            1,
            "exactly one reload snapshot: {events:#?}"
        );
        let snapshot = &snapshots[0];
        assert_eq!(snapshot.text, edited);
        assert_eq!(snapshot.version, opened.version + 1, "one version bump");
        assert!(!snapshot.dirty);
        assert_eq!(snapshot.language, opened.language, "language is preserved");
        assert_eq!(snapshot.path, opened.path);

        // The snapshot follows the terminal event so the panel sees the run
        // finish before the buffer changes.
        let finished_at = events
            .iter()
            .position(|event| matches!(event.payload, FrontendEvent::WorkflowFinished(_)))
            .expect("finished recorded");
        let refresh_at = events
            .iter()
            .position(|event| {
                matches!(&event.payload,
                    FrontendEvent::BufferSnapshot(dto) if dto.buffer_id == opened.buffer_id)
            })
            .expect("refresh recorded");
        assert!(finished_at < refresh_at, "{events:#?}");

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, edited);
        assert_eq!(stored.version, 2);
        assert!(!stored.dirty);
    }

    #[test]
    fn p8_workflow_dirty_conflict_keeps_local_text_and_offers_a_choice() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(b"fn main() { println!(\"workflow\"); }\n".to_vec()),
            )]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-dirty", r#"world.run("edit", []);"#, vec!["edit".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "a dirty buffer is never auto-reloaded: {events:#?}"
        );
        let conflicts: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::BufferConflict(conflict) => Some(conflict),
                _ => None,
            })
            .collect();
        assert_eq!(conflicts.len(), 1, "one conflict banner: {events:#?}");
        assert_eq!(conflicts[0].buffer_id, opened.buffer_id);
        assert_eq!(conflicts[0].path.as_str(), "hello.rs");
        assert!(
            !events
                .iter()
                .any(|event| matches!(&event.payload, FrontendEvent::BufferConflictCleared(_))),
            "the conflict stays until the user chooses: {events:#?}"
        );
        assert!(
            !toast_messages(&events)
                .iter()
                .any(|message| message.contains("unsaved")),
            "the conflict is a banner, not a silent toast: {events:#?}"
        );

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, "fn local() {}\n", "local text survives");
        assert_eq!(stored.version, 2, "the local edit's version is kept");
        assert!(stored.dirty);
    }

    #[test]
    fn p8_workflow_reload_from_disk_resolves_the_conflict_and_syncs_lsp() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        state.trust.set_trusted(true);
        let opened = open_state_buffer(&state, "hello.rs");
        let absolute = dir.path().join("hello.rs");
        {
            let guard = state
                .lsp
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let bridge = guard.as_ref().expect("OpenFile starts the bridge");
            bridge.seed_error_diagnostic_for_test(&absolute, "stale diagnostic");
        }
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let edited = "fn main() { /* workflow text */ }\n";
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(absolute.clone(), Some(edited.as_bytes().to_vec()))],
            ),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-reload",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&absolute, edited);
        let baseline = state.log.snapshot_sequence();
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let before_choice = state.events_after(baseline);
        assert!(
            before_choice.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflict(conflict)
                    if conflict.buffer_id == opened.buffer_id
            )),
            "the conflict is raised before the choice: {before_choice:#?}"
        );
        assert!(
            snapshots_for(&before_choice, &opened.buffer_id).is_empty(),
            "the refresh alone never overwrites: {before_choice:#?}"
        );

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ReloadBufferFromDisk {
                    buffer_id: opened.buffer_id.clone(),
                },
            ))
            .expect("reload from disk");

        let events = state.events_after(baseline);
        let snapshots = snapshots_for(&events, &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "one reload snapshot: {events:#?}");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(
            snapshots[0].version,
            opened.version + 2,
            "local edit + reload"
        );
        assert!(!snapshots[0].dirty);
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflictCleared(cleared)
                    if cleared.buffer_id == opened.buffer_id
            )),
            "the marker is cleared: {events:#?}"
        );

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, edited);
        assert_eq!(stored.version, opened.version + 2);
        assert!(!stored.dirty);

        {
            let guard = state
                .lsp
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let bridge = guard.as_ref().expect("bridge");
            assert_eq!(
                bridge.text_for_test(&absolute).as_deref(),
                Some(edited),
                "the language server got the reloaded full text"
            );
        }
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::DiagnosticsChanged(diagnostics)
                    if diagnostics.iter().all(|diagnostic| diagnostic.path.as_str() != "hello.rs")
            )),
            "the reload retracted the stale diagnostics: {events:#?}"
        );
    }

    #[test]
    fn p8_workflow_keep_my_edits_clears_the_conflict_without_touching_text() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: opened.buffer_id.clone(),
                    version: opened.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: skarn_protocol::TextPosition {
                            line: 0,
                            utf16_column: 12,
                        },
                        replacement: "fn local() {}".into(),
                    }],
                },
            ))
            .expect("local edit");
        let edited = "fn main() { /* workflow text */ }\n";
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-keep", r#"world.run("edit", []);"#, vec!["edit".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        let baseline = state.log.snapshot_sequence();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::KeepBufferEdits {
                    buffer_id: opened.buffer_id.clone(),
                },
            ))
            .expect("keep my edits");

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "keep never replaces the local text: {events:#?}"
        );
        assert!(
            events.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflictCleared(cleared)
                    if cleared.buffer_id == opened.buffer_id
            )),
            "the marker is cleared: {events:#?}"
        );
        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("tab still open");
        assert_eq!(stored.text, "fn local() {}\n");
        assert_eq!(stored.version, opened.version + 1);
        assert!(stored.dirty);
        assert_eq!(
            std::fs::read_to_string(dir.path().join("hello.rs")).unwrap(),
            edited,
            "keep never writes over the workflow's disk text"
        );
    }

    #[test]
    fn p8_workflow_deleted_file_leaves_the_tab_intact() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(dir.path().join("hello.rs"), None)]),
        )));

        state
            .dispatch(envelope(
                &state,
                workflow_run("wf-delete", r#"world.run("rm", []);"#, vec!["rm".into()]),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(
            snapshots_for(&events, &opened.buffer_id).is_empty(),
            "no reload for a deleted file: {events:#?}"
        );
        let toasts = toast_messages(&events);
        assert_eq!(toasts.len(), 1, "{events:#?}");
        assert!(toasts[0].contains("hello.rs"), "{}", toasts[0]);
        assert!(toasts[0].contains("no longer exists"), "{}", toasts[0]);

        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened.buffer_id)
            .expect("the deleted file's tab stays open");
        assert_eq!(stored.text, "fn main() {}\n", "last known text is kept");
        assert_eq!(stored.version, 1);
    }

    #[test]
    fn p8_workflow_workspace_switch_does_not_touch_the_new_workspaces_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir_a = open_workspace(&state);
        open_state_buffer(&state, "hello.rs");
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir_a.path().join("hello.rs"),
                    Some(b"fn main() { /* run A */ }\n".to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-switch",
                    r#"world.run("edit", []);"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_workflow(&state, |payload| {
            matches!(payload, FrontendEvent::WorkflowStarted(_))
        });
        wait_for_disk_text(
            &dir_a.path().join("hello.rs"),
            "fn main() { /* run A */ }\n",
        );

        // Switch to a second workspace and open its own hello.rs.
        let dir_b = open_workspace(&state);
        let opened_b = open_state_buffer(&state, "hello.rs");
        std::fs::write(
            dir_b.path().join("hello.rs"),
            "fn main() { /* run B must stay */ }\n",
        )
        .expect("external write in workspace B");
        let baseline = state.log.snapshot_sequence();

        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let after_switch = state.events_after(baseline);
        assert!(
            snapshots_for(&after_switch, &opened_b.buffer_id).is_empty(),
            "the run must not refresh the new workspace: {after_switch:#?}"
        );
        assert!(
            !after_switch
                .iter()
                .any(|event| matches!(&event.payload, FrontendEvent::BufferSnapshot(_))),
            "no snapshot at all belongs to the switched workspace: {after_switch:#?}"
        );
        assert!(
            !after_switch.iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::BufferConflict(_) | FrontendEvent::BufferConflictCleared(_)
            )),
            "the run must not raise a conflict in the new workspace: {after_switch:#?}"
        );
        let stored = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.buffer_id == opened_b.buffer_id)
            .expect("workspace B's tab");
        assert_eq!(stored.text, "fn main() {}\n");
        assert_eq!(stored.version, 1);
    }

    #[test]
    fn p8_workflow_failure_refreshes_clean_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* written before the failure */ }\n";
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(edited.as_bytes().to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-refresh",
                    r#"world.run("edit", []); throw new Error("boom");"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        let events = wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::WorkflowFinished(done) if done.status == WorkflowStatus::Failed
        )));
        let snapshots = snapshots_for(&state.events_after(baseline), &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "{events:#?}");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(snapshots[0].version, 2);
    }

    #[test]
    fn p8_workflow_stop_refreshes_clean_buffers() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* written before the stop */ }\n";
        let baseline = state.log.snapshot_sequence();
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir.path().join("hello.rs"),
                    Some(edited.as_bytes().to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-refresh",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&dir.path().join("hello.rs"), edited);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-refresh").expect("valid id"),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let snapshots = snapshots_for(&state.events_after(baseline), &opened.buffer_id);
        assert_eq!(snapshots.len(), 1, "a stopped run still refreshes");
        assert_eq!(snapshots[0].text, edited);
        assert_eq!(snapshots[0].version, 2);
    }

    #[test]
    fn p8_workflow_failure_raises_the_dirty_conflict_too() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        apply_local_edit(&state, &opened, "fn local() {}");
        let baseline = state.log.snapshot_sequence();
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_writes(vec![(
                dir.path().join("hello.rs"),
                Some(b"fn main() { /* before failure */ }\n".to_vec()),
            )]),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-failed-conflict",
                    r#"world.run("edit", []); throw new Error("boom");"#,
                    vec!["edit".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BufferConflict(conflict) if conflict.buffer_id == opened.buffer_id
        )));
        assert!(snapshots_for(&events, &opened.buffer_id).is_empty());
        assert_eq!(
            state
                .bootstrap()
                .buffers
                .into_iter()
                .find(|buffer| buffer.buffer_id == opened.buffer_id)
                .unwrap()
                .text,
            "fn local() {}\n"
        );
    }

    #[test]
    fn p8_workflow_stop_raises_the_dirty_conflict_too() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = open_workspace(&state);
        let opened = open_state_buffer(&state, "hello.rs");
        let edited = "fn main() { /* before stop */ }\n";
        let gate = Arc::new(TestGate::default());
        state.install_workflow_host_factory(fake_workflow_factory(Arc::new(
            FakeWorkflowHost::with_gate_and_writes(
                Arc::clone(&gate),
                vec![(
                    dir.path().join("hello.rs"),
                    Some(edited.as_bytes().to_vec()),
                )],
            ),
        )));
        state
            .dispatch(envelope(
                &state,
                workflow_run(
                    "wf-stopped-conflict",
                    r#"world.run("sleep", []);"#,
                    vec!["sleep".into()],
                ),
            ))
            .expect("run accepted");
        wait_for_disk_text(&dir.path().join("hello.rs"), edited);
        apply_local_edit(&state, &opened, "fn local() {}");
        let baseline = state.log.snapshot_sequence();
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::WorkflowStop {
                    request_id: RequestId::new("wf-stopped-conflict").expect("valid id"),
                },
            ))
            .expect("stop accepted");
        gate.open();
        wait_for_finished_runs(&state, 1);
        wait_for_no_active_runs(&state);

        let events = state.events_after(baseline);
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BufferConflict(conflict) if conflict.buffer_id == opened.buffer_id
        )));
        assert!(snapshots_for(&events, &opened.buffer_id).is_empty());
        assert_eq!(
            state
                .bootstrap()
                .buffers
                .into_iter()
                .find(|buffer| buffer.buffer_id == opened.buffer_id)
                .unwrap()
                .text,
            "fn local() {}\n"
        );
    }

    // ------------------------------------------------------------------
    // Performance harness (scripts/perf.ps1).
    //
    // These tests are `#[ignore]`d so the normal suite stays fast. Run them in
    // release mode with `--ignored --nocapture`; each prints one `PERF_JSON`
    // line the PowerShell harness records. Timings are informational (a busy
    // machine must not fail the suite); the assertions cover correctness only.
    // ------------------------------------------------------------------

    fn perf_percentile(sorted: &[u128], fraction: f64) -> u128 {
        if sorted.is_empty() {
            return 0;
        }
        let rank = ((sorted.len() - 1) as f64 * fraction).round() as usize;
        sorted[rank]
    }

    fn perf_micros(samples: &mut [u128]) -> serde_json::Value {
        samples.sort_unstable();
        serde_json::json!({
            "n": samples.len(),
            "p50_us": perf_percentile(samples, 0.50),
            "p95_us": perf_percentile(samples, 0.95),
            "max_us": samples.last().copied().unwrap_or(0),
            "mean_us": if samples.is_empty() { 0 } else { samples.iter().sum::<u128>() / samples.len() as u128 },
        })
    }

    /// Event throughput under concurrent producers, and the ordering invariant
    /// the frontend gate relies on: one global sequence, strictly increasing in
    /// the replay ring, no duplicates, no gaps.
    #[test]
    #[ignore = "performance harness: run scripts/perf.ps1"]
    fn perf_event_log_concurrent_soak() {
        const PRODUCERS: usize = 8;
        const PER_PRODUCER: usize = 12_500;
        let total = u64::try_from(PRODUCERS * PER_PRODUCER).expect("fits");
        let core = CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid id");
        let log = Arc::new(EventLog::new(core));

        let started = Instant::now();
        let mut handles = Vec::with_capacity(PRODUCERS);
        for producer in 0..PRODUCERS {
            let log = Arc::clone(&log);
            handles.push(std::thread::spawn(move || {
                let mut sequences = Vec::with_capacity(PER_PRODUCER);
                for index in 0..PER_PRODUCER {
                    let event = log.push(
                        FrontendEvent::Toast(ToastDto {
                            severity: ToastSeverity::Info,
                            message: format!("producer {producer} event {index}"),
                        }),
                        None,
                        None,
                    );
                    sequences.push(event.expect("open event log").sequence);
                }
                sequences
            }));
        }
        let mut sequences = Vec::with_capacity(PRODUCERS * PER_PRODUCER);
        for handle in handles {
            sequences.extend(handle.join().expect("producer thread"));
        }
        let elapsed = started.elapsed();

        sequences.sort_unstable();
        assert_eq!(sequences.len(), PRODUCERS * PER_PRODUCER);
        assert!(
            sequences
                .iter()
                .enumerate()
                .all(|(index, sequence)| *sequence == index as u64 + 1),
            "every sequence is assigned exactly once and stays contiguous"
        );

        let retained = log.events_after(0);
        assert_eq!(retained.len(), EVENT_RETENTION_CAP, "retention cap holds");
        assert!(
            retained
                .windows(2)
                .all(|pair| pair[0].sequence < pair[1].sequence),
            "replay ring stays strictly sequence-ordered under contention"
        );
        assert_eq!(
            retained.last().map(|event| event.sequence),
            Some(total),
            "the newest event survives the cap"
        );

        let mut replay_samples = Vec::with_capacity(50);
        for _ in 0..50 {
            let timer = Instant::now();
            let replay = log.events_after(0);
            replay_samples.push(timer.elapsed().as_micros());
            std::hint::black_box(replay);
        }

        println!(
            "PERF_JSON {}",
            serde_json::json!({
                "metric": "event_log_concurrent_soak",
                "producers": PRODUCERS,
                "events_per_producer": PER_PRODUCER,
                "total_events": total,
                "elapsed_ms": elapsed.as_millis(),
                "events_per_second": (total as f64 / elapsed.as_secs_f64()).round() as u64,
                "retained": retained.len(),
                "replay_1024": perf_micros(&mut replay_samples),
            })
        );
    }

    /// The per-keystroke backend path: `ApplyEditorChange` on the typed command
    /// surface (apply, record event, answer the small ack) and the JSON body
    /// Tauri serializes back, with the legacy `BootstrapState` reply as the
    /// control. Also times a bare `bootstrap()` for comparison.
    #[test]
    #[ignore = "performance harness: run scripts/perf.ps1"]
    fn perf_apply_editor_change_round_trip() {
        const EXTRA_FILES: usize = 200;
        const LINES: usize = 5_000;
        const FULL_EDITS: usize = 100;
        const ACK_EDITS: usize = 100;
        const EDITS: usize = FULL_EDITS + ACK_EDITS;
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir(dir.path().join("src")).expect("src dir");
        for index in 0..EXTRA_FILES {
            std::fs::write(
                dir.path().join("src").join(format!("file_{index}.rs")),
                format!("pub fn value_{index}() -> usize {{ {index} }}\n"),
            )
            .expect("seed file");
        }
        let big: String = (0..LINES)
            .map(|line| format!("fn line_{line}() {{ let value = {line}; }}\n"))
            .collect();
        std::fs::write(dir.path().join("big.rs"), &big).expect("seed big file");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: dir.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        let opened = state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("big.rs").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|candidate| candidate.path.as_str() == "big.rs")
            .expect("big buffer")
            .clone();
        assert_eq!(buffer.text.len(), big.len());

        for _ in 0..10 {
            state
                .dispatch(envelope(&state, FrontendCommand::GetBootstrapState))
                .expect("warmup");
        }

        let mut dispatch_samples = Vec::with_capacity(FULL_EDITS);
        let mut ack_samples = Vec::with_capacity(ACK_EDITS);
        let mut response_bytes = 0usize;
        let mut ack_response_bytes = 0usize;
        let edit_command = |version: u64| FrontendCommand::ApplyEditorChange {
            buffer_id: buffer.buffer_id.clone(),
            version,
            changes: vec![skarn_protocol::TextChange {
                start: skarn_protocol::TextPosition {
                    line: 0,
                    utf16_column: 0,
                },
                end: skarn_protocol::TextPosition {
                    line: 0,
                    utf16_column: 0,
                },
                replacement: "x".into(),
            }],
        };

        for edit in 0..FULL_EDITS {
            let version = buffer.version + u64::try_from(edit).expect("fits");
            let timer = Instant::now();
            let response = state
                .dispatch(envelope(&state, edit_command(version)))
                .expect("apply change (full response)");
            dispatch_samples.push(timer.elapsed().as_micros());
            response_bytes = serde_json::to_vec(&response).expect("response json").len();
        }

        for edit in FULL_EDITS..EDITS {
            let version = buffer.version + u64::try_from(edit).expect("fits");
            let timer = Instant::now();
            let response = state
                .dispatch_result(envelope(&state, edit_command(version)))
                .expect("apply change (ack path)");
            ack_samples.push(timer.elapsed().as_micros());
            ack_response_bytes = serde_json::to_vec(&response).expect("ack json").len();
        }
        let after = state.bootstrap();
        let edited = after
            .buffers
            .iter()
            .find(|candidate| candidate.buffer_id == buffer.buffer_id)
            .expect("edited buffer");
        assert_eq!(
            edited.version,
            buffer.version + u64::try_from(EDITS).expect("fits")
        );

        let mut bootstrap_samples = Vec::with_capacity(20);
        for _ in 0..20 {
            let timer = Instant::now();
            let snapshot = state.bootstrap();
            bootstrap_samples.push(timer.elapsed().as_micros());
            std::hint::black_box(snapshot);
        }
        let snapshot = state.bootstrap();
        let timer = Instant::now();
        let bootstrap_bytes = serde_json::to_vec(&snapshot).expect("bootstrap json").len();
        let bootstrap_json_us = timer.elapsed().as_micros();

        println!(
            "PERF_JSON {}",
            serde_json::json!({
                "metric": "apply_editor_change",
                "lines": LINES,
                "extra_files": EXTRA_FILES,
                "edits": EDITS,
                "dispatch_full_response": perf_micros(&mut dispatch_samples),
                "dispatch_ack": perf_micros(&mut ack_samples),
                "bootstrap": perf_micros(&mut bootstrap_samples),
                "bootstrap_json_us": bootstrap_json_us,
                "bootstrap_json_bytes": bootstrap_bytes,
                "dispatch_response_bytes": response_bytes,
                "ack_response_bytes": ack_response_bytes,
                "edited_buffer_chars": big.len() + EDITS,
            })
        );
    }

    /// P1 hardening: the Tauri commands clone `DesktopState` into
    /// `crate::async_rt::spawn_blocking`, which only accepts a
    /// `Send + 'static` closure. This is the compile-time proof that the
    /// state (and the `AppHandle` it is paired with) can cross threads Ã¢â‚¬â€
    /// every field is an `Arc`, so the clone shares the one instance.
    #[test]
    fn desktop_state_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<SkarnRuntime>();
    }

    // -- P1 LSP lifecycle --------------------------------------------------

    fn lsp_diagnostic(message: &str) -> skarn_lsp::LspDiagnostic {
        let position = skarn_lsp::LspPosition {
            line: 1,
            character: 2,
        };
        skarn_lsp::LspDiagnostic {
            range: skarn_lsp::LspRange {
                start: position,
                end: position,
            },
            severity: skarn_lsp::LspSeverity::Error,
            source: Some("rust-analyzer".into()),
            message: message.into(),
        }
    }

    #[test]
    fn lsp_settings_paths_args_and_enabled_are_applied() {
        let mut settings = skarn_settings::Settings::default();
        settings.lsp.rust_analyzer_path = Some("  C:/tools/rust-analyzer.exe  ".into());
        settings.lsp.typescript_server_path = Some("   ".into());
        settings.lsp.rust_analyzer_args = vec!["--log-file".into(), "ra.log".into()];
        settings.lsp.typescript_server_args = vec!["--stdio".into()];
        settings.lsp.enabled = false;

        let paths = lsp_server_paths(&settings);
        assert_eq!(
            paths.rust_analyzer.as_deref(),
            Some("C:/tools/rust-analyzer.exe"),
            "path overrides are trimmed and applied"
        );
        assert_eq!(paths.typescript_language_server, None, "blank means PATH");
        assert_eq!(
            paths.rust_analyzer_args,
            vec!["--log-file".to_owned(), "ra.log".to_owned()]
        );
        assert_eq!(
            paths.typescript_language_server_args,
            vec!["--stdio".to_owned()]
        );
        assert!(!paths.enabled, "the master switch is carried through");
    }

    #[test]
    fn workspace_switch_drops_the_bridge_and_bumps_the_epoch() {
        let first = tempfile::tempdir().expect("first workspace");
        let second = tempfile::tempdir().expect("second workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(first.path().to_path_buf())
            .expect("open first");
        state.trust.set_trusted(true);
        state.with_lsp(|_bridge| {});
        assert!(
            state.lsp.lock().expect("lsp lock").is_some(),
            "first workspace started a bridge"
        );
        let epoch = state.lsp_epoch.load(Ordering::SeqCst);

        state
            .attach_workspace(second.path().to_path_buf())
            .expect("switch workspace");
        assert!(
            state.lsp.lock().expect("lsp lock").is_none(),
            "the old root's bridge is dropped, not reused"
        );
        assert_eq!(
            state.lsp_epoch.load(Ordering::SeqCst),
            epoch + 1,
            "stale events from the old root are invalidated"
        );
        let second_root = skarn_fs::display_path(
            &std::fs::canonicalize(second.path()).expect("canonicalize second"),
        );
        assert_eq!(
            state.bootstrap().workspace.root.as_deref(),
            Some(second_root.as_str())
        );
    }

    #[test]
    fn close_folder_clears_the_workspace_lsp_and_diagnostics() {
        let dir = tempfile::tempdir().expect("workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);
        state.with_lsp(|bridge| {
            bridge.inject_diagnostics(
                dir.path().join("src").join("main.rs"),
                vec![lsp_diagnostic("live finding")],
            );
        });
        assert_eq!(state.bootstrap().diagnostics.len(), 1);

        let snapshot = state
            .dispatch(envelope(&state, FrontendCommand::CloseFolder))
            .expect("close folder");
        assert_eq!(snapshot.workspace.root, None);
        assert!(snapshot.diagnostics.is_empty(), "diagnostics are retracted");
        assert!(snapshot.lsp_servers.is_empty());
        assert!(state.lsp.lock().expect("lsp lock").is_none());
        assert_eq!(
            state.bootstrap().workspace.display_name,
            "No workspace open"
        );
    }

    #[test]
    fn bootstrap_diagnostics_come_from_the_live_bridge_store() {
        let dir = tempfile::tempdir().expect("workspace");
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);
        state.with_lsp(|bridge| {
            bridge.inject_diagnostics(
                dir.path().join("src").join("main.rs"),
                vec![lsp_diagnostic("live finding")],
            );
        });

        let snapshot = state.bootstrap();
        assert_eq!(snapshot.diagnostics.len(), 1);
        assert_eq!(snapshot.diagnostics[0].path.as_str(), "src/main.rs");
        assert!(snapshot.diagnostics[0].message.contains("live finding"));
    }

    #[test]
    fn lsp_restart_is_a_typed_error_when_settings_disable_servers() {
        let dir = tempfile::tempdir().expect("workspace");
        let mut settings = skarn_settings::Settings::default();
        settings.lsp.enabled = false;
        let state = SkarnRuntime::with_settings(settings);
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("open");
        state.trust.set_trusted(true);

        let error = state
            .dispatch(envelope(
                &state,
                FrontendCommand::LspRestart {
                    language: "rust".into(),
                },
            ))
            .expect_err("disabled servers cannot restart");
        assert_eq!(error.code, "lsp_disabled");
        assert!(!error.retryable);

        let snapshot = state.bootstrap();
        assert_eq!(snapshot.lsp_servers.len(), 1);
        assert_eq!(
            snapshot.lsp_servers[0].state,
            skarn_protocol::LspServerHealth::Failed
        );
        assert!(snapshot.lsp_servers[0]
            .error
            .as_deref()
            .unwrap_or("")
            .contains("disabled"));
    }

    // ------------------------------------------------------------------
    // Phase 10 — the embedded terminal through the real dispatch path.
    // ------------------------------------------------------------------

    #[test]
    fn folderless_permission_modes_allow_auto_and_autopilot_while_untrusted_folder_blocks() {
        let dir = tempfile::tempdir().expect("settings tempdir");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path);

        // No project open: Review, Auto, and Autopilot all persist cleanly.
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
                .expect("auto allowed in No project mode"),
            skarn_protocol::AgentModeDto::Auto
        );
        assert_eq!(
            state
                .set_permission_mode(skarn_protocol::AgentModeDto::Autopilot)
                .expect("autopilot allowed in No project mode"),
            skarn_protocol::AgentModeDto::Autopilot
        );
        assert_eq!(
            state.effective_permission_mode(),
            skarn_protocol::AgentModeDto::Autopilot
        );

        // Opening an untrusted folder MUST still gate Auto / Autopilot.
        let ws = tempfile::tempdir().expect("ws tempdir");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: ws.path().to_string_lossy().to_string(),
                },
            ))
            .expect("open folder");
        let err = state
            .set_permission_mode(skarn_protocol::AgentModeDto::Auto)
            .expect_err("untrusted folder blocks Auto");
        assert_eq!(err.code, "workspace_untrusted");
    }

    #[cfg(windows)]
    #[test]
    fn terminal_commands_are_workspace_scoped_and_die_on_a_switch() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());

        // No open workspace: create succeeds rooted at default home cwd.
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalCreate {
                    request_id: RequestId::new("terminal-request-home").expect("valid id"),
                    cols: 80,
                    rows: 24,
                },
            ))
            .expect("folderless terminal starts");
        let home_created = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .expect("folderless terminal_created was emitted");
        assert!(
            std::path::PathBuf::from(&home_created.cwd).is_dir(),
            "folderless terminal cwd must exist"
        );
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalClose {
                    terminal_id: home_created.terminal_id,
                },
            ))
            .expect("folderless terminal closes");

        let first = tempfile::tempdir().expect("first workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: first.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace opens");
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalCreate {
                    request_id: RequestId::new("terminal-request").expect("valid id"),
                    cols: 100,
                    rows: 30,
                },
            ))
            .expect("terminal starts");

        // The event stream carries the created session, rooted at the
        // workspace (not the process cwd).
        let created = state
            .events_after(0)
            .into_iter()
            .filter_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .next_back()
            .expect("terminal_created was emitted");
        assert_eq!(
            std::path::PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(first.path()).expect("canonical workspace")
            )
        );
        assert!(created.shell == "pwsh" || created.shell == "powershell");

        // Resize and input name the live session; an unknown id is typed.
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalResize {
                    terminal_id: created.terminal_id.clone(),
                    cols: 120,
                    rows: 40,
                },
            ))
            .expect("resize accepted");
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalResize {
                    terminal_id: "not-a-terminal".into(),
                    cols: 80,
                    rows: 24,
                },
            ))
            .expect_err("unknown terminal");
        assert_eq!(error.code, "terminal_not_found");

        // Switching folders closes every session: the old id is gone.
        let second = tempfile::tempdir().expect("second workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: second.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace switch");
        let error = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TerminalClose {
                    terminal_id: created.terminal_id,
                },
            ))
            .expect_err("the switch killed the session");
        assert_eq!(error.code, "terminal_not_found");
        assert_eq!(state.shutdown_terminals(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn terminal_create_payload_with_a_smuggled_cwd_still_roots_at_the_workspace() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let workspace = tempfile::tempdir().expect("workspace");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: workspace.path().to_string_lossy().to_string(),
                },
            ))
            .expect("workspace opens");

        // The hostile JSON names C:\Windows and cmd.exe. Neither field exists
        // on the wire, so the backend ignores both.
        let command: FrontendCommand = serde_json::from_str(
            r#"{"type":"terminal_create","payload":{"request_id":"smuggled","cols":80,"rows":24,"cwd":"C:\\Windows","shell":"cmd.exe"}}"#,
        )
        .expect("payload parses");
        state
            .dispatch_result(envelope(&state, command))
            .expect("terminal starts at the workspace");

        let created = state
            .events_after(0)
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::TerminalCreated(created) => Some(created),
                _ => None,
            })
            .expect("terminal_created was emitted");
        assert_eq!(
            std::path::PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(workspace.path()).expect("canonical workspace")
            )
        );
        assert_ne!(created.shell, "cmd.exe");
        state.shutdown_terminals();
    }

    // -- P1 hot-exit wiring ------------------------------------------------

    /// Seed a workspace with one file and return (tempdir, absolute path).
    fn hot_exit_workspace() -> (tempfile::TempDir, PathBuf) {
        let workspace = tempfile::tempdir().expect("workspace");
        let file = workspace.path().join("notes.txt");
        std::fs::write(&file, "baseline\n").expect("seed file");
        (workspace, file)
    }

    /// Open `notes.txt` and insert `edited\n` at the start, leaving the disk
    /// file untouched.
    fn hot_exit_open_and_edit(state: &SkarnRuntime) {
        let opened = state
            .dispatch(envelope(
                state,
                FrontendCommand::OpenFile {
                    path: WorkspacePath::new("notes.txt").expect("path"),
                },
            ))
            .expect("open file");
        let buffer = opened
            .buffers
            .iter()
            .find(|buffer| buffer.path.as_str() == "notes.txt")
            .expect("buffer present")
            .clone();
        state
            .dispatch(envelope(
                state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: buffer.buffer_id,
                    version: buffer.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: skarn_protocol::TextPosition::default(),
                        end: skarn_protocol::TextPosition::default(),
                        replacement: "edited\n".into(),
                    }],
                },
            ))
            .expect("apply edit");
    }

    #[test]
    fn hot_exit_restores_dirty_text_without_touching_disk() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let first = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        first.set_hot_exit_dir(store.path().to_path_buf());
        first
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach first");
        hot_exit_open_and_edit(&first);
        first.hot_exit_flush();
        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_some(),
            "the edit produced a snapshot"
        );

        let second = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        second.set_hot_exit_dir(store.path().to_path_buf());
        second
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach second");

        let report = second.hot_exit_restore_workspace();
        assert!(
            report.warnings.is_empty(),
            "unexpected warnings: {:?}",
            report.warnings
        );
        assert_eq!(report.restored.len(), 1);
        let restored = &report.restored[0];
        assert_eq!(restored.path.as_str(), "notes.txt");
        assert_eq!(restored.text, "edited\nbaseline\n");
        assert!(restored.dirty, "a recovered buffer must report dirty");
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "baseline\n",
            "restore never writes the file"
        );
    }

    #[test]
    fn hot_exit_discards_snapshot_when_disk_changed() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let first = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        first.set_hot_exit_dir(store.path().to_path_buf());
        first
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach first");
        hot_exit_open_and_edit(&first);
        first.hot_exit_flush();

        std::fs::write(&file, "newer on disk\n").expect("external write");

        let second = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        second.set_hot_exit_dir(store.path().to_path_buf());
        second
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach second");

        let report = second.hot_exit_restore_workspace();
        assert!(report.restored.is_empty(), "stale edits are not restored");
        assert_eq!(report.warnings.len(), 1, "{:?}", report.warnings);
        assert!(
            report.warnings[0].contains("changed on disk"),
            "warning names the reason: {}",
            report.warnings[0]
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "newer on disk\n",
            "the newer disk text survives"
        );
        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_none(),
            "a mismatched snapshot is discarded"
        );
    }

    #[test]
    fn hot_exit_clean_save_clears_the_snapshot() {
        let (workspace, file) = hot_exit_workspace();
        let store = tempfile::tempdir().expect("store");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.set_hot_exit_dir(store.path().to_path_buf());
        state
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach");
        hot_exit_open_and_edit(&state);
        state.hot_exit_flush();
        assert!(hot_exit::restore(store.path(), workspace.path())
            .expect("restore")
            .is_some());

        let buffer = state
            .bootstrap()
            .buffers
            .into_iter()
            .find(|buffer| buffer.path.as_str() == "notes.txt")
            .expect("buffer");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SaveBuffer {
                    buffer_id: buffer.buffer_id,
                },
            ))
            .expect("save");
        state.hot_exit_flush();

        assert!(
            hot_exit::restore(store.path(), workspace.path())
                .expect("restore")
                .is_none(),
            "an all-clean workspace has nothing to recover"
        );
        assert_eq!(
            std::fs::read_to_string(&file).expect("read disk"),
            "edited\nbaseline\n"
        );
    }

    #[test]
    fn hot_exit_write_failure_is_ignored_and_state_stays_usable() {
        let (workspace, _file) = hot_exit_workspace();
        let hostile = tempfile::tempdir().expect("hostile parent");
        let not_a_directory = hostile.path().join("blocked");
        std::fs::write(&not_a_directory, "not a directory").expect("seed blocker");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.set_hot_exit_dir(not_a_directory.clone());
        state
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach");
        hot_exit_open_and_edit(&state);
        state.hot_exit_flush();

        assert!(
            !not_a_directory.join("hot-exit").exists(),
            "no snapshot directory was created under a file"
        );
        assert_eq!(
            state.bootstrap().buffers.len(),
            1,
            "the editor still works after a failed snapshot write"
        );
        assert_eq!(
            state.bootstrap().buffers[0].text,
            "edited\nbaseline\n",
            "the failed snapshot does not change the buffer"
        );
    }

    #[test]
    fn hot_exit_timer_capture_is_a_no_op_without_a_workspace() {
        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.hot_exit_capture();
        state.hot_exit_flush();
        assert!(state.bootstrap().workspace.root.is_none());
    }

    #[test]
    fn startup_reconciles_preferences_and_syncs_chat_agent_and_workflow_fallback_without_frontend_call(
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let prefs_path = dir.path().join("agent-preferences.json");

        let mut settings = skarn_settings::Settings::default();
        settings.skarn.active_model = Some("stale/settings-model".into());
        settings.save_to(&settings_path).expect("save settings");

        crate::agents_preferences::save_to_path(
            &prefs_path,
            &crate::agents_preferences::AgentPreferences {
                selected_model: "mistralai/mistral-large-4-1t-a52b".into(),
                ..Default::default()
            },
        )
        .expect("save prefs");

        // Startup alone must reconcile without calling get_agent_preferences.
        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        assert_eq!(
            state.sessions().active_model_id().as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
        assert_eq!(
            state.bootstrap().active_model_id.as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );
        assert_eq!(
            skarn_settings::Settings::load_from(&settings_path)
                .expect("reload settings")
                .skarn
                .active_model
                .as_deref(),
            Some("mistralai/mistral-large-4-1t-a52b")
        );

        // Chat, Agent, and Workflow all resolve the same synchronized fallback model,
        // while explicit request model_id continues to win.
        let chat_model = state.sessions().resolve_model_for_dispatch(None).unwrap();
        let agent_model = state.sessions().resolve_model_for_dispatch(None).unwrap();
        assert_eq!(chat_model.id, "mistralai/mistral-large-4-1t-a52b");
        assert_eq!(agent_model.id, "mistralai/mistral-large-4-1t-a52b");
        let explicit = state
            .sessions()
            .resolve_model_for_dispatch(Some("custom/explicit-request-model"))
            .unwrap();
        assert_eq!(explicit.id, "custom/explicit-request-model");
    }

    #[test]
    fn theme_migration_accepts_legacy_dark_alias_and_normalizes_to_skarn_dark() {
        // skarn-v1-migration-compat
        let path = temp_settings_path("theme-migration-alias");
        let _ = std::fs::remove_file(&path);
        std::fs::write(&path, br#"{"_v":1,"ui":{"theme":"selora-dark"}}"#) // skarn-v1-migration-compat
            .expect("write legacy theme");

        let state = SkarnRuntime::from_settings_path(path.clone());
        assert_eq!(
            state.bootstrap().settings.theme,
            "skarn-dark",
            "settings_view must surface selora-dark as skarn-dark" // skarn-v1-migration-compat
        );

        let returned = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        theme: Some("selora-dark".into()), // skarn-v1-migration-compat
                        ..Default::default()
                    },
                },
            ))
            .expect("legacy theme alias is accepted");
        assert_eq!(returned.settings.theme, "skarn-dark");
        let persisted = skarn_settings::Settings::load_from(&path).expect("reload");
        assert_eq!(persisted.ui.theme, "skarn-dark");

        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn stage4_laya_probe_install_selftest_rollback_uninstall_lifecycle() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            temp.path().join("settings.json"),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let probe_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::ProbeLayaHardware))
            .expect("probe hardware");
        assert!(matches!(
            probe_reply,
            CommandResultDto::Decision(DecisionCommandReplyDto::LayaHardware(_))
        ));

        // Seed a prior version v0.9 so rollback after install_dev_mock succeeds cleanly.
        state
            .laya_manager
            .install_dev_mock_version("0.9.0", skarn_decision::LayaInstallProfile::CpuOnly)
            .expect("install previous version");

        let install_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::InstallLaya {
                    profile: LayaProfileDto::Recommended,
                },
            ))
            .expect("install laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(status)) = install_reply
        else {
            panic!("expected LayaStatus reply");
        };
        assert!(matches!(
            status.lifecycle,
            LayaLifecycleStateDto::Ready { .. }
        ));
        assert_eq!(status.previous_version.as_deref(), Some("0.9.0"));

        let selftest_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::SelfTestLaya))
            .expect("self test laya");
        assert!(matches!(
            selftest_reply,
            CommandResultDto::Decision(DecisionCommandReplyDto::LayaSelfTest(ref r)) if r.passed
        ));

        let rollback_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::RollbackLaya))
            .expect("rollback laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(rb)) = rollback_reply
        else {
            panic!("expected LayaStatus after rollback");
        };
        assert_eq!(rb.active_version.as_deref(), Some("0.9.0"));

        let uninstall_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::UninstallLaya))
            .expect("uninstall laya");
        let CommandResultDto::Decision(DecisionCommandReplyDto::LayaStatus(un)) = uninstall_reply
        else {
            panic!("expected LayaStatus after uninstall");
        };
        assert_eq!(un.lifecycle, LayaLifecycleStateDto::NotInstalled);
    }

    #[test]
    fn stage4_decision_provider_keys_status_never_leak_secrets_and_honor_local_only() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SetDecisionProviderKey {
                    provider: DecisionProviderKindDto::Gemini,
                    api_key: "AIzaSyStage4TopSecretDecisionKey123".into(),
                },
            ))
            .expect("set gemini key");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderStatus(status)) = reply
        else {
            panic!("expected ProviderStatus reply");
        };
        assert!(status.gemini_key_configured);
        assert!(!status.jev_key_configured);

        let boot_json = serde_json::to_string(&state.bootstrap()).expect("serialize bootstrap");
        assert!(!boot_json.contains("AIzaSyStage4TopSecretDecisionKey123"));

        // Enable local_only and verify cloud provider test is blocked cleanly.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        local_only: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("enable local_only");
        let settings_disk = std::fs::read_to_string(&settings_path).expect("read settings.json");
        assert!(!settings_disk.contains("AIzaSyStage4TopSecretDecisionKey123"));

        let test_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::TestDecisionProvider {
                    provider: DecisionProviderKindDto::Gemini,
                },
            ))
            .expect("test cloud under local_only");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderTest(res)) = test_reply
        else {
            panic!("expected ProviderTest reply");
        };
        assert!(!res.ok);
        assert!(res.message.contains("local_only"));

        let del_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::DeleteDecisionProviderKey {
                    provider: DecisionProviderKindDto::Gemini,
                },
            ))
            .expect("delete gemini key");
        let CommandResultDto::Decision(DecisionCommandReplyDto::ProviderStatus(after_del)) =
            del_reply
        else {
            panic!("expected ProviderStatus after delete");
        };
        assert!(!after_del.gemini_key_configured);
    }

    #[test]
    fn stage4_decision_telemetry_and_isolated_ab_eval_commands() {
        let temp = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            temp.path().join("settings.json"),
            Arc::new(Mutex::new(Ok(Some("test-key".into())))),
        );

        let eval_reply = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::RunDecisionEval {
                    include_live_cloud: false,
                },
            ))
            .expect("run decision eval");
        let CommandResultDto::Decision(DecisionCommandReplyDto::EvalReport(report)) = eval_reply
        else {
            panic!("expected EvalReport reply");
        };
        assert_eq!(report.total_traces, 28);
        assert_eq!(report.providers.len(), 3);

        // Eval MUST remain isolated from live DecisionTelemetrySink.
        let telemetry_reply = state
            .dispatch_result(envelope(&state, FrontendCommand::GetDecisionTelemetry))
            .expect("get telemetry");
        let CommandResultDto::Decision(DecisionCommandReplyDto::Telemetry(entries)) =
            telemetry_reply
        else {
            panic!("expected Telemetry reply");
        };
        assert!(entries.is_empty());
    }

    #[test]
    fn card_m1_non_chat_filtering_enabled_allowlist_and_custom_models_persist() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = "https://integrate.api.nvidia.com/v1".into();
        initial.save_to(&settings_path).expect("seed settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("nvapi-test".into())))),
        );

        let raw_catalog = vec![
            "z-ai/glm-5.3-flash",
            "nvidia/nemotron-3.5-super",
            "anthropic/claude-sonnet-4-5",
            "openai/gpt-4o",
            "snowflake/arctic-embed-l",
            "nvidia/nvclip",
            "nvidia/nemoguard-content-safety",
            "nvidia/riva-translate-4b-instruct",
            "d-wave/ising-calibration",
        ]
        .into_iter()
        .map(|id| {
            let mut m = skarn_ai::Model {
                id: id.into(),
                display_name: id.into(),
                context_window: None,
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: skarn_ai::ToolCapability::Unknown,
                tool_support_status: skarn_ai::ToolSupportStatus::Unverified,
                model_category: skarn_ai::ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: false,
                available: true,
                family: String::new(),
            };
            skarn_ai::apply_model_policy("https://integrate.api.nvidia.com/v1", &mut m);
            m
        })
        .collect::<Vec<_>>();

        state.sessions().set_models_and_connection(
            raw_catalog,
            skarn_protocol::ConnectionStatus::Connected,
            Some("z-ai/glm-5.3-flash".into()),
        );

        // Default (empty enabled_models): non-chat models are filtered out of BootstrapState.models,
        // while BootstrapState.discovered_models preserves the full catalog with categories.
        let boot = state.bootstrap();
        assert_eq!(boot.active_provider_id.as_deref(), Some("custom"));
        assert_eq!(boot.discovered_models.len(), 9);
        assert_eq!(boot.models.len(), 4);
        assert!(boot
            .models
            .iter()
            .all(|m| m.model_category == skarn_protocol::ModelCategoryDto::Chat));
        assert!(boot
            .models
            .iter()
            .all(|m| m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Verified));

        // Add custom model ID -> appears in models & persists.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::AddCustomProviderModel {
                    provider_id: "custom".into(),
                    model_id: "acme/custom-agent-v1".into(),
                },
            ))
            .expect("add custom model");
        let after_custom = state.bootstrap();
        assert!(after_custom
            .models
            .iter()
            .any(|m| m.id == "acme/custom-agent-v1"
                && m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Unverified));

        // Curate enabled_models allowlist -> only selected models show in BootstrapState.models.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetProviderEnabledModels {
                    provider_id: "custom".into(),
                    model_ids: vec!["z-ai/glm-5.3-flash".into(), "acme/custom-agent-v1".into()],
                },
            ))
            .expect("set enabled models");
        let after_curate = state.bootstrap();
        let ids: Vec<&str> = after_curate.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["z-ai/glm-5.3-flash", "acme/custom-agent-v1"]);

        // Simulate restart and verify persistence of enabled_models and custom_models.
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("nvapi-test".into())))),
        );
        let restarted_boot = restarted.bootstrap();
        let cfg = restarted_boot
            .settings
            .provider_models
            .get("custom")
            .expect("custom provider config persisted");
        assert_eq!(
            cfg.enabled_models,
            vec!["z-ai/glm-5.3-flash", "acme/custom-agent-v1"]
        );
        assert_eq!(cfg.custom_models, vec!["acme/custom-agent-v1"]);

        // Remove custom model -> removes from both custom_models and enabled_models.
        restarted
            .dispatch(envelope(
                &restarted,
                FrontendCommand::RemoveCustomProviderModel {
                    provider_id: "custom".into(),
                    model_id: "acme/custom-agent-v1".into(),
                },
            ))
            .expect("remove custom model");
        let after_remove = restarted.bootstrap();
        let cfg_after = after_remove
            .settings
            .provider_models
            .get("custom")
            .expect("custom config remains with enabled_models");
        assert!(cfg_after.custom_models.is_empty());
        assert_eq!(cfg_after.enabled_models, vec!["z-ai/glm-5.3-flash"]);
    }

    #[test]
    fn card_m1_probe_model_tool_support_wiremock_caches_across_restarts_and_honors_local_only() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "object": "list",
                    "data": [
                        { "id": "acme/probe-ok", "object": "model" },
                        { "id": "acme/probe-no-tools", "object": "model" }
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/probe-ok" }),
                ))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "choices": [{
                        "message": {
                            "role": "assistant",
                            "content": null,
                            "tool_calls": [{
                                "id": "call_probe_ok",
                                "type": "function",
                                "function": {
                                    "name": "skarn_probe_echo",
                                    "arguments": "{\"text\":\"ok\"}"
                                }
                            }]
                        }
                    }]
                })))
                .expect(1)
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/probe-no-tools" }),
                ))
                .respond_with(
                    ResponseTemplate::new(400)
                        .set_body_string("This model does not support tool calling"),
                )
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = format!("{}/v1", server.uri());
        initial.save_to(&settings_path).expect("save settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            state.sessions().connect_probe(state.event_log()).await;
        });

        // Both models start Unverified.
        let boot_before = state.bootstrap();
        assert_eq!(boot_before.models.len(), 2);
        assert!(boot_before
            .models
            .iter()
            .all(|m| m.tool_support_status == skarn_protocol::ToolSupportStatusDto::Unverified));

        // 1. Probe acme/probe-ok -> Verified.
        let boot_ok = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/probe-ok".into(),
                },
            ))
            .expect("probe ok succeeds");
        let ok_model = boot_ok
            .models
            .iter()
            .find(|m| m.id == "acme/probe-ok")
            .unwrap();
        assert_eq!(
            ok_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Verified
        );
        assert_eq!(
            ok_model.tool_capability,
            skarn_protocol::ToolCapabilityDto::Supported
        );

        // 2. Probe acme/probe-no-tools -> Unsupported.
        let boot_unsup = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/probe-no-tools".into(),
                },
            ))
            .expect("probe unsupported returns refreshed state");
        let unsup_model = boot_unsup
            .models
            .iter()
            .find(|m| m.id == "acme/probe-no-tools")
            .unwrap();
        assert_eq!(
            unsup_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
        assert_eq!(
            unsup_model.tool_capability,
            skarn_protocol::ToolCapabilityDto::Unsupported
        );

        // 3. Restart DesktopState from same app-data dir and re-discover catalog:
        // cached probe results must apply automatically without hitting POST /chat/completions.
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            restarted
                .sessions()
                .connect_probe(restarted.event_log())
                .await;
        });
        let restarted_boot = restarted.bootstrap();
        let ok_after = restarted_boot
            .models
            .iter()
            .find(|m| m.id == "acme/probe-ok")
            .unwrap();
        let unsup_after = restarted_boot
            .models
            .iter()
            .find(|m| m.id == "acme/probe-no-tools")
            .unwrap();
        assert_eq!(
            ok_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Verified
        );
        assert_eq!(
            unsup_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );

        // 4. local_only blocks probing remote cloud endpoints.
        restarted
            .sessions()
            .set_base_url("https://api.openai.com/v1".into());
        restarted
            .dispatch(envelope(
                &restarted,
                FrontendCommand::SettingsUpdate {
                    patch: SettingsPatchDto {
                        local_only: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("enable local_only");
        let blocked = restarted
            .dispatch_result(envelope(
                &restarted,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "openai".into(),
                    model_id: "acme/cloud-model".into(),
                },
            ))
            .expect_err("local_only must block remote probe");
        assert_eq!(blocked.code, "local_only_blocked");
    }

    #[test]
    fn p1_probe_model_tool_support_http_404_caches_unsupported_cleanly() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "object": "list",
                    "data": [
                        { "id": "acme/chat-404", "object": "model" }
                    ]
                })))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_partial_json(
                    serde_json::json!({ "model": "acme/chat-404" }),
                ))
                .respond_with(ResponseTemplate::new(404).set_body_string(
                    r#"{"status":404,"title":"Not Found","detail":"404 page not found"}"#,
                ))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");

        let mut initial = skarn_settings::Settings::default();
        initial.skarn.base_url = format!("{}/v1", server.uri());
        initial.save_to(&settings_path).expect("save settings");

        let state = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path.clone(),
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            state.sessions().connect_probe(state.event_log()).await;
        });

        // Probe hitting HTTP 404 returns cleanly (Ack/Bootstrap, no error paragraph) and caches Unsupported.
        let boot_after = state
            .dispatch(envelope(
                &state,
                FrontendCommand::ProbeModelToolSupport {
                    provider_id: "custom".into(),
                    model_id: "acme/chat-404".into(),
                },
            ))
            .expect("HTTP 404 probe must not bubble raw gateway failure");
        let model_after = boot_after
            .models
            .iter()
            .find(|m| m.id == "acme/chat-404")
            .unwrap();
        assert_eq!(
            model_after.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
        assert_eq!(
            model_after.tool_capability,
            skarn_protocol::ToolCapabilityDto::Unsupported
        );

        let cache_path = temp.path().join("tool-capability-cache.json");
        let cache_raw =
            std::fs::read_to_string(&cache_path).expect("tool-capability-cache.json exists");
        assert!(cache_raw.contains("acme/chat-404"));
        assert!(cache_raw.to_ascii_lowercase().contains("unsupported"));

        // Restarting applies cached Unsupported without firing another POST /chat/completions (Mock::expect(1)).
        let restarted = SkarnRuntime::from_settings_path_with_mutable_key(
            settings_path,
            Arc::new(Mutex::new(Ok(Some("sk-probe-secret".into())))),
        );
        crate::async_rt::block_on(async {
            restarted
                .sessions()
                .connect_probe(restarted.event_log())
                .await;
        });
        let restarted_model = restarted
            .bootstrap()
            .models
            .into_iter()
            .find(|m| m.id == "acme/chat-404")
            .unwrap();
        assert_eq!(
            restarted_model.tool_support_status,
            skarn_protocol::ToolSupportStatusDto::Unsupported
        );
    }

    #[test]
    fn search_mentions_discovers_workspace_files_skills_and_handles_scratch_mode() {
        let temp = tempfile::tempdir().expect("tempdir");
        let settings_path = temp.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path);

        // Scratch / No Project mode returns empty workspace files without failing.
        let scratch_res = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SearchMentions {
                    query: "bridge".into(),
                    limit: Some(25),
                },
            ))
            .expect("SearchMentions succeeds in scratch mode");
        match scratch_res {
            CommandResultDto::Mentions(result) => {
                assert!(!result.has_workspace);
                assert!(
                    result.items.iter().all(|item| {
                        item.kind != skarn_protocol::MentionEntryKindDto::File
                            && item.kind != skarn_protocol::MentionEntryKindDto::Folder
                    }),
                    "Scratch mode must never return file/folder mentions"
                );
            }
            other => panic!("unexpected result: {other:?}"),
        }

        // Open real workspace with gitignore, source file, and .agents/skills/*/SKILL.md
        let workspace_dir = temp.path().join("project");
        std::fs::create_dir_all(workspace_dir.join("src")).unwrap();
        std::fs::create_dir_all(workspace_dir.join(".agents/skills/check-skill")).unwrap();
        std::fs::write(workspace_dir.join(".gitignore"), "ignored.log\n").unwrap();
        std::fs::write(workspace_dir.join("src/bridge.rs"), "pub fn ping() {}\n").unwrap();
        std::fs::write(workspace_dir.join("ignored.log"), "secret\n").unwrap();
        std::fs::write(
            workspace_dir.join(".agents/skills/check-skill/SKILL.md"),
            "---\nname: check-skill\ndescription: Verify skill discovery\n---\nAlways check types.\n",
        )
        .unwrap();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: workspace_dir.to_string_lossy().into_owned(),
                },
            ))
            .expect("SelectProject succeeds");

        let boot = state.bootstrap();
        assert!(
            boot.available_skills.iter().any(|s| s.name == "check-skill"
                && s.description.as_deref() == Some("Verify skill discovery")),
            "BootstrapState.available_skills should surface workspace skills"
        );

        let ws_res = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::SearchMentions {
                    query: "bridge".into(),
                    limit: Some(25),
                },
            ))
            .expect("SearchMentions succeeds in workspace mode");
        match ws_res {
            CommandResultDto::Mentions(result) => {
                assert!(result.has_workspace);
                assert!(result.items.iter().any(|item| item.path == "src/bridge.rs"));
                assert!(
                    !result
                        .items
                        .iter()
                        .any(|item| item.path.contains("ignored.log")),
                    ".gitignore entries must stay excluded"
                );
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn set_startup_mode_and_keep_running_in_tray_persist_and_project_on_bootstrap() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path.clone());

        let initial = state.bootstrap();
        assert_eq!(
            initial.startup_mode,
            skarn_protocol::StartupMode::EditorSplit
        );
        assert_eq!(initial.last_active_surface, "editor");
        assert!(!initial.keep_running_in_tray);

        let after_mode = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetStartupMode {
                    mode: skarn_protocol::StartupMode::AgentsStandalone,
                },
            ))
            .expect("SetStartupMode succeeds");
        assert_eq!(
            after_mode.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert_eq!(
            after_mode.settings.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );

        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert_eq!(
            persisted.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert!(matches!(
            state.events_after(0).last().map(|e| &e.payload),
            Some(FrontendEvent::BootstrapState(snap))
                if snap.startup_mode == skarn_protocol::StartupMode::AgentsStandalone
        ));

        let after_tray = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetKeepRunningInTray { enabled: true },
            ))
            .expect("SetKeepRunningInTray(true) succeeds");
        assert!(after_tray.keep_running_in_tray);
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert!(persisted.keep_running_in_tray);
        assert_eq!(
            persisted.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );

        let seq_before_disable = state.log.snapshot_sequence();
        let after_disable = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetKeepRunningInTray { enabled: false },
            ))
            .expect("SetKeepRunningInTray(false) succeeds");
        assert!(!after_disable.keep_running_in_tray);
        let persisted = skarn_settings::Settings::load_from(&settings_path).expect("load settings");
        assert!(!persisted.keep_running_in_tray);
        assert!(matches!(
            state.events_after(seq_before_disable).last().map(|e| &e.payload),
            Some(FrontendEvent::BootstrapState(snap)) if !snap.keep_running_in_tray
        ));

        // Verify relaunching SkarnRuntime from disk restores the persisted values.
        let reloaded = SkarnRuntime::from_settings_path(settings_path);
        let reloaded_boot = reloaded.bootstrap();
        assert_eq!(
            reloaded_boot.startup_mode,
            skarn_protocol::StartupMode::AgentsStandalone
        );
        assert!(!reloaded_boot.keep_running_in_tray);
    }

    struct ReadyMockPlane {
        id: skarn_protocol::PlaneId,
        available: Arc<AtomicBool>,
    }

    impl crate::plane::ExecutionPlane for ReadyMockPlane {
        fn descriptor(&self) -> skarn_protocol::PlaneDescriptor {
            let available = self.available.load(Ordering::Acquire);
            skarn_protocol::PlaneDescriptor {
                id: self.id.clone(),
                kind: skarn_protocol::PlaneKind::CustomAcp,
                display_name: "Mock Ready Plane".into(),
                capabilities: skarn_protocol::PlaneCapabilities::default(),
                available,
                resolved_path: available.then(|| "/opt/mock/bin/mock".into()),
                auth_state: if available {
                    skarn_protocol::PlaneAuthState::Unknown
                } else {
                    skarn_protocol::PlaneAuthState::NotInstalled
                },
                models: Vec::new(),
                slash_commands: Vec::new(),
                account_label: None,
            }
        }

        fn start_turn(
            &self,
            _engine: &Arc<SessionEngine>,
            _request: crate::plane::PlaneTurnRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }

        fn cancel_turn(
            &self,
            _engine: &SessionEngine,
            _request: crate::plane::PlaneCancelRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }

        fn respond_approval(
            &self,
            _engine: &SessionEngine,
            _request: crate::plane::PlaneApprovalRequest,
        ) -> Result<(), ProtocolErrorDto> {
            Ok(())
        }
    }

    #[test]
    fn last_execution_plane_persists_without_ghost_session_and_routes_turn_one_with_fallback() {
        let dir = tempfile::tempdir().expect("tempdir");
        let repo = tempfile::tempdir().expect("repo");
        let settings_path = dir.path().join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path.clone());
        let mock_id = skarn_protocol::PlaneId::new("mock_ready_plane").unwrap();
        let mock_available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: mock_id.clone(),
            available: Arc::clone(&mock_available),
        }));
        state.plane_updater().discovery_cache().replace(
            &mock_id,
            skarn_protocol::PlaneAuthState::Authenticated,
            Some("Example Pro".into()),
            vec![skarn_protocol::PlaneModelOptionDto {
                id: "mock-model-high".into(),
                display_name: "Mock Model (High)".into(),
                description: None,
                base_id: Some("mock-model".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            Some("Loaded 1 model".into()),
        );

        // Saving last_execution_plane persists to settings.json with zero ghost sessions.
        let after_save = state
            .set_last_execution_plane(&mock_id)
            .expect("save last execution plane");
        assert_eq!(
            after_save.settings.last_execution_plane.as_deref(),
            Some("mock_ready_plane")
        );
        assert!(after_save.agent_sessions.is_empty());
        assert!(after_save.chat.sessions.is_empty());
        assert_eq!(state.effective_default_plane(), mock_id);

        // Reloading from disk preserves last_execution_plane (and falls back cleanly when unregistered).
        let reloaded = SkarnRuntime::from_settings_path(settings_path.clone());
        assert_eq!(
            reloaded
                .bootstrap()
                .settings
                .last_execution_plane
                .as_deref(),
            Some("mock_ready_plane")
        );
        assert_eq!(
            reloaded.effective_default_plane(),
            skarn_protocol::PlaneId::native_skarn()
        );

        // Open workspace and create session directly on chosen draft plane + model + effort.
        let open_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-open-ws").unwrap(),
            session_id: None,
            payload: FrontendCommand::OpenFolderAt {
                root: repo.path().to_string_lossy().into_owned(),
            },
        };
        let ws_id = state
            .dispatch(open_env)
            .expect("open workspace")
            .workspace
            .id;
        let create_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(ws_id.clone()),
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-create-draft").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: Some(mock_id.clone()),
                model_id: Some("mock-model-high".into()),
                reasoning_effort: Some("high".into()),
            },
        };
        let created_id = match state
            .dispatch_result(create_env)
            .expect("create session on mock plane")
        {
            CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let created_summary = state
            .bootstrap()
            .agent_sessions
            .into_iter()
            .find(|s| s.session_id == created_id)
            .expect("created session present");
        assert_eq!(created_summary.plane_id, mock_id);
        assert_eq!(created_summary.model.as_deref(), Some("mock-model-high"));
        assert_eq!(created_summary.reasoning_effort.as_deref(), Some("high"));

        // When plane transitions to AuthRequired, fallback returns native_skarn and ignores external model_id.
        state.plane_updater().discovery_cache().replace(
            &mock_id,
            skarn_protocol::PlaneAuthState::AuthRequired,
            Some("Stale Label".into()),
            vec![skarn_protocol::PlaneModelOptionDto {
                id: "stale-model".into(),
                display_name: "Stale".into(),
                description: None,
                base_id: None,
                effort: None,
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            Some("Sign-in required".into()),
        );
        let enriched = state.plane_descriptor(&mock_id).expect("descriptor");
        assert_eq!(
            enriched.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
        );
        assert_eq!(enriched.account_label, None);
        assert!(enriched.models.is_empty());
        assert_eq!(
            state.effective_default_plane(),
            skarn_protocol::PlaneId::native_skarn()
        );

        let fallback_env = RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(ws_id),
            core_instance_id: Some(state.bootstrap().core_instance_id),
            request_id: RequestId::new("req-create-fallback").unwrap(),
            session_id: None,
            payload: FrontendCommand::CreateSession {
                isolation: skarn_protocol::WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: Some(mock_id),
                model_id: Some("mock-model-high".into()),
                reasoning_effort: None,
            },
        };
        let fallback_id = match state
            .dispatch_result(fallback_env)
            .expect("create fallback session")
        {
            CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let fallback_summary = state
            .bootstrap()
            .agent_sessions
            .into_iter()
            .find(|s| s.session_id == fallback_id)
            .expect("fallback session present");
        assert_eq!(
            fallback_summary.plane_id,
            skarn_protocol::PlaneId::native_skarn()
        );
        assert_ne!(fallback_summary.model.as_deref(), Some("mock-model-high"));

        // Invalid plane id rejected cleanly without modifying settings.
        let bad_err = state
            .apply_settings_update(
                SettingsPatchDto {
                    last_execution_plane: Some("bad\nid".into()),
                    ..Default::default()
                },
                None,
            )
            .expect_err("invalid plane id must be rejected");
        assert_eq!(bad_err.code, "invalid_settings_plane");

        // Clearing with empty string resets last_execution_plane to None.
        let cleared = state
            .apply_settings_update(
                SettingsPatchDto {
                    last_execution_plane: Some(String::new()),
                    ..Default::default()
                },
                None,
            )
            .expect("clear last execution plane");
        assert_eq!(cleared.settings.last_execution_plane, None);
        mock_available.store(false, Ordering::Release);
    }

    #[test]
    fn authenticated_antigravity_usage_guard_never_emits_login_prompt() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        // Register an available mock Antigravity descriptor so the test is Linux-safe even without `agy` installed.
        let available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: agy_id.clone(),
            available,
        }));
        state.plane_updater().apply_antigravity_probe_result(
            &state.event_log(),
            &agy_id,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Google AI Pro · Trial".into()),
                models: Vec::new(),
                slash_commands: Vec::new(),
            },
            None,
        );

        let stale_auth_snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id.clone(),
            status: skarn_protocol::PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(1_766_910_000),
            note: Some("Run `agy acp --login` to view quota".to_owned()),
        };
        let guarded = state.guard_plane_usage_snapshot(stale_auth_snap);
        assert_eq!(
            guarded.status,
            skarn_protocol::PlaneUsageStatus::Unavailable
        );
        assert!(guarded.groups.is_empty());
        assert_eq!(guarded.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(
            guarded.note.as_deref(),
            Some("Quota meter unavailable in isolated ACP mode")
        );
        assert!(!guarded
            .note
            .as_deref()
            .unwrap_or_default()
            .contains("agy acp --login"));
    }

    #[test]
    fn authenticated_isolated_antigravity_usage_passes_zero_percent_and_weekly_windows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let state = SkarnRuntime::from_settings_path(dir.path().join("settings.json"));
        let agy_id = skarn_protocol::PlaneId::antigravity_acp();
        let available = Arc::new(AtomicBool::new(true));
        state.sessions().planes().register(Arc::new(ReadyMockPlane {
            id: agy_id.clone(),
            available,
        }));
        state.plane_updater().apply_antigravity_probe_result(
            &state.event_log(),
            &agy_id,
            crate::plane_discovery::AgyAcpProbeResult::Authenticated {
                account_label: Some("Example AI Pro · Trial".into()),
                models: Vec::new(),
                slash_commands: Vec::new(),
            },
            None,
        );

        let snap = skarn_protocol::PlaneUsageSnapshotDto {
            plane_id: agy_id,
            status: skarn_protocol::PlaneUsageStatus::Available,
            groups: vec![skarn_protocol::UsageGroupDto {
                name: Some("Gemini Models".into()),
                windows: vec![
                    skarn_protocol::UsageWindowDto::new(
                        skarn_protocol::UsageWindowKind::FiveHour,
                        "5h",
                        0.0,
                        Some(1_798_582_517),
                        None,
                    ),
                    skarn_protocol::UsageWindowDto::new(
                        skarn_protocol::UsageWindowKind::Weekly,
                        "7d",
                        33.44,
                        Some(1_799_076_530),
                        None,
                    ),
                ],
            }],
            credits_label: None,
            plan_label: Some("Example AI Pro · Trial".into()),
            updated_at_epoch_secs: Some(1_798_582_200),
            note: None,
        };
        let guarded = state.guard_plane_usage_snapshot(snap.clone());
        assert_eq!(guarded.status, skarn_protocol::PlaneUsageStatus::Available);
        assert_eq!(
            guarded.plan_label.as_deref(),
            Some("Example AI Pro · Trial")
        );
        assert_eq!(guarded.note, None);
        assert_eq!(guarded.groups.len(), 1);
        assert_eq!(guarded.groups[0].windows.len(), 2);
        assert!((guarded.groups[0].windows[0].remaining_percent - 0.0).abs() < 0.01);
        assert!((guarded.groups[0].windows[1].remaining_percent - 33.44).abs() < 0.01);
    }

    #[test]
    fn mask_key_handles_non_ascii_and_short_keys_without_panicking() {
        assert_eq!(mask_key(""), "••••");
        assert_eq!(mask_key("abcd"), "••••");
        assert_eq!(mask_key("12345678"), "••••");
        assert_eq!(mask_key("é€abcdefghij"), "é€ab••••ghij");
        assert_eq!(mask_key("🔑🚀🔥✨abcde"), "🔑🚀🔥✨••••bcde");
        assert_eq!(mask_key("日本語テスト文字列1234567890"), "日本語テ••••7890");
    }

    #[test]
    fn hot_exit_save_failure_emits_single_deduplicated_warning_toast() {
        let (workspace, _file) = hot_exit_workspace();
        let hostile = tempfile::tempdir().expect("hostile parent");
        let blocked = hostile.path().join("blocked");
        std::fs::write(&blocked, "not a directory").expect("seed blocker");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        state.set_hot_exit_dir(blocked);
        state
            .attach_workspace(workspace.path().to_path_buf())
            .expect("attach");
        hot_exit_open_and_edit(&state);

        // Trigger multiple failing saves.
        state.hot_exit_save_sync();
        state.hot_exit_save_sync();
        state.hot_exit_capture();
        state.hot_exit_flush();

        let warnings: Vec<_> = state
            .events_after(0)
            .into_iter()
            .filter_map(|env| match env.payload {
                FrontendEvent::Toast(toast)
                    if toast.severity == ToastSeverity::Warning
                        && toast.message.contains("recovery backup") =>
                {
                    Some(toast.message)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "repeated hot-exit save failures must emit a single warning toast, got {warnings:?}"
        );

        // A subsequent successful save re-arms the warning latch.
        let healthy = tempfile::tempdir().expect("healthy hot-exit dir");
        state.set_hot_exit_dir(healthy.path().to_path_buf());
        state.hot_exit_save_sync();
        let blocked2 = hostile.path().join("blocked2");
        std::fs::write(&blocked2, "not a directory").expect("seed second blocker");
        state.set_hot_exit_dir(blocked2);
        state.hot_exit_save_sync();

        let warnings_after_recovery: Vec<_> = state
            .events_after(0)
            .into_iter()
            .filter_map(|env| match env.payload {
                FrontendEvent::Toast(toast)
                    if toast.severity == ToastSeverity::Warning
                        && toast.message.contains("recovery backup") =>
                {
                    Some(toast.message)
                }
                _ => None,
            })
            .collect();
        assert_eq!(warnings_after_recovery.len(), 2);
    }

    #[test]
    fn settings_save_failure_emits_single_deduplicated_warning_toast() {
        let dir = tempfile::tempdir().expect("tempdir");
        let blocker = dir.path().join("not-a-dir");
        std::fs::write(&blocker, "blocked").expect("seed blocker");
        let settings_path = blocker.join("settings.json");
        let state = SkarnRuntime::from_settings_path(settings_path);
        let ws = tempfile::tempdir().expect("workspace");

        // Trigger two consecutive background save failures in `record_recent_project`.
        state.record_recent_project(ws.path());
        state.record_recent_project(ws.path());

        let warnings: Vec<_> = state
            .events_after(0)
            .into_iter()
            .filter_map(|env| match env.payload {
                FrontendEvent::Toast(toast)
                    if toast.severity == ToastSeverity::Warning
                        && toast.message.contains("Failed to save settings") =>
                {
                    Some(toast.message)
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            warnings.len(),
            1,
            "repeated settings save failures must emit a single warning toast, got {warnings:?}"
        );

        // Clearing the latch after a successful save re-arms the warning toast.
        state.clear_settings_save_warning();
        state.record_settings_save_warning(&"disk full");
        let warnings_after_reset: Vec<_> = state
            .events_after(0)
            .into_iter()
            .filter_map(|env| match env.payload {
                FrontendEvent::Toast(toast)
                    if toast.severity == ToastSeverity::Warning
                        && toast.message.contains("Failed to save settings") =>
                {
                    Some(toast.message)
                }
                _ => None,
            })
            .collect();
        assert_eq!(warnings_after_reset.len(), 2);
    }

    #[test]
    fn workspace_bootstrap_uses_local_git_only_with_unreachable_remote() {
        let dir = tempfile::tempdir().expect("repo dir");
        let repo = git2::Repository::init(dir.path()).expect("init git repo");
        repo.remote("origin", "http://127.0.0.1:1/unreachable.git")
            .expect("add unreachable remote");
        std::fs::write(dir.path().join("tracked.txt"), "hello\n").expect("write file");
        let mut index = repo.index().expect("index");
        index.add_path(std::path::Path::new("tracked.txt")).unwrap();
        index.write().unwrap();
        let tree_id = index.write_tree().unwrap();
        let tree = repo.find_tree(tree_id).unwrap();
        let sig = git2::Signature::now("Test User", "test@example.invalid").unwrap();
        repo.commit(Some("HEAD"), &sig, &sig, "init", &tree, &[])
            .expect("initial commit");
        std::fs::write(dir.path().join("dirty.txt"), "untracked\n").expect("write dirty file");

        let state = SkarnRuntime::with_settings(skarn_settings::Settings::default());
        let start = std::time::Instant::now();
        state
            .attach_workspace(dir.path().to_path_buf())
            .expect("attach workspace");
        let snapshot = state.bootstrap();
        assert!(
            start.elapsed() < std::time::Duration::from_secs(5),
            "workspace bootstrap must stay local-only and never block on remote network"
        );
        assert!(snapshot.git.branch.is_some(), "expected local branch name");
        assert!(
            snapshot
                .git
                .changed_paths
                .iter()
                .any(|p| p.as_str() == "dirty.txt"),
            "expected local dirty status in bootstrap: {:?}",
            snapshot.git.changed_paths
        );
    }
}
