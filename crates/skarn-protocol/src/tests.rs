#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::workflow::default_workflow_max_cost_usd;
    use std::collections::BTreeMap;

    fn wid(v: &str) -> WorkspaceId {
        WorkspaceId::new(v).unwrap()
    }
    fn cid(v: &str) -> CoreInstanceId {
        CoreInstanceId::new(v).unwrap()
    }
    fn sid(v: &str) -> SessionId {
        SessionId::new(v).unwrap()
    }
    fn bid(v: &str) -> BufferId {
        BufferId::new(v).unwrap()
    }
    fn rid(v: &str) -> RequestId {
        RequestId::new(v).unwrap()
    }
    fn tid(v: &str) -> TurnId {
        TurnId::new(v).unwrap()
    }
    fn aid(v: &str) -> ApprovalId {
        ApprovalId::new(v).unwrap()
    }
    fn sample() -> BootstrapState {
        BootstrapState {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: cid("core-1"),
            snapshot_sequence: 8,
            workspace: WorkspaceDto {
                id: wid("workspace-1"),
                core_instance_id: cid("core-1"),
                root: Some("C:/workspace".into()),
                display_name: "workspace".into(),
            },
            buffers: vec![BufferSnapshotDto {
                buffer_id: bid("buffer-1"),
                path: WorkspacePath::new("src/main.rs").unwrap(),
                language: "rust".into(),
                text: "fn main() {}".into(),
                version: 3,
                dirty: false,
                selection: Some(Selection {
                    anchor: TextPosition::default(),
                    active: TextPosition {
                        line: 0,
                        utf16_column: 2,
                    },
                    version: 3,
                }),
            }],
            active_buffer_id: Some(bid("buffer-1")),
            file_tree: FileTreeDto { root: None },
            models: vec![],
            discovered_models: vec![],
            active_provider_id: None,
            active_model_id: None,
            connection: ConnectionStatus::Disconnected,
            chat: ChatStateDto {
                pending_approvals: Vec::new(),
                sessions: vec![SessionDto {
                    session_id: sid("session-1"),
                    title: "Welcome".into(),
                    message_ids: vec![],
                    active: true,
                    plan_phase: PlanPhaseDto::Executing,
                    plan: None,
                    todos: vec![],
                    created_at: None,
                    updated_at: None,
                    model_id: None,
                    branch_name: None,
                    pinned: false,
                    reasoning_effort: None,
                    last_error: None,
                    project_path: None,
                    project_name: None,
                    handoff_events: vec![],
                    context_usage: None,
                }],
                messages: vec![],
                active_session_id: None,
                active_request_id: None,
                active_turn_id: None,
                pending_approval: None,
                todos: vec![],
            },
            settings: SettingsViewDto {
                reduced_motion: false,
                theme: "skarn-dark".into(),
                keybind_command_palette: "Ctrl+Shift+P".into(),
                keybind_toggle_chat: "Ctrl+L".into(),
                keybind_fuzzy_find: "Ctrl+P".into(),
                keybind_save: "Ctrl+S".into(),
                editor_font_size: 14,
                editor_tab_size: 4,
                editor_word_wrap: false,
                check_for_updates: true,
                disabled_providers: vec![],
                workspace_trusted: false,
                local_only: false,
                workspace_local_only: None,
                effective_local_only: false,
                jev_key_configured: false,
                gemini_key_configured: false,
                custom_decision_key_configured: false,
                decision_providers: None,
                provider_models: BTreeMap::new(),
                plane_binaries: PlaneBinaryOverridesDto::default(),
                plane_install_root: None,
                default_plane_install_root: None,
                last_execution_plane: None,
                startup_mode: StartupMode::EditorSplit,
            },
            // §1.1: the Z1 stub values (280/220, agent dock open) were
            // diagnostic placeholders — Z2's fixture carries the table's
            // values (240 / 360-closed / 200-closed).
            layout: LayoutDto {
                primary_sidebar_width_px: PRIMARY_SIDEBAR_DEFAULT_PX,
                agent_dock_width_px: AGENT_DOCK_DEFAULT_PX,
                agent_dock_open: false,
                bottom_dock_height_px: BOTTOM_DOCK_DEFAULT_PX,
                bottom_dock_open: false,
                bottom_view: SurfaceId::Terminal,
                editor_splits: 1,
                activity_view: SurfaceId::Files,
                primary_sidebar_open: true,
            },
            layout_constraints: LayoutConstraintsDto::from_constants(),
            git: GitStatusDto {
                branch: None,
                changed_paths: vec![],
                staged_paths: vec![],
                files: vec![],
                conflicts: vec![],
            },
            diagnostics: vec![],
            lsp_servers: vec![],
            feature_flags: FeatureFlagsDto {
                agent: false,
                git: false,
                search: false,
                editor: true,
                later_slices: vec!["agent".into(), "lsp".into()],
            },
            workflows: vec![],
            agent_sessions: vec![],
            scoped_grants: vec![],
            rules_in_effect: vec![],
            turn_checkpoints: vec![],
            active_project_path: None,
            recent_projects: vec![],
            available_skills: vec![],
            startup_mode: StartupMode::EditorSplit,
            last_active_surface: default_last_active_surface(),
            keep_running_in_tray: false,
            plane_usage: BTreeMap::new(),
            plane_updates: BTreeMap::new(),
            plane_installs: BTreeMap::new(),
        }
    }
    #[test]
    fn bootstrap_round_trip() {
        let state = sample();
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(
            serde_json::from_str::<BootstrapState>(&json).unwrap(),
            state
        );
    }

    /// P1 settings slice: a pre-P1 wire view (only the original four fields)
    /// deserializes with the documented editor/keybind defaults.
    #[test]
    fn settings_view_old_wire_uses_editor_and_keybind_defaults() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":true,"theme":"light","keybind_command_palette":"F2","keybind_toggle_chat":"Alt+L"}"#,
        )
        .expect("pre-P1 view must load");
        assert!(view.reduced_motion);
        assert_eq!(view.theme, "light");
        assert_eq!(view.keybind_command_palette, "F2");
        assert_eq!(view.keybind_toggle_chat, "Alt+L");
        assert_eq!(view.editor_font_size, 14);
        assert_eq!(view.editor_tab_size, 4);
        assert!(!view.editor_word_wrap);
        assert_eq!(view.keybind_fuzzy_find, "Ctrl+P");
        assert_eq!(view.keybind_save, "Ctrl+S");
        assert!(
            view.disabled_providers.is_empty(),
            "a pre-feature view has no providers disabled"
        );
        assert!(
            !view.workspace_trusted,
            "a pre-feature view is untrusted by default"
        );
    }

    /// The patch is additive: missing fields are `None`, so an old frontend
    /// sending only a theme still parses.
    #[test]
    fn settings_patch_old_wire_is_additive() {
        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"theme":"light"}"#).expect("old patch parses");
        assert_eq!(patch.theme.as_deref(), Some("light"));
        assert!(patch.reduced_motion.is_none());
        assert!(patch.editor_font_size.is_none());
        assert!(patch.editor_tab_size.is_none());
        assert!(patch.editor_word_wrap.is_none());
        assert!(patch.keybind_command_palette.is_none());
        assert!(patch.keybind_fuzzy_find.is_none());
        assert!(patch.keybind_toggle_chat.is_none());
        assert!(patch.keybind_save.is_none());
        assert!(patch.disabled_providers.is_none());
        assert!(patch.workspace_trusted.is_none());
    }

    /// Workspace trust: the view reports it and the patch can set it, both
    /// directions surviving serde (the desktop persists it to settings.json).
    #[test]
    fn settings_workspace_trust_round_trip() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":false,"theme":"skarn-dark","workspace_trusted":true}"#,
        )
        .expect("view with trust parses");
        assert!(view.workspace_trusted);
        assert_eq!(
            serde_json::to_value(&view).unwrap()["workspace_trusted"],
            serde_json::json!(true)
        );

        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"workspace_trusted":false}"#).expect("trust patch parses");
        assert_eq!(patch.workspace_trusted, Some(false));
        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"workspace_trusted":true}"#).expect("trust on patch parses");
        assert_eq!(patch.workspace_trusted, Some(true));
    }

    /// Settings > AI Gateway: the disabled list survives the wire in both
    /// directions, and an old view without the field still parses.
    #[test]
    fn settings_disabled_providers_round_trip() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":false,"theme":"skarn-dark","disabled_providers":["deepseek","custom"]}"#,
        )
        .expect("view with providers parses");
        assert_eq!(view.disabled_providers, vec!["deepseek", "custom"]);

        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(
            json["disabled_providers"],
            serde_json::json!(["deepseek", "custom"])
        );
        assert_eq!(
            serde_json::from_value::<SettingsViewDto>(json).unwrap(),
            view
        );

        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"disabled_providers":[]}"#).expect("empty list is a patch");
        assert_eq!(patch.disabled_providers.as_deref(), Some(&[][..]));

        let patch: SettingsPatchDto = serde_json::from_str(r#"{"disabled_providers":["ollama"]}"#)
            .expect("patch with providers parses");
        assert_eq!(
            patch.disabled_providers.as_deref(),
            Some(&["ollama".to_string()][..])
        );
    }
    #[test]
    fn phase9d_resume_picker_and_compaction_failure_round_trip() {
        let summary = AgentSessionSummaryDto {
            session_id: sid("sess-disk"),
            title: "Yesterday".into(),
            updated_at: 42,
            model: Some("test-model".into()),
            mode: "execute".into(),
            pending: Some(AgentParkSummaryDto {
                kind: "approval".into(),
                summary: "bash cargo test".into(),
            }),
            compacted: true,
            message_count: 12,
            created_at: None,
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            project_path: None,
            project_name: None,
            title_is_custom: false,
            plane_id: PlaneId::native_skarn(),
            workspace_isolation: WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
        };
        let json = serde_json::to_string(&summary).unwrap();
        assert_eq!(
            serde_json::from_str::<AgentSessionSummaryDto>(&json).unwrap(),
            summary
        );

        // A pre-9d bootstrap (no agent_sessions key) still loads the picker as
        // empty; the command/event spellings are stable.
        let mut state = sample();
        state.agent_sessions = vec![summary];
        let mut value = serde_json::to_value(&state).unwrap();
        value.as_object_mut().unwrap().remove("agent_sessions");
        let back: BootstrapState = serde_json::from_value(value).unwrap();
        assert!(back.agent_sessions.is_empty());

        assert_eq!(
            serde_json::to_string(&FrontendCommand::ListAgentSessions).unwrap(),
            r#"{"type":"list_agent_sessions"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::DeleteSession {
                session_id: sid("sess-disk"),
                cleanup_worktree: false,
                force_worktree: false,
            })
            .unwrap(),
            r#"{"type":"delete_session","payload":{"session_id":"sess-disk"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SetAgentAutoApprove {
                session_id: sid("sess-disk"),
                enabled: true,
            })
            .unwrap(),
            r#"{"type":"set_agent_auto_approve","payload":{"session_id":"sess-disk","enabled":true}}"#
        );
        let failure = AgentCompactionFailedDto {
            request_id: rid("req-1"),
            session_id: sid("sess-disk"),
            turn_id: tid("turn-1"),
            message: "gateway down".into(),
            partial_summary: Some("half".into()),
        };
        let event = FrontendEvent::AgentCompactionFailed(failure.clone());
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "agent_compaction_failed");
        assert_eq!(json["payload"]["partial_summary"], "half");
    }
    #[test]
    fn serde_rejects_invalid_ids_paths() {
        assert!(serde_json::from_str::<RequestId>(r#"""#).is_err());
        assert!(serde_json::from_str::<RequestId>(&format!(
            r#""{}""#,
            "x".repeat(MAX_ID_LENGTH + 1)
        ))
        .is_err());
        assert!(serde_json::from_str::<WorkspacePath>(r#""../secret""#).is_err());
    }
    #[test]
    fn url_policy_is_https_host_only() {
        assert!(validate_external_url("https://skarn.dev/docs").is_ok());
        for value in [
            "javascript:alert(1)",
            "https:///missing-host",
            "https://user:pass@example.com",
            "http://example.com",
        ] {
            assert!(validate_external_url(value).is_err(), "{value}");
        }
    }
    #[test]
    fn command_wire_shape_is_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFolder).unwrap(),
            r#"{"type":"open_folder"}"#
        );
    }
    #[test]
    fn z4_command_wire_shapes_are_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFolderAt {
                root: "C:/work".into()
            })
            .unwrap(),
            r#"{"type":"open_folder_at","payload":{"root":"C:/work"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::RefreshTree).unwrap(),
            r#"{"type":"refresh_tree"}"#
        );

        assert_eq!(
            serde_json::to_string(&FrontendCommand::CloseFolder).unwrap(),
            r#"{"type":"close_folder"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::LspRestart {
                language: "rust".into()
            })
            .unwrap(),
            r#"{"type":"lsp_restart","payload":{"language":"rust"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFile {
                path: WorkspacePath::new("src/main.rs").unwrap()
            })
            .unwrap(),
            r#"{"type":"open_file","payload":{"path":"src/main.rs"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ApplyEditorChange {
                buffer_id: BufferId::new("buf_1").unwrap(),
                version: 3,
                changes: vec![TextChange {
                    start: TextPosition {
                        line: 0,
                        utf16_column: 0
                    },
                    end: TextPosition {
                        line: 0,
                        utf16_column: 2
                    },
                    replacement: "fn".into(),
                }],
            })
            .unwrap(),
            r#"{"type":"apply_editor_change","payload":{"buffer_id":"buf_1","version":3,"changes":[{"start":{"line":0,"utf16_column":0},"end":{"line":0,"utf16_column":2},"replacement":"fn"}]}}"#
        );
        // The empty-tree refresh round-trips from the frontend's exact shape.
        let parsed: FrontendCommand =
            serde_json::from_str(r#"{"type":"search","payload":{"query":{"query":"fn main","case_sensitive":false,"whole_word":false,"use_regex":false}}}"#)
                .unwrap();
        assert!(matches!(parsed, FrontendCommand::Search { .. }));
    }

    #[test]
    fn reveal_in_explorer_wire_shape_round_trips() {
        let reveal = serde_json::to_string(&FrontendCommand::RevealInExplorer {
            path: WorkspacePath::new("src/main.rs").unwrap(),
        })
        .unwrap();
        assert_eq!(
            reveal,
            r#"{"type":"reveal_in_explorer","payload":{"path":"src/main.rs"}}"#
        );
        let parsed: FrontendCommand = serde_json::from_str(&reveal).unwrap();
        assert!(matches!(
            parsed,
            FrontendCommand::RevealInExplorer { path } if path.as_str() == "src/main.rs"
        ));
    }

    #[test]
    fn z2_command_wire_shapes_are_stable() {
        // §2.1's exact spellings, verified against the serde envelope.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ToggleSurface {
                surface: SurfaceId::Agent
            })
            .unwrap(),
            r#"{"type":"toggle_surface","payload":{"surface":"agent"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ResizeRegion {
                region: RegionId::PrimarySidebar,
                size_px: 240.0
            })
            .unwrap(),
            r#"{"type":"resize_region","payload":{"region":"primary_sidebar","size_px":240.0}}"#
        );
        // A unit variant: no `payload` key (same shape as `open_folder`).
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SaveLayout).unwrap(),
            r#"{"type":"save_layout"}"#
        );
        // P2: the support action for the rotating crash log.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenLogs).unwrap(),
            r#"{"type":"open_logs"}"#
        );
    }
    #[test]
    fn z2_event_wire_shapes_are_stable() {
        let event = FrontendEvent::WorkspaceLayoutChanged(LayoutDto {
            primary_sidebar_width_px: 240.0,
            agent_dock_width_px: 360.0,
            agent_dock_open: false,
            bottom_dock_height_px: 200.0,
            bottom_dock_open: false,
            bottom_view: SurfaceId::Terminal,
            editor_splits: 1,
            activity_view: SurfaceId::Files,
            primary_sidebar_open: true,
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"workspace_layout_changed","payload":{"primary_sidebar_width_px":240.0,"agent_dock_width_px":360.0,"agent_dock_open":false,"bottom_dock_height_px":200.0,"bottom_dock_open":false,"bottom_view":"terminal","editor_splits":1,"activity_view":"files","primary_sidebar_open":true}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::Toast(ToastDto {
                severity: ToastSeverity::Info,
                message: "saved".into(),
            }))
            .unwrap(),
            r#"{"type":"toast","payload":{"severity":"info","message":"saved"}}"#
        );
    }
    #[test]
    fn z2_command_serde_boundary_rejects_malformed_payloads() {
        // Unknown surface/region spellings fail enum deserialization (§2.3
        // item 4) — the rejection happens at the serde boundary, before any
        // Rust arm runs.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"toggle_surface","payload":{"surface":"nonexistent"}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"resize_region","payload":{"region":"sidebar"}}"#
        )
        .is_err());
        // `size_px: null` is a type error at the same boundary.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"resize_region","payload":{"region":"primary_sidebar","size_px":null}}"#
        )
        .is_err());
    }
    #[test]
    fn layout_dto_round_trip_includes_new_fields() {
        let layout = LayoutDto {
            primary_sidebar_width_px: 320.5,
            agent_dock_width_px: 411.25,
            agent_dock_open: true,
            bottom_dock_height_px: 333.75,
            bottom_dock_open: true,
            bottom_view: SurfaceId::Problems,
            editor_splits: 3,
            activity_view: SurfaceId::Git,
            primary_sidebar_open: false,
        };
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<LayoutDto>(&json).unwrap(), layout);
        // The two new fields really ride the wire.
        assert!(json.contains(r#""activity_view":"git""#));
        assert!(json.contains(r#""primary_sidebar_open":false"#));
    }
    #[test]
    fn pre_z2_and_partial_layout_json_load_with_defaults() {
        // A pre-Z2 persisted layout (the seven old fields) deserializes with
        // the §4.2 defaults for the two new fields.
        let pre_z2 = serde_json::from_str::<LayoutDto>(
            r#"{"primary_sidebar_width_px":240.0,"agent_dock_width_px":360.0,"agent_dock_open":false,"bottom_dock_height_px":200.0,"bottom_dock_open":false,"bottom_view":"output","editor_splits":1}"#,
        )
        .unwrap();
        assert_eq!(pre_z2.activity_view, SurfaceId::Files);
        assert_eq!(pre_z2.bottom_view, SurfaceId::Terminal);
        assert!(pre_z2.primary_sidebar_open);

        // Persisted layouts referencing removed or legacy routes normalize cleanly.
        let legacy_problems_in_rail = serde_json::from_str::<LayoutDto>(
            r#"{"activity_view":"problems","bottom_view":"terminal_placeholder"}"#,
        )
        .unwrap();
        assert_eq!(legacy_problems_in_rail.activity_view, SurfaceId::Files);
        assert_eq!(legacy_problems_in_rail.bottom_view, SurfaceId::Terminal);

        let legacy_settings_in_rail = serde_json::from_str::<LayoutDto>(
            r#"{"activity_view":"settings","bottom_view":"output"}"#,
        )
        .unwrap();
        assert_eq!(legacy_settings_in_rail.activity_view, SurfaceId::Files);
        assert_eq!(legacy_settings_in_rail.bottom_view, SurfaceId::Terminal);
        // A partial (or empty) layout JSON fills every missing field with the
        // §4.2 defaults (§5.1: "every existing LayoutDto field gains a serde
        // default").
        let partial =
            serde_json::from_str::<LayoutDto>(r#"{"primary_sidebar_width_px":300.0}"#).unwrap();
        assert_eq!(
            partial,
            LayoutDto {
                primary_sidebar_width_px: 300.0,
                ..default_layout()
            }
        );
        assert_eq!(
            serde_json::from_str::<LayoutDto>(r#"{}"#).unwrap(),
            default_layout()
        );
    }
    #[test]
    fn clamp_region_size_bounds_table_and_non_finite() {
        use RegionId::*;
        // (region, input, expected) — finite out-of-range values are clamped,
        // never rejected; in-range values pass through exactly.
        for (region, input, expected) in [
            (PrimarySidebar, 100.0, PRIMARY_SIDEBAR_MIN_PX),
            (PrimarySidebar, 240.0, 240.0),
            (PrimarySidebar, 9999.0, PRIMARY_SIDEBAR_MAX_PX),
            (AgentDock, 100.0, AGENT_DOCK_MIN_PX),
            (AgentDock, 550.5, 550.5),
            (AgentDock, 600.0, AGENT_DOCK_MAX_PX),
            (BottomDock, 0.0, BOTTOM_DOCK_MIN_PX),
            (BottomDock, 200.0, 200.0),
            (BottomDock, 80_000.0, BOTTOM_DOCK_MAX_PX),
        ] {
            assert_eq!(clamp_region_size(region, input).unwrap(), expected);
        }
        // Non-finite values are rejected (the Rust-internal invariant guard).
        for region in [PrimarySidebar, AgentDock, BottomDock] {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(
                    clamp_region_size(region, value),
                    Err(ProtocolValidationError::InvalidRegionSize)
                );
            }
        }
    }
    #[test]
    fn sanitized_fixes_out_of_range_and_out_of_set_values() {
        let wedged = LayoutDto {
            primary_sidebar_width_px: f32::NAN,
            agent_dock_width_px: 9000.0,
            agent_dock_open: true,
            bottom_dock_height_px: 1.0,
            bottom_dock_open: true,
            // `agent` is not an activity view; `files` is not a bottom view.
            bottom_view: SurfaceId::Files,
            editor_splits: 0,
            activity_view: SurfaceId::Agent,
            primary_sidebar_open: true,
        };
        let sanitized = wedged.clone().sanitized();
        assert_eq!(sanitized.primary_sidebar_width_px, 240.0, "NaN → default");
        assert_eq!(sanitized.agent_dock_width_px, 600.0, "clamped to max");
        assert_eq!(sanitized.bottom_dock_height_px, 120.0, "clamped to min");
        assert_eq!(sanitized.bottom_view, SurfaceId::Terminal, "reset into set");
        assert_eq!(sanitized.editor_splits, EDITOR_SPLITS_MIN);
        assert_eq!(sanitized.activity_view, SurfaceId::Files, "reset into set");
        // Open flags are semantics, not sizes — untouched.
        assert!(sanitized.agent_dock_open);
        assert!(sanitized.bottom_dock_open);
        // A clean layout is a fixed point.
        assert_eq!(default_layout().clone().sanitized(), default_layout());
        // editor_splits clamps from above too.
        let splits = LayoutDto {
            editor_splits: 9,
            ..default_layout()
        };
        assert_eq!(splits.sanitized().editor_splits, EDITOR_SPLITS_MAX);
    }
    #[test]
    fn layout_constraints_dto_matches_constants() {
        let constraints = LayoutConstraintsDto::from_constants();
        assert_eq!(constraints.primary_sidebar_min_px, PRIMARY_SIDEBAR_MIN_PX);
        assert_eq!(constraints.primary_sidebar_max_px, PRIMARY_SIDEBAR_MAX_PX);
        assert_eq!(constraints.agent_dock_min_px, AGENT_DOCK_MIN_PX);
        assert_eq!(constraints.agent_dock_max_px, AGENT_DOCK_MAX_PX);
        assert_eq!(constraints.bottom_dock_min_px, BOTTOM_DOCK_MIN_PX);
        assert_eq!(constraints.bottom_dock_max_px, BOTTOM_DOCK_MAX_PX);
        assert_eq!(
            constraints.bottom_dock_max_workbench_ratio,
            BOTTOM_DOCK_MAX_WORKBENCH_RATIO
        );
        assert_eq!(constraints.editor_min_width_px, EDITOR_MIN_WIDTH_PX);
        assert_eq!(constraints.resize_hit_zone_min_px, RESIZE_HIT_ZONE_MIN_PX);
    }
    #[test]
    fn protocol_constants_are_the_documented_table() {
        // §1.1's table, verbatim — the single source of truth everything else
        // (settings defaults, the Z2 state bootstrap) delegates to.
        assert_eq!(PRIMARY_SIDEBAR_MIN_PX, 160.0);
        assert_eq!(PRIMARY_SIDEBAR_MAX_PX, 480.0);
        assert_eq!(PRIMARY_SIDEBAR_DEFAULT_PX, 240.0);
        assert_eq!(AGENT_DOCK_MIN_PX, 240.0);
        assert_eq!(AGENT_DOCK_MAX_PX, 600.0);
        assert_eq!(AGENT_DOCK_DEFAULT_PX, 360.0);
        assert_eq!(BOTTOM_DOCK_MIN_PX, 120.0);
        assert_eq!(BOTTOM_DOCK_MAX_PX, 800.0);
        assert_eq!(BOTTOM_DOCK_DEFAULT_PX, 200.0);
        assert_eq!(BOTTOM_DOCK_MAX_WORKBENCH_RATIO, 0.5);
        assert_eq!(EDITOR_MIN_WIDTH_PX, 400.0);
        assert_eq!(RESIZE_HIT_ZONE_MIN_PX, 6.0);
        assert_eq!(EDITOR_SPLITS_MIN, 1);
        assert_eq!(EDITOR_SPLITS_MAX, 4);
        // §4.3's valid sets.
        assert!(ACTIVITY_VIEWS.contains(&SurfaceId::Files));
        assert!(ACTIVITY_VIEWS.contains(&SurfaceId::Workflows));
        assert!(!ACTIVITY_VIEWS.contains(&SurfaceId::Problems));
        assert!(!ACTIVITY_VIEWS.contains(&SurfaceId::Agent));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Problems));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Terminal));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Decisions));
        assert!(!BOTTOM_VIEWS.contains(&SurfaceId::Files));
    }

    /// The §1.1-table default layout (§4.2's "wire shape of a full section").
    fn default_layout() -> LayoutDto {
        LayoutDto {
            primary_sidebar_width_px: 240.0,
            agent_dock_width_px: 360.0,
            agent_dock_open: false,
            bottom_dock_height_px: 200.0,
            bottom_dock_open: false,
            bottom_view: SurfaceId::Terminal,
            editor_splits: 1,
            activity_view: SurfaceId::Files,
            primary_sidebar_open: true,
        }
    }
    #[test]
    fn event_order_rejects_stale_gap_epoch() {
        let event = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: cid("core-1"),
            sequence: 4,
            request_id: None,
            session_id: None,
            payload: FrontendEvent::Error(ProtocolErrorDto {
                code: "x".into(),
                message: "x".into(),
                retryable: false,
                ..Default::default()
            }),
        };
        assert!(validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(3)).is_ok());
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(2)),
            Err(EventValidationError::SequenceGap { .. })
        ));
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-2"), None),
            Err(EventValidationError::CoreInstanceMismatch { .. })
        ));
    }
    #[test]
    fn z3_command_wire_shapes_are_stable() {
        // The four agent-dock commands, exact spellings (the Z3 contract
        // Antigravity's bridge types are built against).
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SendChat {
                request_id: rid("request-1"),
                request: ChatRequestDto {
                    session_id: sid("session-1"),
                    message: "hello".into(),
                    model_id: Some("glm-5.3".into()),
                },
            })
            .unwrap(),
            r#"{"type":"send_chat","payload":{"request_id":"request-1","request":{"session_id":"session-1","message":"hello","model_id":"glm-5.3"}}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::StopChat {
                request_id: rid("request-1"),
            })
            .unwrap(),
            r#"{"type":"stop_chat","payload":{"request_id":"request-1"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::EditMessage {
                session_id: sid("session-1"),
                message_id: MessageId::new("msg-2").unwrap(),
                content: "edited prompt".into(),
                attachments: vec![],
            })
            .unwrap(),
            r#"{"type":"edit_message","payload":{"session_id":"session-1","message_id":"msg-2","content":"edited prompt"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SendAgent {
                request_id: rid("request-1"),
                request: AgentRequestDto {
                    session_id: sid("session-1"),
                    prompt: "fix it".into(),
                    model_id: None,
                    mode: AgentModeDto::Review,
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: vec![],
                    context_mentions: vec![],
                },
            })
            .unwrap(),
            r#"{"type":"send_agent","payload":{"request_id":"request-1","request":{"session_id":"session-1","prompt":"fix it","model_id":null,"mode":"review"}}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::AgentDecision {
                resolution: None,
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                decision: DecisionDto::ApproveAllThisTurn,
            })
            .unwrap(),
            r#"{"type":"agent_decision","payload":{"request_id":"request-1","approval_id":"approval-1","decision":"approve_all_this_turn"}}"#
        );
    }
    #[test]
    fn z3_event_wire_shapes_are_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                call_id: "call_1".into(),
                tool_name: "read_file".into(),
                args_json: r#"{"path":"src/main.rs"}"#.into(),
            }))
            .unwrap(),
            r#"{"type":"tool_call_started","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","tool_name":"read_file","args_json":"{\"path\":\"src/main.rs\"}"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ToolResult(ToolResultDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                call_id: "call_1".into(),
                result_summary: "fn main() {}".into(),
                is_err: false,
                policy_blocked: false,
            }))
            .unwrap(),
            r#"{"type":"tool_result","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","result_summary":"fn main() {}","is_err":false}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                approval_id: aid("approval-1"),
                tool_name: "write_file".into(),
                path_or_command: "src/main.rs".into(),
                diff_or_input: Some("+fn main() {}".into()),
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }))
            .unwrap(),
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"write_file","path_or_command":"src/main.rs","diff_or_input":"+fn main() {}"}}"#
        );
        // A bash card: no diff (the `diff_or_input` key is absent, not null).
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                approval_id: aid("approval-1"),
                tool_name: "bash".into(),
                path_or_command: "cargo test".into(),
                diff_or_input: None,
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }))
            .unwrap(),
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"bash","path_or_command":"cargo test"}}"#
        );
        // Phase 8: a `run_workflow` card carries the confirmation payload —
        // script, confirmed command set and cap — additively (`tool_name`
        // stays `run_workflow` so the card routes to the WorkflowCard).
        let workflow_card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: aid("approval-1"),
            tool_name: "run_workflow".into(),
            path_or_command: "repo-audit".into(),
            diff_or_input: None,
            workflow: Some(WorkflowApprovalDto {
                name: "repo-audit".into(),
                script: "phase('scan');".into(),
                commands: vec!["cargo test".into(), "git status".into()],
                max_cost_usd: 5.0,
            }),
            plan: None,
            prompt: None,
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let workflow_json =
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(workflow_card.clone())).unwrap();
        assert_eq!(
            workflow_json,
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"run_workflow","path_or_command":"repo-audit","workflow":{"name":"repo-audit","script":"phase('scan');","commands":["cargo test","git status"],"max_cost_usd":5.0}}}"#
        );
        // Round-trip is identity.
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&workflow_json).unwrap(),
            FrontendEvent::ApprovalNeeded(workflow_card)
        );
        // A pre-8 (or non-workflow) card without the key still loads.
        let legacy: FrontendEvent = serde_json::from_str(
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"bash","path_or_command":"cargo test"}}"#,
        )
        .unwrap();
        match legacy {
            FrontendEvent::ApprovalNeeded(dto) => assert!(dto.workflow.is_none()),
            other => panic!("expected a legacy approval card, got {other:?}"),
        }
        // A partial payload fills the §18.1 cap default and an empty command set.
        let partial: WorkflowApprovalDto =
            serde_json::from_str(r#"{"name":"repo-audit","script":"report({})"}"#).unwrap();
        assert!(partial.commands.is_empty());
        assert_eq!(partial.max_cost_usd, default_workflow_max_cost_usd());
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                state: AgentPhase::RunningTool,
                tool_name: Some("bash".into()),
            }))
            .unwrap(),
            r#"{"type":"agent_state_changed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","state":"running_tool","tool_name":"bash"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                state: AgentPhase::Thinking,
                tool_name: None,
            }))
            .unwrap(),
            r#"{"type":"agent_state_changed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","state":"thinking"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                total_tokens: 12400,
                cost_usd: 0.041,
                num_tools: 6,
                approved: 3,
                denied: 1,
                completed: true,
                end_message: "agent turn complete".into(),
                model_id: None,
                error: None,
                context_usage: None,
            }))
            .unwrap(),
            r#"{"type":"agent_turn_done","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","total_tokens":12400,"cost_usd":0.041,"num_tools":6,"approved":3,"denied":1,"completed":true,"end_message":"agent turn complete"}}"#
        );
    }
    #[test]
    fn subagent_activity_keeps_child_transcript_separate() {
        let event = FrontendEvent::SubagentActivity(SubagentActivityDto::ToolCallStarted {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
            call_id: "call-1".into(),
            tool_name: "read_file".into(),
            args_json: r#"{"path":"src/lib.rs"}"#.into(),
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_activity","payload":{"kind":"tool_call_started","child_id":"child-1","parent_session_id":"session-1","call_id":"call-1","tool_name":"read_file","args_json":"{\"path\":\"src/lib.rs\"}"}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn subagent_cancellation_is_a_lifecycle_event_not_a_result() {
        let event = FrontendEvent::SubagentCancelled(SubagentCancelledDto {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_cancelled","payload":{"child_id":"child-1","parent_session_id":"session-1"}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn phase_9e_subagent_completion_wire_shape_is_stable() {
        // One event carries the child, the parent, the policy, the honest
        // ok/error pair, the final message and artifact refs.
        let event = FrontendEvent::SubagentCompleted(SubagentCompletedDto {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
            policy: SubagentPolicyDto::ReadOnly,
            ok: false,
            error: Some("gateway said no".into()),
            final_message: String::new(),
            artifacts: vec![SubagentArtifactDto {
                kind: "diff".into(),
                path: "src/lib.rs".into(),
            }],
            terminal_status: None,
            steps_used: None,
            max_steps: None,
            elapsed_ms: None,
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_completed","payload":{"child_id":"child-1","parent_session_id":"session-1","policy":"read_only","ok":false,"error":"gateway said no","final_message":"","artifacts":[{"kind":"diff","path":"src/lib.rs"}]}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn z3_serde_boundaries_reject_malformed_payloads() {
        // An unknown mode spelling fails at the boundary, before any Rust arm.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"send_agent","payload":{"request_id":"r","request":{"session_id":"s","prompt":"p","mode":"plan"}}}"#
        )
        .is_err());
        // An unknown decision spelling likewise.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"agent_decision","payload":{"request_id":"r","approval_id":"a","decision":"maybe"}}"#
        )
        .is_err());
        // The new event spellings round-trip through the full enum.
        let event = FrontendEvent::AgentStateChanged(AgentStateDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            state: AgentPhase::AwaitingApproval,
            tool_name: None,
        });
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn p9_todos_and_command_results_are_additive() {
        // A pre-Phase-9 chat snapshot (no todos) still loads: the additive
        // fields default to empty lists.
        let chat = serde_json::from_str::<ChatStateDto>(
            r#"{"sessions":[{"session_id":"s","title":"t","message_ids":[],"active":true}],
                "messages":[],"active_session_id":null,"active_request_id":null,
                "active_turn_id":null,"pending_approval":null}"#,
        )
        .unwrap();
        assert!(chat.todos.is_empty());
        assert!(chat.sessions[0].todos.is_empty());

        // The full list round-trips, including the status spelling.
        let with_todos = ChatStateDto {
            todos: vec![TodoDto {
                id: "t1".into(),
                title: "build".into(),
                status: TodoStatusDto::InProgress,
                active_form: None,
                updated_at: 0,
            }],
            ..chat.clone()
        };
        let json = serde_json::to_string(&with_todos).unwrap();
        assert!(json.contains(r#""status":"in_progress""#), "{json}");
        assert_eq!(
            serde_json::from_str::<ChatStateDto>(&json).unwrap(),
            with_todos
        );

        // A full snapshot still parses as the snapshot arm; an ack parses as
        // the small arm. The reply is always one JSON object.
        let snapshot = sample();
        let reply = CommandResultDto::Snapshot(Box::new(snapshot.clone()));
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            serde_json::from_str::<CommandResultDto>(&json).unwrap(),
            reply
        );
        let ack = CommandResultDto::Ack(CommandAckDto {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: cid("core-1"),
            snapshot_sequence: 42,
            acknowledged: true,
            session_id: Some(sid("session-1")),
        });
        let json = serde_json::to_string(&ack).unwrap();
        assert!(json.len() < serde_json::to_string(&snapshot).unwrap().len());
        assert_eq!(
            serde_json::from_str::<CommandResultDto>(&json).unwrap(),
            ack
        );

        // The todo event rides the additive enum spelling.
        let event = FrontendEvent::TodosChanged(TodosDto {
            session_id: sid("session-1"),
            todos: with_todos.todos.clone(),
        });
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains(r#""type":"todos_changed""#), "{json}");
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }

    #[test]
    fn pre_z3_chat_completed_and_agent_request_load_with_defaults() {
        // A pre-Z3 ChatCompletedDto (no metering) deserializes with zeros.
        let completed = serde_json::from_str::<ChatCompletedDto>(
            r#"{"request_id":"r","session_id":"s","turn_id":"t","message_id":"m","text":"hi"}"#,
        )
        .unwrap();
        assert_eq!(completed.total_tokens, 0);
        assert_eq!(completed.cost_usd, 0.0);
        // A pre-Z3 AgentRequestDto (no mode) defaults to ask_before_changes.
        let request = serde_json::from_str::<AgentRequestDto>(
            r#"{"session_id":"s","prompt":"p","model_id":null}"#,
        )
        .unwrap();
        assert!(matches!(request.mode, AgentModeDto::Review));
    }
    #[test]
    fn editor_context_round_trips_and_old_payloads_default() {
        let request = AgentRequestDto {
            session_id: sid("session-1"),
            prompt: "fix it".into(),
            model_id: None,
            mode: AgentModeDto::Review,
            reasoning_effort: None,
            system_instructions: None,
            temperature: None,
            editor_context: Some(EditorContextDto {
                path: "src/main.rs".into(),
                language: "rust".into(),
                selection: Some(Selection {
                    anchor: TextPosition {
                        line: 6,
                        utf16_column: 0,
                    },
                    active: TextPosition {
                        line: 6,
                        utf16_column: 13,
                    },
                    version: 3,
                }),
                dirty: true,
            }),
            attachments: vec![],
            context_mentions: vec![],
        };
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(r#""editor_context""#), "{json}");
        assert!(json.contains(r#""utf16_column""#), "{json}");
        let back = serde_json::from_str::<AgentRequestDto>(&json).unwrap();
        assert_eq!(back, request);
        // An old payload (no editor context) deserializes with none.
        let old = serde_json::from_str::<AgentRequestDto>(
            r#"{"session_id":"s","prompt":"p","model_id":null}"#,
        )
        .unwrap();
        assert!(old.editor_context.is_none());
    }
    fn git_path(value: &str) -> WorkspacePath {
        WorkspacePath::new(value).unwrap()
    }

    #[test]
    fn git_status_round_trip_includes_per_slot_files() {
        let status = GitStatusDto {
            branch: Some("main".into()),
            changed_paths: vec![git_path("src/both.rs")],
            staged_paths: vec![git_path("src/both.rs")],
            files: vec![
                GitFileDto {
                    path: git_path("src/both.rs"),
                    staged: true,
                    worktree: true,
                },
                GitFileDto {
                    path: git_path("src/new.rs"),
                    staged: false,
                    worktree: true,
                },
            ],
            conflicts: vec![git_path("src/conflict.rs")],
        };
        let json = serde_json::to_string(&status).unwrap();
        // The new field really rides the wire, carrying both slots per file.
        assert!(
            json.contains(
                r#""files":[{"path":"src/both.rs","staged":true,"worktree":true},{"path":"src/new.rs","staged":false,"worktree":true}]"#
            ),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<GitStatusDto>(&json).unwrap(), status);
    }

    #[test]
    fn pre_p2_git_status_json_loads_with_no_files() {
        // A pre-P2 payload (the two legacy arrays only) deserializes with an
        // empty `files`, so readers keep using the arrays as the fallback.
        let status = serde_json::from_str::<GitStatusDto>(
            r#"{"branch":"main","changed_paths":["src/main.rs"],"staged_paths":[]}"#,
        )
        .unwrap();
        assert_eq!(status.changed_paths.len(), 1);
        assert!(status.staged_paths.is_empty());
        assert!(status.files.is_empty());
    }
    #[test]
    fn daily_git_commands_accept_the_bridge_payloads_exactly() {
        // Every payload below is verbatim what `bridge.ts` sends (including
        // the no-payload shape of the network commands and a null stash
        // message). A mismatch here is a dead command in the panel.
        let parse = |json: &str| serde_json::from_str::<FrontendCommand>(json).unwrap();

        assert_eq!(
            parse(r#"{"type":"git_branches"}"#),
            FrontendCommand::GitBranches
        );
        assert_eq!(
            parse(
                r#"{"type":"git_create_branch","payload":{"name":"feature/git","checkout":true}}"#
            ),
            FrontendCommand::GitCreateBranch {
                name: "feature/git".into(),
                checkout: true,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_switch_branch","payload":{"name":"main"}}"#),
            FrontendCommand::GitSwitchBranch {
                name: "main".into()
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_delete_branch","payload":{"name":"old"}}"#),
            FrontendCommand::GitDeleteBranch { name: "old".into() }
        );
        assert_eq!(
            parse(r#"{"type":"git_log","payload":{"count":50}}"#),
            FrontendCommand::GitLog {
                count: 50,
                path: None,
            }
        );
        // An omitted count is the default page, not zero entries.
        assert_eq!(
            parse(r#"{"type":"git_log","payload":{}}"#),
            FrontendCommand::GitLog {
                count: 50,
                path: None,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_show_commit","payload":{"sha":"abc1234"}}"#),
            FrontendCommand::GitShowCommit {
                sha: "abc1234".into()
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_discard","payload":{"path":"src/a.rs"}}"#),
            FrontendCommand::GitDiscard {
                path: git_path("src/a.rs")
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_save","payload":{"message":null}}"#),
            FrontendCommand::GitStashSave { message: None }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_save","payload":{"message":"park it"}}"#),
            FrontendCommand::GitStashSave {
                message: Some("park it".into())
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_list"}"#),
            FrontendCommand::GitStashList
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_apply","payload":{"index":1}}"#),
            FrontendCommand::GitStashApply { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_pop","payload":{"index":1}}"#),
            FrontendCommand::GitStashPop { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_drop","payload":{"index":1}}"#),
            FrontendCommand::GitStashDrop { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_merge","payload":{"branch":"topic"}}"#),
            FrontendCommand::GitMerge {
                branch: "topic".into()
            }
        );
        assert_eq!(
            parse(
                r#"{"type":"git_conflict_resolve","payload":{"path":"src/a.rs","resolution":"theirs"}}"#
            ),
            FrontendCommand::GitResolveConflict {
                path: git_path("src/a.rs"),
                resolution: GitConflictSideDto::Theirs,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stage_all"}"#),
            FrontendCommand::GitStageAll
        );
        assert_eq!(
            parse(r#"{"type":"git_unstage_all"}"#),
            FrontendCommand::GitUnstageAll
        );
        assert_eq!(parse(r#"{"type":"git_push"}"#), FrontendCommand::GitPush);
        assert_eq!(parse(r#"{"type":"git_pull"}"#), FrontendCommand::GitPull);
        assert_eq!(parse(r#"{"type":"git_fetch"}"#), FrontendCommand::GitFetch);

        // Serialization keeps the same wire names and payload keys.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitStageAll).unwrap(),
            r#"{"type":"git_stage_all"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitStashPop { index: 1 }).unwrap(),
            r#"{"type":"git_stash_pop","payload":{"index":1}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitPush).unwrap(),
            r#"{"type":"git_push"}"#
        );

        // WorkspacePath rejects traversal at the wire boundary.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"git_discard","payload":{"path":"../escape.txt"}}"#
        )
        .is_err());
    }

    #[test]
    fn daily_git_replies_match_the_panel_contract_and_status_carries_conflicts() {
        let branches = GitCommandReplyDto::Branches(GitBranchesReplyDto {
            branches: vec![GitBranchDto {
                name: "main".into(),
                current: true,
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(branches.clone())).unwrap(),
            serde_json::json!({"branches": [{"name": "main", "current": true}]})
        );
        assert_eq!(
            serde_json::from_value::<CommandResultDto>(
                serde_json::json!({"branches": [{"name": "main", "current": true}]})
            )
            .unwrap(),
            CommandResultDto::Git(branches)
        );

        let log = GitCommandReplyDto::Log(GitLogReplyDto {
            commits: vec![GitLogEntryDto {
                sha: "0123456789abcdef0123456789abcdef01234567".into(),
                summary: "work".into(),
                author: "Test".into(),
                timestamp: 1_700_000_000,
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(log)).unwrap(),
            serde_json::json!({"commits": [{
                "sha": "0123456789abcdef0123456789abcdef01234567",
                "summary": "work",
                "author": "Test",
                "timestamp": 1_700_000_000i64,
            }]})
        );

        let detail = GitCommandReplyDto::Commit(Box::new(GitCommitReplyDto {
            sha: "0123456789abcdef0123456789abcdef01234567".into(),
            summary: "work".into(),
            author: "Test".into(),
            timestamp: 1_700_000_000,
            message: "work\n".into(),
            unified_diff: "--- a/a\n+++ b/a\n+line\n".into(),
        }));
        let json = serde_json::to_value(CommandResultDto::Git(detail)).unwrap();
        assert_eq!(json["sha"], "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(json["message"], "work\n");
        assert_eq!(json["unified_diff"], "--- a/a\n+++ b/a\n+line\n");

        let stashes = GitCommandReplyDto::Stashes(GitStashesReplyDto {
            stashes: vec![GitStashEntryDto {
                index: 0,
                message: "WIP on main".into(),
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(stashes)).unwrap(),
            serde_json::json!({"stashes": [{"index": 0, "message": "WIP on main"}]})
        );

        // The untagged union still parses an ack (the added variant is last).
        let ack = CommandAckDto {
            protocol_version: 1,
            core_instance_id: CoreInstanceId::new("core_1").unwrap(),
            snapshot_sequence: 7,
            acknowledged: true,
            session_id: None,
        };
        assert_eq!(
            serde_json::from_value::<CommandResultDto>(serde_json::to_value(&ack).unwrap())
                .unwrap(),
            CommandResultDto::Ack(ack)
        );

        // `conflicts` is additive: absent payloads default to empty and a
        // present list round-trips as workspace paths.
        let without: GitStatusDto = serde_json::from_str(
            r#"{"branch":"main","changed_paths":[],"staged_paths":[],"files":[]}"#,
        )
        .unwrap();
        assert!(without.conflicts.is_empty());
        let with = GitStatusDto {
            branch: Some("main".into()),
            changed_paths: vec![],
            staged_paths: vec![],
            files: vec![],
            conflicts: vec![git_path("src/a.rs")],
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains(r#""conflicts":["src/a.rs"]"#), "{json}");
        assert_eq!(serde_json::from_str::<GitStatusDto>(&json).unwrap(), with);
    }
    #[test]
    fn approval_is_bound_and_consumed_once() {
        let mut pending = Some(ApprovalDto {
            approval_id: aid("approval"),
            request_id: rid("request"),
            turn_id: tid("turn"),
            session_id: sid("session"),
            summary: "write".into(),
            can_approve_all_this_turn: false,
            plan: None,
            decision_prompt: None,
        });
        assert_eq!(
            validate_and_consume_approval(
                &mut pending,
                &rid("request"),
                &sid("session"),
                &tid("turn"),
                &aid("approval"),
                DecisionDto::Approve
            ),
            Ok(DecisionDto::Approve)
        );
        assert!(pending.is_none());
        assert_eq!(
            validate_and_consume_approval(
                &mut pending,
                &rid("request"),
                &sid("session"),
                &tid("turn"),
                &aid("approval"),
                DecisionDto::Approve
            ),
            Err(ApprovalValidationError::NoPendingApproval)
        );
    }

    // -----------------------------------------------------------------------
    // Phase 8 — workflows.
    // -----------------------------------------------------------------------

    fn workflow_spec() -> WorkflowSpecDto {
        WorkflowSpecDto {
            name: "review".into(),
            script: "phase('scan')".into(),
            commands: vec!["cargo test".into()],
            max_cost_usd: 5.0,
        }
    }

    fn workflow_step() -> WorkflowStepDto {
        WorkflowStepDto {
            id: "step-1".into(),
            phase: "Scan".into(),
            label: "read src/main.rs".into(),
            status: WorkflowStatus::Running,
            agent: Some("reviewer".into()),
            detail: Some("reading".into()),
        }
    }

    fn workflow_finished(status: WorkflowStatus, error: Option<&str>) -> WorkflowFinishedDto {
        WorkflowFinishedDto {
            run_id: "run-1".into(),
            request_id: rid("request-1"),
            status,
            tokens: 1200,
            cost_usd: 0.12,
            max_cost_usd: 5.0,
            phase_usage: Vec::new(),
            error: error.map(str::to_owned),
        }
    }

    fn assert_command_wire(command: FrontendCommand, expected: &str) {
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(json, expected);
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&json).unwrap(),
            command
        );
    }

    fn assert_event_wire(event: FrontendEvent, expected: &str) {
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }

    #[test]
    fn p8_workflow_command_wire_shapes_are_stable() {
        assert_command_wire(
            FrontendCommand::WorkflowRun {
                request_id: rid("request-1"),
                spec: workflow_spec(),
            },
            r#"{"type":"workflow_run","payload":{"request_id":"request-1","spec":{"name":"review","script":"phase('scan')","commands":["cargo test"],"max_cost_usd":5.0}}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowResume {
                request_id: rid("request-2"),
                run_id: "run-1".into(),
                allow_incomplete_asks: false,
                acknowledge_partial_effects: false,
            },
            r#"{"type":"workflow_resume","payload":{"request_id":"request-2","run_id":"run-1","allow_incomplete_asks":false,"acknowledge_partial_effects":false}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowResume {
                request_id: rid("request-5"),
                run_id: "run-1".into(),
                allow_incomplete_asks: true,
                acknowledge_partial_effects: true,
            },
            r#"{"type":"workflow_resume","payload":{"request_id":"request-5","run_id":"run-1","allow_incomplete_asks":true,"acknowledge_partial_effects":true}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowStop {
                request_id: rid("request-3"),
            },
            r#"{"type":"workflow_stop","payload":{"request_id":"request-3"}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowDecision {
                request_id: rid("request-4"),
                approval_id: aid("approval-1"),
                decision: DecisionDto::Approve,
            },
            r#"{"type":"workflow_decision","payload":{"request_id":"request-4","approval_id":"approval-1","decision":"approve"}}"#,
        );
    }

    #[test]
    fn p8_workflow_started_preserves_origin_and_accepts_legacy_json() {
        let legacy =
            r#"{"run_id":"run-1","request_id":"request-1","name":"review","max_cost_usd":5.0}"#;
        let mut started: WorkflowStartedDto = serde_json::from_str(legacy).unwrap();
        assert!(started.workspace_id.is_none());
        started.workspace_id = Some(WorkspaceId::new("workspace-a").unwrap());
        let encoded = serde_json::to_value(&started).unwrap();
        assert_eq!(encoded["workspace_id"], "workspace-a");
        assert_eq!(
            serde_json::from_value::<WorkflowStartedDto>(encoded).unwrap(),
            started
        );
    }

    #[test]
    fn p8_workflow_event_wire_shapes_are_stable() {
        assert_event_wire(
            FrontendEvent::WorkflowStarted(WorkflowStartedDto {
                run_id: "run-1".into(),
                request_id: rid("request-1"),
                workspace_id: None,
                name: "review".into(),
                max_cost_usd: 5.0,
            }),
            r#"{"type":"workflow_started","payload":{"run_id":"run-1","request_id":"request-1","name":"review","max_cost_usd":5.0}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowPhase(WorkflowPhaseEventDto {
                run_id: "run-1".into(),
                phase: WorkflowPhaseDto {
                    name: "Scan".into(),
                    status: WorkflowStatus::Running,
                },
            }),
            r#"{"type":"workflow_phase","payload":{"run_id":"run-1","phase":{"name":"Scan","status":"running"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowStep(WorkflowStepEventDto {
                run_id: "run-1".into(),
                step: workflow_step(),
            }),
            r#"{"type":"workflow_step","payload":{"run_id":"run-1","step":{"id":"step-1","phase":"Scan","label":"read src/main.rs","status":"running","agent":"reviewer","detail":"reading"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowReport(WorkflowReportEventDto {
                run_id: "run-1".into(),
                report: WorkflowReportDto {
                    id: "report-1".into(),
                    item: "confirmed finding".into(),
                    artifact_id: Some("artifact-1".into()),
                    phase: None,
                },
            }),
            r#"{"type":"workflow_report","payload":{"run_id":"run-1","report":{"id":"report-1","item":"confirmed finding","artifact_id":"artifact-1"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowArtifact(WorkflowArtifactEventDto {
                run_id: "run-1".into(),
                artifact: WorkflowArtifactDto {
                    id: "artifact-1".into(),
                    title: "Review".into(),
                    kind: "markdown".into(),
                    body: "# Review".into(),
                    phase: None,
                },
            }),
            r##"{"type":"workflow_artifact","payload":{"run_id":"run-1","artifact":{"id":"artifact-1","title":"Review","kind":"markdown","body":"# Review"}}}"##,
        );
        assert_event_wire(
            FrontendEvent::WorkflowApprovalNeeded(WorkflowApprovalNeededDto {
                run_id: "run-1".into(),
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                summary: "write src/main.rs".into(),
                path_or_command: "src/main.rs".into(),
                diff_or_input: Some("+fn main() {}".into()),
                can_approve_all_this_turn: false,
            }),
            r#"{"type":"workflow_approval_needed","payload":{"run_id":"run-1","request_id":"request-1","approval_id":"approval-1","summary":"write src/main.rs","path_or_command":"src/main.rs","diff_or_input":"+fn main() {}","can_approve_all_this_turn":false}}"#,
        );
        // Completed: `error` is absent, not null.
        assert_event_wire(
            FrontendEvent::WorkflowFinished(workflow_finished(WorkflowStatus::Completed, None)),
            r#"{"type":"workflow_finished","payload":{"run_id":"run-1","request_id":"request-1","status":"completed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowFinished(workflow_finished(
                WorkflowStatus::Failed,
                Some("budget exceeded"),
            )),
            r#"{"type":"workflow_finished","payload":{"run_id":"run-1","request_id":"request-1","status":"failed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0,"error":"budget exceeded"}}"#,
        );
    }

    #[test]
    fn p8_old_json_without_workflow_fields_still_loads() {
        // Existing command/event spellings are untouched by the additive arms.
        let command: FrontendCommand =
            serde_json::from_str(r#"{"type":"stop_chat","payload":{"request_id":"request-1"}}"#)
                .unwrap();
        assert!(matches!(command, FrontendCommand::StopChat { .. }));
        let event: FrontendEvent = serde_json::from_str(
            r#"{"type":"toast","payload":{"severity":"info","message":"saved"}}"#,
        )
        .unwrap();
        assert!(matches!(event, FrontendEvent::Toast(_)));

        // A minimal run snapshot (an earlier writer, or a hand-crafted test
        // fixture) fills every additive field with its default.
        let run: WorkflowRunDto =
            serde_json::from_str(r#"{"run_id":"run-1","name":"review","status":"running"}"#)
                .unwrap();
        assert_eq!(run.status, WorkflowStatus::Running);
        assert!(run.phases.is_empty());
        assert!(run.steps.is_empty());
        assert!(run.reports.is_empty());
        assert!(run.artifacts.is_empty());
        assert!(run.phase_usage.is_empty());
        assert_eq!(run.tokens, 0);
        assert_eq!(run.cost_usd, 0.0);
        assert_eq!(run.max_cost_usd, 5.0);
        assert!(run.error.is_none());

        // The confirmation spec's command set and cap are defaulted too.
        let spec: WorkflowSpecDto =
            serde_json::from_str(r#"{"name":"review","script":"phase('scan')"}"#).unwrap();
        assert!(spec.commands.is_empty());
        assert_eq!(spec.max_cost_usd, 5.0);
    }

    #[test]
    fn p8_workflow_resume_flag_defaults_to_false_on_old_json() {
        let legacy: FrontendCommand = serde_json::from_str(
            r#"{"type":"workflow_resume","payload":{"request_id":"request-1","run_id":"run-1"}}"#,
        )
        .unwrap();
        let FrontendCommand::WorkflowResume {
            allow_incomplete_asks,
            request_id,
            run_id,
            acknowledge_partial_effects,
            ..
        } = legacy
        else {
            panic!("expected a resume command");
        };
        assert!(!allow_incomplete_asks);
        assert!(!acknowledge_partial_effects);

        // Resume carries no budget field: the confirmed grant is replayed, and
        // a budget-exhausted run needs a new run, never a silent raise.
        let encoded = serde_json::to_value(FrontendCommand::WorkflowResume {
            request_id,
            run_id,
            allow_incomplete_asks,
            acknowledge_partial_effects,
        })
        .unwrap();
        assert!(
            encoded["payload"].get("max_cost_usd").is_none(),
            "resume must not accept a replacement budget: {encoded}"
        );

        // A pre-history persisted run still loads: every additive field falls
        // to its empty/default value rather than failing the bootstrap.
        let run: WorkflowPersistedRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"failed","resumable":true}"#,
        )
        .unwrap();
        assert!(run.phases.is_empty());
        assert!(run.steps.is_empty());
        assert!(run.reports.is_empty());
        assert!(run.artifacts.is_empty());
        assert!(run.phase_usage.is_empty());
        assert_eq!(run.tokens, 0);
        assert_eq!(run.cost_usd, 0.0);
        assert!(run.detail.is_none());
        assert!(!run.partial_effects);
    }

    #[test]
    fn p8_workflow_phase_usage_round_trips_and_defaults_to_zero() {
        // A phase with no billed step is an explicit zero row, not a missing
        // one the panel would have to guess.
        let usage = WorkflowPhaseUsageDto {
            phase: "scan".into(),
            tokens: 1200,
            cost_usd: 0.12,
        };
        let encoded = serde_json::to_value(&usage).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({"phase": "scan", "tokens": 1200, "cost_usd": 0.12})
        );
        assert_eq!(
            serde_json::from_value::<WorkflowPhaseUsageDto>(encoded).unwrap(),
            usage
        );
        let quiet: WorkflowPhaseUsageDto = serde_json::from_str(r#"{"phase":"verify"}"#).unwrap();
        assert_eq!(quiet.tokens, 0);
        assert_eq!(quiet.cost_usd, 0.0);

        // The run snapshot and the durable-run history both carry the list
        // additively: an older payload omits it and still loads.
        let run: WorkflowRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"completed","phase_usage":[{"phase":"scan","tokens":1200,"cost_usd":0.12}]}"#,
        )
        .unwrap();
        assert_eq!(run.phase_usage.len(), 1);
        assert_eq!(run.phase_usage[0].phase, "scan");
        let encoded = serde_json::to_value(&run).unwrap();
        assert_eq!(encoded["phase_usage"][0]["tokens"], 1200);
        assert_eq!(
            serde_json::from_value::<WorkflowRunDto>(encoded).unwrap(),
            run
        );
        let persisted: WorkflowPersistedRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"completed","resumable":false,"phase_usage":[{"phase":"scan"}]}"#,
        )
        .unwrap();
        assert_eq!(persisted.phase_usage[0].phase, "scan");
        assert_eq!(persisted.phase_usage[0].tokens, 0);

        // The terminal `workflow_finished` event carries the same additive
        // list. An older payload omits it and loads with an empty vector.
        let finished = workflow_finished(WorkflowStatus::Completed, None);
        let encoded = serde_json::to_value(&finished).unwrap();
        assert!(encoded.get("phase_usage").is_none());
        let with_usage = WorkflowFinishedDto {
            phase_usage: vec![usage],
            ..finished
        };
        let encoded = serde_json::to_value(&with_usage).unwrap();
        assert_eq!(encoded["phase_usage"][0]["phase"], "scan");
        assert_eq!(encoded["phase_usage"][0]["tokens"], 1200);
        let decoded: WorkflowFinishedDto = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, with_usage);
        let older: WorkflowFinishedDto = serde_json::from_str(
            r#"{"run_id":"run-1","request_id":"request-1","status":"completed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0}"#,
        )
        .unwrap();
        assert!(older.phase_usage.is_empty());
    }

    #[test]
    fn p9b_plan_and_todo_wire_is_additive_and_round_trips() {
        // A plan approval card carries the steps where the user decides.
        let card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: ApprovalId::new("approval-1").unwrap(),
            tool_name: "exit_plan_mode".into(),
            path_or_command: "Make the change".into(),
            diff_or_input: None,
            workflow: None,
            plan: Some(PlanApprovalDto {
                summary: Some("Make the change".into()),
                steps: vec!["Inspect".into(), "Write".into()],
            }),
            prompt: None,
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let json = serde_json::to_string(&FrontendEvent::ApprovalNeeded(card.clone())).unwrap();
        assert!(json.contains("\"plan\""));
        assert!(!json.contains("\"workflow\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&json).unwrap(),
            FrontendEvent::ApprovalNeeded(card)
        );

        // A question prompt is additive too: it rides the same card and the
        // same single-use decision route, and its answer is a resolution.
        let question_card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: ApprovalId::new("approval-1").unwrap(),
            tool_name: "ask_user_question".into(),
            path_or_command: "Which file?".into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: None,
                question: "Which file?".into(),
                options: vec![QuestionPromptOptionDto {
                    id: "src/a.rs".into(),
                    label: "src/a.rs".into(),
                    description: Some("left".into()),
                }],
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let question_json =
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(question_card.clone())).unwrap();
        assert!(question_json.contains("\"prompt\""));
        assert!(!question_json.contains("\"workflow\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&question_json).unwrap(),
            FrontendEvent::ApprovalNeeded(question_card)
        );

        // Pre-9b approval_needed JSON still loads with no plan.
        let legacy: FrontendEvent = serde_json::from_str(
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"write_file","path_or_command":"a.rs"}}"#,
        )
        .unwrap();
        match legacy {
            FrontendEvent::ApprovalNeeded(dto) => assert!(dto.plan.is_none()),
            other => panic!("expected an approval card, got {other:?}"),
        }

        // The two live events and the revise decision round-trip.
        let plan_state = FrontendEvent::PlanStateChanged(PlanStateDto {
            session_id: sid("session-1"),
            phase: PlanPhaseDto::Planning,
            plan: None,
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&plan_state).unwrap())
                .unwrap(),
            plan_state
        );
        let todos = FrontendEvent::TodosChanged(TodosDto {
            session_id: sid("session-1"),
            todos: vec![TodoDto {
                id: "todo-1".into(),
                title: "Inspect".into(),
                status: TodoStatusDto::InProgress,
                active_form: None,
                updated_at: 0,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&todos).unwrap()).unwrap(),
            todos
        );
        assert_eq!(
            serde_json::to_string(&DecisionDto::Revise).unwrap(),
            "\"revise\""
        );

        // A pre-9b session snapshot hydrates as executing with no plan and
        // no todos.
        let session: SessionDto = serde_json::from_str(
            r#"{"session_id":"session-1","title":"Old","message_ids":[],"active":false}"#,
        )
        .unwrap();
        assert_eq!(session.plan_phase, PlanPhaseDto::Executing);
        assert!(session.plan.is_none());
        assert!(session.todos.is_empty());
    }

    #[test]
    fn p8_workflow_event_order_validation_still_passes() {
        let event = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: cid("core-1"),
            sequence: 9,
            request_id: Some(rid("request-1")),
            session_id: None,
            payload: FrontendEvent::WorkflowFinished(workflow_finished(
                WorkflowStatus::Stopped,
                None,
            )),
        };
        assert!(validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(8)).is_ok());
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(7)),
            Err(EventValidationError::SequenceGap { .. })
        ));
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(9)),
            Err(EventValidationError::StaleSequence { .. })
        ));
    }

    #[test]
    fn p2_buffer_conflict_events_and_commands_keep_their_wire_names() {
        let conflict = FrontendEvent::BufferConflict(BufferConflictDto {
            buffer_id: bid("buffer-1"),
            path: WorkspacePath::new("src/main.rs").unwrap(),
        });
        let json = serde_json::to_value(&conflict).unwrap();
        assert_eq!(json["type"], "buffer_conflict");
        assert_eq!(json["payload"]["buffer_id"], "buffer-1");
        assert_eq!(json["payload"]["path"], "src/main.rs");

        let cleared = FrontendEvent::BufferConflictCleared(BufferConflictClearedDto {
            buffer_id: bid("buffer-1"),
            path: WorkspacePath::new("src/main.rs").unwrap(),
        });
        let json = serde_json::to_value(&cleared).unwrap();
        assert_eq!(json["type"], "buffer_conflict_cleared");

        for (command, name) in [
            (
                FrontendCommand::ReloadBufferFromDisk {
                    buffer_id: bid("buffer-1"),
                },
                "reload_buffer_from_disk",
            ),
            (
                FrontendCommand::KeepBufferEdits {
                    buffer_id: bid("buffer-1"),
                },
                "keep_buffer_edits",
            ),
        ] {
            let json = serde_json::to_value(&command).unwrap();
            assert_eq!(json["type"], name);
            assert_eq!(json["payload"]["buffer_id"], "buffer-1");
        }
    }

    #[test]
    fn terminal_command_wire_shapes_are_stable() {
        assert_command_wire(
            FrontendCommand::TerminalCreate {
                request_id: rid("request-1"),
                cols: 120,
                rows: 32,
            },
            r#"{"type":"terminal_create","payload":{"request_id":"request-1","cols":120,"rows":32}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalInput {
                terminal_id: "terminal-1".into(),
                data: "ls\r".into(),
            },
            r#"{"type":"terminal_input","payload":{"terminal_id":"terminal-1","data":"ls\r"}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalResize {
                terminal_id: "terminal-1".into(),
                cols: 80,
                rows: 24,
            },
            r#"{"type":"terminal_resize","payload":{"terminal_id":"terminal-1","cols":80,"rows":24}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalClose {
                terminal_id: "terminal-1".into(),
            },
            r#"{"type":"terminal_close","payload":{"terminal_id":"terminal-1"}}"#,
        );
    }

    #[test]
    fn terminal_event_wire_shapes_are_stable() {
        assert_event_wire(
            FrontendEvent::TerminalCreated(TerminalCreatedDto {
                terminal_id: "terminal-1".into(),
                shell: "pwsh".into(),
                cwd: r"C:\work\repo".into(),
            }),
            r#"{"type":"terminal_created","payload":{"terminal_id":"terminal-1","shell":"pwsh","cwd":"C:\\work\\repo"}}"#,
        );
        assert_event_wire(
            FrontendEvent::TerminalOutput(TerminalOutputDto {
                terminal_id: "terminal-1".into(),
                data: "hello\r\n".into(),
            }),
            r#"{"type":"terminal_output","payload":{"terminal_id":"terminal-1","data":"hello\r\n"}}"#,
        );
        assert_event_wire(
            FrontendEvent::TerminalExited(TerminalExitedDto {
                terminal_id: "terminal-1".into(),
                code: 7,
            }),
            r#"{"type":"terminal_exited","payload":{"terminal_id":"terminal-1","code":7}}"#,
        );
    }

    #[test]
    fn terminal_create_ignores_a_smuggled_cwd_field() {
        // There is no `cwd` on the wire. An extra field must not become one:
        // serde ignores it, so the backend still roots the session at the
        // workspace and a hostile payload cannot steer the shell elsewhere.
        let parsed: FrontendCommand = serde_json::from_str(
            r#"{"type":"terminal_create","payload":{"request_id":"request-1","cols":80,"rows":24,"cwd":"C:\\Windows","shell":"cmd.exe"}}"#,
        )
        .unwrap();
        let FrontendCommand::TerminalCreate {
            request_id,
            cols,
            rows,
        } = parsed
        else {
            panic!("expected a terminal create command");
        };
        assert_eq!(request_id, rid("request-1"));
        assert_eq!((cols, rows), (80, 24));
    }

    #[test]
    fn model_dto_defaults_absent_tool_capability_to_unknown() {
        let legacy: ModelDto =
            serde_json::from_str(r#"{"id":"m1","display_name":"Model 1","available":true}"#)
                .unwrap();
        assert_eq!(legacy.tool_capability, ToolCapabilityDto::Unknown);

        let modern: ModelDto = serde_json::from_str(
            r#"{"id":"m2","display_name":"Model 2","available":true,"tool_capability":"supported"}"#,
        )
        .unwrap();
        assert_eq!(modern.tool_capability, ToolCapabilityDto::Supported);
    }

    #[test]
    fn stage3_agent_modes_aliases_and_wire_dtos_round_trip() {
        assert_eq!(
            serde_json::from_str::<AgentModeDto>(r#""explore""#).unwrap(),
            AgentModeDto::ReadOnly
        );
        for legacy_review in [
            r#""execute""#,
            r#""ask""#,
            r#""ask_before_changes""#,
            r#""default""#,
        ] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_review).unwrap(),
                AgentModeDto::Review,
                "legacy review alias {legacy_review}"
            );
        }
        for legacy_auto in [r#""auto_edit""#, r#""accept_edits""#, r#""auto_edits""#] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_auto).unwrap(),
                AgentModeDto::Auto,
                "legacy auto alias {legacy_auto}"
            );
        }
        for legacy_autopilot in [r#""full_access""#, r#""yolo""#, r#""turbo""#] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_autopilot).unwrap(),
                AgentModeDto::Autopilot,
                "legacy autopilot alias {legacy_autopilot}"
            );
        }
        for (mode, wire) in [
            (AgentModeDto::ReadOnly, r#""read_only""#),
            (AgentModeDto::Review, r#""review""#),
            (AgentModeDto::Auto, r#""auto""#),
            (AgentModeDto::Autopilot, r#""autopilot""#),
        ] {
            let encoded = serde_json::to_string(&mode).unwrap();
            assert_eq!(encoded, wire);
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(&encoded).unwrap(),
                mode
            );
        }

        assert_command_wire(
            FrontendCommand::UndoAgentTurn {
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
            },
            r#"{"type":"undo_agent_turn","payload":{"session_id":"session-1","turn_id":"turn-1"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ReapplyAgentTurn {
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
            },
            r#"{"type":"reapply_agent_turn","payload":{"session_id":"session-1","turn_id":"turn-1"}}"#,
        );
        assert_command_wire(
            FrontendCommand::RevokeScopedGrant {
                session_id: Some(sid("session-1")),
                action_class: ActionClassDto::FileEdit,
                target_pattern: "src/*".into(),
            },
            r#"{"type":"revoke_scoped_grant","payload":{"session_id":"session-1","action_class":"file_edit","target_pattern":"src/*"}}"#,
        );
        assert_command_wire(
            FrontendCommand::SetQuestionCountdown {
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                paused: true,
            },
            r#"{"type":"set_question_countdown","payload":{"request_id":"request-1","approval_id":"approval-1","paused":true}}"#,
        );

        let trace = FrontendEvent::DecisionTrace(DecisionTraceDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            call_id: "call_1".into(),
            trace_id: "trace-1".into(),
            action_id: "edit_file".into(),
            risk: RiskLevelDto::Medium,
            phase: DecisionPhaseDto::Verified,
            selected_tier: ExecutionTierDto::Tier1Deterministic,
            candidate_tiers: vec![ExecutionTierDto::Tier1Deterministic],
            provider_id: None,
            model_id: None,
            hop_count: 0,
            privacy_blocked_cloud: false,
            reason_code: "auto_edit_checkpointed".into(),
            calibrated_threshold: None,
            raw_confidence: None,
            fsm_path: vec![
                DecisionPhaseDto::Snapshotted,
                DecisionPhaseDto::Routed,
                DecisionPhaseDto::Verified,
            ],
            candidate_providers: vec![],
            candidate_probabilities: vec![],
            evidence_items: vec![],
            validation_errors: vec![],
            estimated_cost_usd: None,
            latency_ms: Some(2),
            risk_reasons: Vec::new(),
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&trace).unwrap()).unwrap(),
            trace
        );

        let checkpoint = FrontendEvent::TurnCheckpointUpdated(TurnCheckpointSummaryDto {
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            created_at_ms: 12345,
            files: vec![TurnCheckpointFileDto {
                path: "src/lib.rs".into(),
                existed_before: true,
                existed_after: true,
            }],
            undone: false,
            conflicts: vec![],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&checkpoint).unwrap())
                .unwrap(),
            checkpoint
        );

        let grants = FrontendEvent::ScopedGrantsChanged(ScopedGrantsChangedDto {
            session_id: Some(sid("session-1")),
            grants: vec![ScopedGrantDto {
                action_class: ActionClassDto::FileEdit,
                target_pattern: "src/lib.rs".into(),
                decision: GrantDecisionDto::AllowSession,
                max_risk: RiskLevelDto::Medium,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&grants).unwrap())
                .unwrap(),
            grants
        );

        let rules = FrontendEvent::RulesLoaded(RulesLoadedDto {
            session_id: Some(sid("session-1")),
            workspace_trusted: false,
            sources: vec![RuleSourceDto {
                path: "AGENTS.md".into(),
                scope: RuleScopeDto::Workspace,
                active: false,
                inactive_reason: Some("workspace_untrusted".into()),
                digest: None,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&rules).unwrap()).unwrap(),
            rules
        );
    }

    #[test]
    fn stage4_decision_commands_events_and_policy_blocked_wire_shapes() {
        let blocked = ToolResultDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            call_id: "call_1".into(),
            result_summary: "rejected by policy (workspace_untrusted)".into(),
            is_err: true,
            policy_blocked: true,
        };
        let blocked_json = serde_json::to_string(&blocked).unwrap();
        assert!(blocked_json.contains(r#""policy_blocked":true"#));
        assert_eq!(
            serde_json::from_str::<ToolResultDto>(&blocked_json).unwrap(),
            blocked
        );

        let legacy_tool_result: ToolResultDto = serde_json::from_str(
            r#"{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","result_summary":"ok","is_err":false}"#,
        )
        .unwrap();
        assert!(!legacy_tool_result.policy_blocked);

        let bottom: SurfaceId = serde_json::from_str(r#""decisions""#).unwrap();
        assert_eq!(bottom, SurfaceId::Decisions);
        let layout: LayoutDto = serde_json::from_str(r#"{"bottom_view":"decisions"}"#).unwrap();
        assert_eq!(layout.bottom_view, SurfaceId::Decisions);

        assert_command_wire(
            FrontendCommand::InstallLaya {
                profile: LayaProfileDto::Recommended,
            },
            r#"{"type":"install_laya","payload":{"profile":"recommended"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ProbeLayaHardware,
            r#"{"type":"probe_laya_hardware"}"#,
        );
        assert_command_wire(
            FrontendCommand::SetDecisionProviderKey {
                provider: DecisionProviderKindDto::Gemini,
                api_key: "key-redacted".into(),
            },
            r#"{"type":"set_decision_provider_key","payload":{"provider":"gemini","api_key":"key-redacted"}}"#,
        );
    }

    #[test]
    fn card_w1_reasoning_task_session_and_image_wire_contracts() {
        let model: ModelDto = serde_json::from_str(
            r#"{
                "id": "claude-opus-4-6",
                "display_name": "Claude Opus 4.6",
                "available": true,
                "tool_capability": "supported",
                "reasoning_capability": {
                    "kind": "levels",
                    "supported_levels": ["low", "medium", "high", "xhigh", "max"],
                    "default_level": "medium",
                    "mandatory": false,
                    "supports_custom_passthrough": false
                },
                "supports_vision": true
            }"#,
        )
        .unwrap();
        assert_eq!(model.reasoning_capability.kind, ReasoningKindDto::Levels);
        assert_eq!(
            model.reasoning_capability.supported_levels,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(model.supports_vision);

        assert_command_wire(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: sid("session-1"),
                effort: Some("xhigh".into()),
            },
            r#"{"type":"set_session_reasoning_effort","payload":{"session_id":"session-1","effort":"xhigh"}}"#,
        );
        assert_command_wire(
            FrontendCommand::SetSessionPinned {
                session_id: sid("session-1"),
                pinned: true,
            },
            r#"{"type":"set_session_pinned","payload":{"session_id":"session-1","pinned":true}}"#,
        );
        assert_command_wire(
            FrontendCommand::ToggleSessionTask {
                session_id: sid("session-1"),
                task_id: "todo-1".into(),
                status: TodoStatusDto::Blocked,
            },
            r#"{"type":"toggle_session_task","payload":{"session_id":"session-1","task_id":"todo-1","status":"blocked"}}"#,
        );
        assert_command_wire(
            FrontendCommand::MutateSessionTasks {
                session_id: sid("session-1"),
                op: TaskMutationOp::Add {
                    title: "Verify build".into(),
                    active_form: Some("Verifying build".into()),
                },
            },
            r#"{"type":"mutate_session_tasks","payload":{"session_id":"session-1","op":{"kind":"add","title":"Verify build","active_form":"Verifying build"}}}"#,
        );

        let image_att = AttachmentDto {
            path: None,
            kind: AttachmentKindDto::Image,
            selection: None,
            label: None,
            mime_type: Some("image/png".into()),
            data_base64: Some("iVBORw0KGgo=".into()),
            name: Some("screenshot.png".into()),
            width: Some(128),
            height: Some(64),
        };
        let debug = format!("{image_att:?}");
        assert!(!debug.contains("iVBORw0KGgo="));
        assert!(debug.contains("[image: image/png,"));
    }

    #[test]
    fn card_m1_model_metadata_and_harness_command_wire_contracts() {
        let legacy: ModelDto =
            serde_json::from_str(r#"{"id":"legacy","display_name":"Legacy","available":true}"#)
                .unwrap();
        assert_eq!(legacy.tool_support_status, ToolSupportStatusDto::Unverified);
        assert_eq!(legacy.model_category, ModelCategoryDto::Chat);
        assert_eq!(legacy.context_window, None);

        let modern: ModelDto = serde_json::from_str(
            r#"{
                "id": "nvidia/nv-embedqa-e5-v5",
                "display_name": "NV EmbedQA",
                "available": true,
                "tool_capability": "unsupported",
                "tool_support_status": "unsupported",
                "model_category": "embedding",
                "context_window": 512
            }"#,
        )
        .unwrap();
        assert_eq!(
            modern.tool_support_status,
            ToolSupportStatusDto::Unsupported
        );
        assert_eq!(modern.model_category, ModelCategoryDto::Embedding);
        assert_eq!(modern.context_window, Some(512));

        assert_command_wire(
            FrontendCommand::SetProviderEnabledModels {
                provider_id: "openrouter".into(),
                model_ids: vec!["z-ai/glm-5.3-flash".into()],
            },
            r#"{"type":"set_provider_enabled_models","payload":{"provider_id":"openrouter","model_ids":["z-ai/glm-5.3-flash"]}}"#,
        );
        assert_command_wire(
            FrontendCommand::AddCustomProviderModel {
                provider_id: "custom".into(),
                model_id: "nvidia/nemotron-3.5-super".into(),
            },
            r#"{"type":"add_custom_provider_model","payload":{"provider_id":"custom","model_id":"nvidia/nemotron-3.5-super"}}"#,
        );
        assert_command_wire(
            FrontendCommand::RemoveCustomProviderModel {
                provider_id: "custom".into(),
                model_id: "nvidia/nemotron-3.5-super".into(),
            },
            r#"{"type":"remove_custom_provider_model","payload":{"provider_id":"custom","model_id":"nvidia/nemotron-3.5-super"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ProbeModelToolSupport {
                provider_id: "custom".into(),
                model_id: "acme/custom-chat".into(),
            },
            r#"{"type":"probe_model_tool_support","payload":{"provider_id":"custom","model_id":"acme/custom-chat"}}"#,
        );
    }

    #[test]
    fn pass_h1_project_scratch_and_handoff_wire_contracts() {
        assert_command_wire(
            FrontendCommand::SelectProject {
                path: "E:/Projects/Demo".into(),
            },
            r#"{"type":"select_project","payload":{"path":"E:/Projects/Demo"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ClearActiveProject,
            r#"{"type":"clear_active_project"}"#,
        );
        assert_command_wire(
            FrontendCommand::HandoffSessionModel {
                session_id: sid("session-1"),
                target_model_id: "anthropic/claude-sonnet-4".into(),
                compact: true,
            },
            r#"{"type":"handoff_session_model","payload":{"session_id":"session-1","target_model_id":"anthropic/claude-sonnet-4","compact":true}}"#,
        );

        let handoff = ModelHandoffEventDto {
            from_model_id: "deepseek/deepseek-r1".into(),
            to_model_id: "anthropic/claude-sonnet-4".into(),
            mode: ModelHandoffModeDto::Compacted,
            estimated_tokens: 96_000,
            timestamp: 1_700_000_000_000,
            summary: Some("## Goal\nContinue cleanly".into()),
        };
        let encoded = serde_json::to_string(&handoff).unwrap();
        assert_eq!(
            serde_json::from_str::<ModelHandoffEventDto>(&encoded).unwrap(),
            handoff
        );

        // Pre-H1 SessionDto without new fields deserializes with Scratch / empty defaults.
        let legacy_session: SessionDto = serde_json::from_str(
            r#"{"session_id":"session-1","title":"Old","message_ids":[],"active":false}"#,
        )
        .unwrap();
        assert_eq!(legacy_session.project_path, None);
        assert_eq!(legacy_session.project_name, None);
        assert!(legacy_session.handoff_events.is_empty());
    }

    #[test]
    fn message_dto_image_attachments_round_trip_and_redact_debug() {
        let msg = MessageDto {
            message_id: MessageId::new("msg-1").unwrap(),
            session_id: sid("session-1"),
            role: MessageRole::User,
            text: "Inspect this screenshot".into(),
            model_id: None,
            images: vec![MessageImageAttachmentDto {
                id: "img-1".into(),
                name: Some("clip.png".into()),
                mime_type: "image/png".into(),
                width: Some(1280),
                height: Some(720),
                size_bytes: 8,
                preview_data_url: "data:image/png;base64,iVBORw0KGgo=".into(),
            }],
            context_mentions: vec![],
        };
        let debug = format!("{msg:?}");
        assert!(!debug.contains("iVBORw0KGgo="));
        assert!(debug.contains("[image: image/png, 8B]"));

        let encoded = serde_json::to_string(&msg).unwrap();
        let decoded: MessageDto = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, msg);

        // Legacy MessageDto without images deserializes cleanly.
        let legacy: MessageDto = serde_json::from_str(
            r#"{"message_id":"msg-0","session_id":"session-1","role":"user","text":"hi"}"#,
        )
        .unwrap();
        assert!(legacy.images.is_empty());
    }

    #[test]
    fn phase1a_startup_mode_and_window_commands_round_trip() {
        assert_eq!(StartupMode::default(), StartupMode::EditorSplit);
        for (mode, wire) in [
            (StartupMode::AgentsStandalone, r#""agents_standalone""#),
            (StartupMode::EditorOnly, r#""editor_only""#),
            (StartupMode::EditorSplit, r#""editor_split""#),
            (StartupMode::Both, r#""both""#),
            (StartupMode::RestoreLast, r#""restore_last""#),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), wire);
            assert_eq!(serde_json::from_str::<StartupMode>(wire).unwrap(), mode);
        }

        let legacy_view: SettingsViewDto =
            serde_json::from_str(r#"{"reduced_motion":false,"theme":"skarn-dark"}"#)
                .expect("legacy SettingsViewDto without startup_mode parses");
        assert_eq!(legacy_view.startup_mode, StartupMode::EditorSplit);
        let patch_both: SettingsPatchDto =
            serde_json::from_str(r#"{"startup_mode":"both"}"#).expect("startup_mode patch parses");
        assert_eq!(patch_both.startup_mode, Some(StartupMode::Both));

        let open_editor = FrontendCommand::OpenEditorWindow {
            project_path: Some("E:/repo".into()),
            file_path: Some("src/main.rs".into()),
        };
        let open_json = serde_json::to_string(&open_editor).unwrap();
        assert_eq!(
            open_json,
            r#"{"type":"open_editor_window","payload":{"project_path":"E:/repo","file_path":"src/main.rs"}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&open_json).unwrap(),
            open_editor
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(
                r#"{"type":"open_editor_window","payload":{}}"#
            )
            .unwrap(),
            FrontendCommand::OpenEditorWindow {
                project_path: None,
                file_path: None,
            }
        );

        let set_mode = FrontendCommand::SetStartupMode {
            mode: StartupMode::RestoreLast,
        };
        let mode_json = serde_json::to_string(&set_mode).unwrap();
        assert_eq!(
            mode_json,
            r#"{"type":"set_startup_mode","payload":{"mode":"restore_last"}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&mode_json).unwrap(),
            set_mode
        );

        let set_tray = FrontendCommand::SetKeepRunningInTray { enabled: true };
        let tray_json = serde_json::to_string(&set_tray).unwrap();
        assert_eq!(
            tray_json,
            r#"{"type":"set_keep_running_in_tray","payload":{"enabled":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&tray_json).unwrap(),
            set_tray
        );

        let mut boot_val = serde_json::to_value(sample()).unwrap();
        let obj = boot_val.as_object_mut().unwrap();
        obj.remove("startup_mode");
        obj.remove("last_active_surface");
        obj.remove("keep_running_in_tray");
        let parsed_boot: BootstrapState = serde_json::from_value(boot_val).unwrap();
        assert_eq!(parsed_boot.startup_mode, StartupMode::EditorSplit);
        assert_eq!(parsed_boot.last_active_surface, "editor");
        assert!(!parsed_boot.keep_running_in_tray);
    }

    #[test]
    fn context_window_usage_dto_defaults_and_round_trips() {
        let legacy: ContextWindowUsageDto = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.used_tokens, 0);
        assert_eq!(legacy.context_window, 0);
        assert!((legacy.compaction_threshold_ratio - 0.85).abs() < f32::EPSILON);
        assert!(!legacy.is_estimated);

        let full = ContextWindowUsageDto {
            used_tokens: 68_400,
            context_window: 200_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 4_200,
            system_and_rules_tokens: 1_200,
            tools_tokens: 3_000,
            messages_tokens: 61_000,
            attachments_tokens: 3_200,
            is_estimated: false,
        };
        let encoded = serde_json::to_string(&full).unwrap();
        let decoded: ContextWindowUsageDto = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, full);
    }

    #[test]
    fn legacy_v013_session_dtos_default_plane_id_to_native_skarn() {
        let legacy_summary_json = r#"{
            "session_id": "sess-v013",
            "title": "Legacy Session",
            "updated_at": 1700000000000,
            "mode": "ask_before_changes",
            "compacted": false,
            "message_count": 2
        }"#;
        let summary: AgentSessionSummaryDto = serde_json::from_str(legacy_summary_json).unwrap();
        assert_eq!(summary.plane_id, PlaneId::native_skarn());
        assert!(summary.plane_id.is_native_skarn());

        let legacy_live_json = r#"{
            "session_id": "sess-v013",
            "title": "Legacy Live Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model_id": "gpt-4o",
            "mode": "ask_before_changes",
            "durable": true,
            "active_request_id": null,
            "active_turn_id": null,
            "state": null,
            "messages": [],
            "timeline": [],
            "approvals": [],
            "plan_phase": "executing",
            "plan": null,
            "todos": [],
            "queue": [],
            "subagents": []
        }"#;
        let live: AgentSessionLiveDto = serde_json::from_str(legacy_live_json).unwrap();
        assert_eq!(live.plane_id, PlaneId::native_skarn());

        let unknown_kind: PlaneKind = serde_json::from_str(r#""future_acp_plane""#).unwrap();
        assert_eq!(unknown_kind, PlaneKind::Unknown);

        let desc = PlaneDescriptor::native_skarn();
        let encoded = serde_json::to_string(&desc).unwrap();
        let decoded: PlaneDescriptor = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, desc);
        assert_eq!(decoded.kind, PlaneKind::NativeSkarn);
        assert!(decoded.available);
        assert!(decoded.capabilities.streaming);
        assert!(decoded.capabilities.checkpoints);
        assert!(decoded.capabilities.approvals);
        assert!(decoded.capabilities.vision);
        assert!(decoded.capabilities.worktrees);
    }

    #[test]
    fn legacy_v013_session_dtos_default_to_direct_workspace_isolation() {
        let legacy_summary_json = r#"{
            "session_id": "sess-v013-wt",
            "title": "Legacy Summary",
            "updated_at": 1700000000000,
            "mode": "ask_before_changes",
            "compacted": false,
            "message_count": 0,
            "project_path": "E:/repo"
        }"#;
        let summary: AgentSessionSummaryDto = serde_json::from_str(legacy_summary_json).unwrap();
        assert_eq!(summary.workspace_isolation, WorkspaceIsolation::Direct);
        assert_eq!(summary.worktree_path, None);
        assert_eq!(summary.worktree_branch, None);
        assert_eq!(summary.base_repo_root, None);
        assert_eq!(summary.effective_workspace_root(), Some("E:/repo"));

        let legacy_live_json = r#"{
            "session_id": "sess-v013-wt",
            "title": "Legacy Live",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model_id": "gpt-4o",
            "mode": "ask_before_changes",
            "durable": true,
            "active_request_id": null,
            "active_turn_id": null,
            "state": null,
            "messages": [],
            "timeline": [],
            "approvals": [],
            "plan_phase": "executing",
            "plan": null,
            "todos": [],
            "queue": [],
            "subagents": [],
            "project_path": "E:/repo"
        }"#;
        let live: AgentSessionLiveDto = serde_json::from_str(legacy_live_json).unwrap();
        assert!(live.workspace_isolation == WorkspaceIsolation::Direct);
        assert_eq!(live.worktree_path, None);
        assert_eq!(live.worktree_branch, None);
        assert_eq!(live.base_repo_root, None);
        assert_eq!(live.effective_workspace_root(), Some("E:/repo"));

        let mut isolated = live;
        isolated.workspace_isolation = WorkspaceIsolation::Worktree;
        isolated.worktree_path = Some("C:/data/worktrees/abc/s1".into());
        isolated.worktree_branch = Some("skarn/s1".into());
        isolated.base_repo_root = Some("E:/repo".into());
        assert_eq!(
            isolated.effective_workspace_root(),
            Some("C:/data/worktrees/abc/s1")
        );
    }

    #[test]
    fn v020_pr3_plane_kinds_constants_and_set_session_plane_serde() {
        assert_eq!(CLAUDE_AGENT_PLANE_ID, "claude_agent_cli");
        assert_eq!(CODEX_APP_SERVER_PLANE_ID, "codex_app_server");
        assert_eq!(ANTIGRAVITY_ACP_PLANE_ID, "antigravity_acp");
        assert_eq!(GEMINI_CLI_ACP_PLANE_ID, "gemini_cli_acp");

        assert_eq!(PlaneId::claude_agent_cli().as_str(), CLAUDE_AGENT_PLANE_ID);
        assert_eq!(
            PlaneId::codex_app_server().as_str(),
            CODEX_APP_SERVER_PLANE_ID
        );
        assert_eq!(
            PlaneId::antigravity_acp().as_str(),
            ANTIGRAVITY_ACP_PLANE_ID
        );
        assert_eq!(PlaneId::gemini_cli_acp().as_str(), GEMINI_CLI_ACP_PLANE_ID);

        for (kind, wire) in [
            (PlaneKind::NativeSkarn, r#""native_skarn""#),
            (PlaneKind::ClaudeAgentCli, r#""claude_agent_cli""#),
            (PlaneKind::CodexAppServer, r#""codex_app_server""#),
            (PlaneKind::AntigravityAcp, r#""antigravity_acp""#),
            (PlaneKind::GeminiCliAcp, r#""gemini_cli_acp""#),
            (PlaneKind::CustomAcp, r#""custom_acp""#),
        ] {
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, wire);
            let decoded: PlaneKind = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, kind);
        }

        let cmd = FrontendCommand::SetSessionPlane {
            session_id: SessionId::new("sess-1").unwrap(),
            plane_id: PlaneId::antigravity_acp(),
        };
        let encoded = serde_json::to_string(&cmd).unwrap();
        let decoded: FrontendCommand = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn plane_usage_dtos_command_event_and_bootstrap_round_trip() {
        let win_5h = UsageWindowDto::new(
            UsageWindowKind::FiveHour,
            "5h",
            142.5, // clamped to 100.0
            Some(1_766_920_800),
            Some("allowed".into()),
        );
        assert_eq!(win_5h.remaining_percent, 100.0);

        let win_nan = UsageWindowDto::new(UsageWindowKind::Weekly, "7d", f32::NAN, None, None);
        assert_eq!(win_nan.remaining_percent, 0.0);

        let snap = PlaneUsageSnapshotDto {
            plane_id: PlaneId::codex_app_server(),
            status: PlaneUsageStatus::Available,
            groups: vec![UsageGroupDto {
                name: None,
                windows: vec![
                    UsageWindowDto::new(
                        UsageWindowKind::FiveHour,
                        "5h",
                        18.5,
                        Some(1_766_920_800),
                        None,
                    ),
                    UsageWindowDto::new(
                        UsageWindowKind::Weekly,
                        "7d",
                        84.0,
                        Some(1_767_400_000),
                        None,
                    ),
                ],
            }],
            credits_label: Some("120.5".into()),
            plan_label: Some("plus".into()),
            updated_at_epoch_secs: Some(1_766_910_000),
            note: None,
        };
        assert_eq!(
            snap.lowest_window().map(|w| w.kind),
            Some(UsageWindowKind::FiveHour)
        );

        let cmd = FrontendCommand::RefreshPlaneUsage {
            plane_id: PlaneId::antigravity_acp(),
        };
        let cmd_json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&cmd_json).unwrap(),
            cmd
        );

        let ev = FrontendEvent::PlaneUsageUpdated {
            snapshot: snap.clone(),
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&ev_json).unwrap(), ev);

        // Backward compat: omitting `plane_usage` from legacy bootstrap JSON defaults to empty map.
        let mut bs = sample();
        bs.plane_usage.insert(snap.plane_id.clone(), snap);
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_usage").is_some());
        val.as_object_mut().unwrap().remove("plane_usage");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_usage.is_empty());
    }

    #[test]
    fn plane_launch_state_round_trips_and_omits_when_none() {
        let state = PlaneLaunchStateDto {
            plane_id: PlaneId::codex_app_server(),
            stage: PlaneLaunchStage::OpeningSession,
            started_at_ms: 1_766_910_000_000,
        };
        let ev = FrontendEvent::PlaneLaunchStateChanged {
            session_id: SessionId::new("sess_launch").unwrap(),
            request_id: Some(RequestId::new("req_launch").unwrap()),
            launch_state: Some(state.clone()),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("opening_session"));
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), ev);

        let clear = FrontendEvent::PlaneLaunchStateChanged {
            session_id: SessionId::new("sess_launch").unwrap(),
            request_id: None,
            launch_state: None,
        };
        let clear_json = serde_json::to_string(&clear).unwrap();
        assert!(!clear_json.contains("\"launch_state\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&clear_json).unwrap(),
            clear
        );
    }

    #[test]
    fn plane_update_dtos_commands_event_and_bootstrap_round_trip() {
        let info = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: Some("1.6.4".into()),
            state: PlaneUpdateState::UpdateAvailable,
            can_self_update: true,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(1_766_910_000),
            auth_state: PlaneAuthState::Authenticated,
            available_models: vec![PlaneModelOptionDto {
                id: "gemini-4-hydrogen-high".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            slash_commands: Vec::new(),
            account_label: Some("alice@example.com (Google OAuth)".into()),
            models_refreshing: false,
            last_refresh_status: Some("Loaded 1 model".into()),
            login_flow: None,
        };
        let info_json = serde_json::to_string(&info).unwrap();
        assert!(info_json.contains("update_available"));
        assert_eq!(
            serde_json::from_str::<PlaneUpdateInfoDto>(&info_json).unwrap(),
            info
        );

        let check_cmd = FrontendCommand::CheckPlaneUpdates;
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&check_cmd).unwrap())
                .unwrap(),
            check_cmd
        );

        let upd_cmd = FrontendCommand::UpdatePlaneCli {
            plane_id: PlaneId::claude_agent_cli(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&upd_cmd).unwrap())
                .unwrap(),
            upd_cmd
        );

        let mut updates = BTreeMap::new();
        updates.insert(info.plane_id.clone(), info.clone());
        let ev = FrontendEvent::PlaneUpdatesChanged {
            updates: updates.clone(),
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&ev_json).unwrap(), ev);

        // Backward compat: omitting `plane_updates` from legacy bootstrap JSON defaults to empty map.
        let mut bs = sample();
        bs.plane_updates = updates;
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_updates").is_some());
        val.as_object_mut().unwrap().remove("plane_updates");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_updates.is_empty());

        for state in [
            PlaneUpdateState::Unknown,
            PlaneUpdateState::Checking,
            PlaneUpdateState::UpToDate,
            PlaneUpdateState::UpdateAvailable,
            PlaneUpdateState::Updating,
            PlaneUpdateState::Updated,
            PlaneUpdateState::ManualRequired,
            PlaneUpdateState::Failed,
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneUpdateState>(&encoded).unwrap(),
                state
            );
        }
    }

    #[test]
    fn plane_install_dtos_commands_event_and_bootstrap_round_trip() {
        let install_cmd = FrontendCommand::InstallPlaneCli {
            plane_id: PlaneId::codex_app_server(),
            target_dir: Some("X:\\skarn-tools".into()),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&install_cmd).unwrap())
                .unwrap(),
            install_cmd
        );

        let login_cmd = FrontendCommand::LoginPlaneCli {
            plane_id: PlaneId::gemini_cli_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&login_cmd).unwrap())
                .unwrap(),
            login_cmd
        );

        let uninstall_cmd = FrontendCommand::UninstallPlaneCli {
            plane_id: PlaneId::antigravity_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(
                &serde_json::to_string(&uninstall_cmd).unwrap()
            )
            .unwrap(),
            uninstall_cmd
        );

        for state in [
            PlaneInstallState::Idle,
            PlaneInstallState::Installing {
                message: "Installing Codex…".into(),
            },
            PlaneInstallState::Uninstalling {
                message: "Uninstalling Antigravity…".into(),
            },
            PlaneInstallState::Failed {
                error: "npm not found".into(),
                output_snippet: Some("stderr tail".into()),
            },
            PlaneInstallState::Installed {
                resolved_path: "X:\\skarn-tools\\codex\\node_modules\\.bin\\codex.cmd".into(),
            },
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneInstallState>(&encoded).unwrap(),
                state
            );
        }

        let mut installs = BTreeMap::new();
        installs.insert(
            PlaneId::codex_app_server(),
            PlaneInstallState::Installing {
                message: "Installing Codex…".into(),
            },
        );
        let ev = FrontendEvent::PlaneInstallsChanged {
            installs: installs.clone(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&ev).unwrap()).unwrap(),
            ev
        );

        let login_ev = FrontendEvent::PlaneLoginCommandReady {
            plane_id: PlaneId::antigravity_acp(),
            command: "& 'X:\\skarn-tools\\agy\\agy.exe' acp --login".into(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&login_ev).unwrap())
                .unwrap(),
            login_ev
        );

        let mut bs = sample();
        bs.plane_installs = installs;
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_installs").is_some());
        val.as_object_mut().unwrap().remove("plane_installs");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_installs.is_empty());
    }

    #[test]
    fn plane_login_flow_state_and_commands_round_trip_and_backward_compat() {
        for state in [
            PlaneLoginFlowState::Idle,
            PlaneLoginFlowState::Starting {
                message: "Starting Antigravity sign-in…".into(),
            },
            PlaneLoginFlowState::AwaitingCode {
                auth_url: "https://example.invalid/oauth".into(),
                message: "Paste authorization code or redirect URL".into(),
            },
            PlaneLoginFlowState::Verifying {
                message: "Completing sign-in & loading models…".into(),
            },
            PlaneLoginFlowState::Failed {
                message: "Sign-in failed".into(),
            },
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneLoginFlowState>(&encoded).unwrap(),
                state
            );
        }
        assert_eq!(PlaneLoginFlowState::default(), PlaneLoginFlowState::Idle);
        assert_eq!(
            serde_json::to_string(&PlaneLoginFlowState::Idle).unwrap(),
            r#"{"state":"idle"}"#
        );

        let info_with_flow = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: None,
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: PlaneAuthState::AuthRequired,
            available_models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: Some(PlaneLoginFlowState::AwaitingCode {
                auth_url: "https://example.invalid/oauth".into(),
                message: "Paste code".into(),
            }),
        };
        let encoded_with = serde_json::to_value(&info_with_flow).unwrap();
        assert!(encoded_with.get("login_flow").is_some());
        assert_eq!(
            serde_json::from_value::<PlaneUpdateInfoDto>(encoded_with.clone()).unwrap(),
            info_with_flow
        );

        // Backward compat: omitting `login_flow` deserializes cleanly to `None`,
        // and `None` is omitted on serialization.
        let mut legacy = encoded_with;
        legacy.as_object_mut().unwrap().remove("login_flow");
        let decoded_legacy: PlaneUpdateInfoDto = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded_legacy.login_flow, None);
        let reencoded_legacy = serde_json::to_value(&decoded_legacy).unwrap();
        assert!(reencoded_legacy.get("login_flow").is_none());

        let submit_cmd = FrontendCommand::SubmitPlaneLoginCode {
            plane_id: PlaneId::antigravity_acp(),
            code: "test-auth-code-placeholder".into(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&submit_cmd).unwrap())
                .unwrap(),
            submit_cmd
        );

        let cancel_cmd = FrontendCommand::CancelPlaneLogin {
            plane_id: PlaneId::antigravity_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&cancel_cmd).unwrap())
                .unwrap(),
            cancel_cmd
        );
    }

    #[test]
    fn last_execution_plane_and_create_session_options_backward_compat() {
        let legacy_create: FrontendCommand =
            serde_json::from_str(r#"{"type":"create_session","payload":{"isolation":"direct"}}"#)
                .expect("legacy create_session");
        assert_eq!(
            legacy_create,
            FrontendCommand::CreateSession {
                isolation: WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: None,
                model_id: None,
                reasoning_effort: None,
            }
        );

        let full_create = FrontendCommand::CreateSession {
            isolation: WorkspaceIsolation::Worktree,
            base_ref: Some("main".into()),
            plane_id: Some(PlaneId::antigravity_acp()),
            model_id: Some("gemini-4-hydrogen-high".into()),
            reasoning_effort: Some("high".into()),
        };
        let encoded_create = serde_json::to_string(&full_create).unwrap();
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&encoded_create).unwrap(),
            full_create
        );

        let empty_patch: SettingsPatchDto = serde_json::from_str("{}").unwrap();
        assert_eq!(empty_patch.last_execution_plane, None);

        let patch = SettingsPatchDto {
            last_execution_plane: Some("antigravity_acp".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<SettingsPatchDto>(&serde_json::to_string(&patch).unwrap())
                .unwrap(),
            patch
        );

        let mut view = sample().settings;
        view.last_execution_plane = None;
        let view_json = serde_json::to_value(&view).unwrap();
        assert!(view_json.get("last_execution_plane").is_none());
        let decoded_view: SettingsViewDto = serde_json::from_value(view_json).unwrap();
        assert_eq!(decoded_view.last_execution_plane, None);
    }

    #[test]
    fn plane_slash_command_serde_round_trip_and_backward_compat() {
        let cmd = PlaneSlashCommand {
            name: "swarm".into(),
            description: "Run parallel agents on a task.".into(),
            input_hint: Some("<goal>".into()),
        };
        let encoded = serde_json::to_value(&cmd).unwrap();
        assert_eq!(
            serde_json::from_value::<PlaneSlashCommand>(encoded).unwrap(),
            cmd
        );

        let no_hint = PlaneSlashCommand {
            name: "boost".into(),
            description: "Invoke multi-agent orchestrator.".into(),
            input_hint: None,
        };
        let no_hint_val = serde_json::to_value(&no_hint).unwrap();
        assert!(no_hint_val.get("input_hint").is_none());
        assert_eq!(
            serde_json::from_value::<PlaneSlashCommand>(no_hint_val).unwrap(),
            no_hint
        );

        let mut desc = PlaneDescriptor::native_skarn();
        desc.slash_commands = vec![cmd.clone()];
        let desc_json = serde_json::to_value(&desc).unwrap();
        assert!(desc_json.get("slash_commands").is_some());
        let mut legacy_desc = desc_json;
        legacy_desc
            .as_object_mut()
            .unwrap()
            .remove("slash_commands");
        let decoded_desc: PlaneDescriptor = serde_json::from_value(legacy_desc).unwrap();
        assert!(decoded_desc.slash_commands.is_empty());

        let update = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.5".into()),
            latest_version: None,
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: PlaneAuthState::Authenticated,
            available_models: Vec::new(),
            slash_commands: vec![cmd],
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        };
        let mut update_json = serde_json::to_value(&update).unwrap();
        assert!(update_json.get("slash_commands").is_some());
        assert_eq!(
            serde_json::from_value::<PlaneUpdateInfoDto>(update_json.clone()).unwrap(),
            update
        );
        update_json
            .as_object_mut()
            .unwrap()
            .remove("slash_commands");
        let decoded_update: PlaneUpdateInfoDto = serde_json::from_value(update_json).unwrap();
        assert!(decoded_update.slash_commands.is_empty());
        assert!(serde_json::to_value(&decoded_update)
            .unwrap()
            .get("slash_commands")
            .is_none());
    }
}
