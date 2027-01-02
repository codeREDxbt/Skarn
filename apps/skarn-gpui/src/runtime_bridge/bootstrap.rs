use super::*;

impl RuntimeBridge {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let runtime = Arc::new(SkarnRuntime::new());
        if let Some(prefs_path) = runtime
            .preferences_path()
            .cloned()
            .or_else(|| skarn_runtime::agents_preferences::default_path().ok())
        {
            let _ = runtime
                .agent_preferences()
                .get_or_load(&runtime, &prefs_path);
        }
        Self::with_runtime(runtime, true, cx)
    }

    pub fn with_runtime(
        runtime: Arc<SkarnRuntime>,
        run_boot_probe: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let gpui_prefs_path = default_gpui_prefs_path(&runtime);
        let loaded_prefs = gpui_prefs_path
            .as_deref()
            .map(GpuiPreferences::load)
            .unwrap_or_default();
        let mut recent_workspaces: Vec<String> = Vec::new();
        for raw in &loaded_prefs.recent_workspaces {
            let clean = skarn_fs::strip_verbatim_prefix(raw.trim()).into_owned();
            let key = project_key(Some(&clean));
            if !clean.is_empty()
                && !recent_workspaces
                    .iter()
                    .any(|p| project_key(Some(p)) == key)
            {
                recent_workspaces.push(clean);
            }
        }
        let mut last_workspace = loaded_prefs
            .last_workspace
            .as_deref()
            .map(skarn_fs::strip_verbatim_path)
            .filter(|p| !p.as_os_str().is_empty());

        // Restore the user's actual last project ONLY if no explicit workspace
        // was already attached (e.g. via SKARN_WORKSPACE_ROOT) and the saved
        // folder still exists. Otherwise stay explicitly in Scratch (No Project).
        if runtime.bootstrap().workspace.root.is_none() {
            if let Some(ref saved) = last_workspace {
                if saved.is_dir() {
                    let env = RequestEnvelope {
                        protocol_version: PROTOCOL_VERSION,
                        request_id: Self::next_request_id(),
                        core_instance_id: Some(runtime.core_instance_id()),
                        workspace_id: None,
                        session_id: None,
                        payload: FrontendCommand::OpenFolderAt {
                            root: skarn_fs::display_path(saved),
                        },
                    };
                    let _ = runtime.dispatch_result(env);
                } else {
                    last_workspace = None;
                }
            }
        }
        let bootstrap = runtime.bootstrap();
        if let Some(ref active_root) = bootstrap.workspace.root {
            let clean = skarn_fs::strip_verbatim_prefix(active_root).into_owned();
            let key = project_key(Some(&clean));
            recent_workspaces.retain(|p| project_key(Some(p)) != key);
            recent_workspaces.insert(0, clean.clone());
            recent_workspaces.truncate(skarn_settings::MAX_RECENT_PROJECTS);
            last_workspace = Some(PathBuf::from(clean));
        }
        let snapshot = runtime.agents_snapshot();
        let theme_variant = ThemeVariant::from_settings_key(&bootstrap.settings.theme);
        let local_only = bootstrap.settings.local_only;
        let default_view_mode = TranscriptViewMode::from_key(&loaded_prefs.default_view_mode);
        let startup_mode = runtime.startup_mode();
        let startup_surface = match startup_mode {
            StartupMode::EditorSplit => StartupSurface::from_key(&loaded_prefs.startup_surface)
                .unwrap_or(StartupSurface::Editor),
            other => StartupSurface::from_startup_mode(other, &runtime.last_active_surface()),
        };
        let editor_right_dock_open = StartupSurface::resolve_initial_editor_right_dock_open(
            startup_surface,
            startup_mode,
            loaded_prefs.editor_right_dock_open,
        );
        let sound_cues_enabled = loaded_prefs.sound_cues_enabled;
        let rich_composer_enabled = loaded_prefs.rich_composer;
        let auto_open_task_list = loaded_prefs.auto_open_task_list;
        let check_updates_on_startup = loaded_prefs.check_updates_on_startup;
        let initial_update_status = if local_only {
            UpdateStatus::BlockedLocalOnly
        } else if !crate::updates::UPDATES_ENABLED {
            UpdateStatus::Disabled(crate::updates::UPDATES_DISABLED_MESSAGE.into())
        } else {
            UpdateStatus::Idle
        };
        let active_session_id = snapshot
            .selected_session_id
            .clone()
            .or_else(|| snapshot.sessions.first().map(|s| s.session_id.clone()));
        let selected_model_id = active_session_id
            .as_ref()
            .and_then(|sid| {
                snapshot
                    .sessions
                    .iter()
                    .find(|s| &s.session_id == sid)
                    .and_then(|s| s.model_id.clone())
            })
            .or_else(|| bootstrap.active_model_id.clone());

        let mut rx = runtime.subscribe();
        let event_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                match rx.recv().await {
                    Ok(first) => {
                        let mut batch = vec![first];
                        while let Ok(next) = rx.try_recv() {
                            batch.push(next);
                        }
                        if this
                            .update(cx, |bridge, cx| {
                                let started = std::time::Instant::now();
                                let batch_len = batch.len();
                                let should_notify = bridge.apply_runtime_events(batch, cx);
                                let elapsed_ms = started.elapsed().as_millis();
                                if elapsed_ms >= 1_500 {
                                    skarn_runtime::crash_log::record_stall(
                                        &format!("apply_runtime_events(batch={batch_len})"),
                                        elapsed_ms,
                                    );
                                }
                                if should_notify {
                                    crate::perf::record_bridge_notify(
                                        crate::perf::NotifyTrigger::Events,
                                    );
                                    cx.notify();
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        if this
                            .update(cx, |bridge, cx| {
                                bridge.resync_from_runtime();
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            },
        );

        let probe_runtime = Arc::clone(&runtime);
        let boot_probe_task = if run_boot_probe {
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let handle = skarn_runtime::async_rt::spawn(async move {
                    probe_runtime.run_boot_probe().await;
                });
                let _ = handle.await;
                let _ = this.update(cx, |bridge, cx| {
                    bridge.resync_from_runtime();
                    cx.notify();
                });
            })
        } else {
            Task::ready(())
        };

        let file_tree = bootstrap.file_tree.clone();
        let open_buffers = bootstrap.buffers.clone();
        let active_buffer_id = bootstrap.active_buffer_id.clone();
        let open_tabs: Vec<EditorTabKind> = open_buffers
            .iter()
            .map(|b| EditorTabKind::File(b.buffer_id.clone()))
            .collect();
        let active_tab = active_buffer_id
            .clone()
            .map(EditorTabKind::File)
            .or_else(|| open_tabs.first().cloned());
        let git_status = bootstrap.git.clone();
        let git_branch = git_status.branch.clone();
        let diagnostics = bootstrap.diagnostics.clone();
        let lsp_servers = bootstrap.lsp_servers.clone();
        let (git_is_repo, git_entries, rich_branch, git_diff_stats) =
            read_git_repo_entries(bootstrap.workspace.root.as_deref());
        let initial_grants = bootstrap.scoped_grants.clone();
        let initial_checkpoints = bootstrap.turn_checkpoints.clone();
        let initial_plane_usage = bootstrap.plane_usage.clone();
        let initial_plane_updates = bootstrap.plane_updates.clone();
        let initial_plane_installs = bootstrap.plane_installs.clone();
        let initial_runs: Vec<WorkflowRunDto> = bootstrap
            .workflows
            .iter()
            .map(|w| WorkflowRunDto {
                run_id: w.run_id.clone(),
                name: w.name.clone(),
                status: w.status,
                phases: w
                    .phases
                    .iter()
                    .map(|name| skarn_protocol::WorkflowPhaseDto {
                        name: name.clone(),
                        status: w.status,
                    })
                    .collect(),
                steps: w.steps.clone(),
                reports: w.reports.clone(),
                artifacts: w.artifacts.clone(),
                phase_usage: w.phase_usage.clone(),
                tokens: w.tokens,
                cost_usd: w.cost_usd,
                max_cost_usd: 5.0,
                error: w.detail.clone(),
            })
            .collect();
        let initial_wf_id = initial_runs.first().map(|r| r.run_id.clone());

        let startup_update_task = if run_boot_probe
            && check_updates_on_startup
            && !local_only
            && crate::updates::UPDATES_ENABLED
        {
            cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
                let res = skarn_runtime::async_rt::spawn(check_for_update(false)).await;
                let _ = this.update(cx, |bridge, cx| {
                    if bridge.local_only {
                        bridge.update_status = UpdateStatus::BlockedLocalOnly;
                        cx.notify();
                        return;
                    }
                    if let Ok(Ok(info)) = res {
                        if info.newer {
                            let tag = info.latest_tag.clone();
                            bridge.update_status = UpdateStatus::UpdateAvailable(Box::new(info));
                            bridge.push_toast(
                                ToastTone::Info,
                                format!("Update available: {tag}"),
                                Some("Open Settings -> Updates to review and install.".into()),
                                None,
                                cx,
                            );
                        } else {
                            bridge.update_status = UpdateStatus::UpToDate {
                                checked_version: crate::updates::CURRENT_VERSION.to_string(),
                            };
                        }
                        cx.notify();
                    }
                });
            })
        } else {
            Task::ready(())
        };

        // Trigger lightweight off-thread local auth & model probing on startup, plus one
        // read-only CLI version check when not in Local-only mode (zero periodic timers).
        #[cfg(not(test))]
        if run_boot_probe {
            let rt = Arc::clone(&runtime);
            let req_id = RequestId::new(format!("plane-disc-boot-{}", Uuid::new_v4()))
                .expect("valid request id");
            let env = RequestEnvelope {
                protocol_version: PROTOCOL_VERSION,
                workspace_id: Some(bootstrap.workspace.id.clone()),
                core_instance_id: Some(rt.event_log().core_instance_id()),
                request_id: req_id,
                session_id: None,
                payload: FrontendCommand::RefreshPlaneModels { plane_id: None },
            };
            let _ = rt.dispatch_result(env);
            if !local_only {
                let req_id = RequestId::new(format!("plane-upd-boot-{}", Uuid::new_v4()))
                    .expect("valid request id");
                let env = RequestEnvelope {
                    protocol_version: PROTOCOL_VERSION,
                    workspace_id: Some(bootstrap.workspace.id.clone()),
                    core_instance_id: Some(rt.event_log().core_instance_id()),
                    request_id: req_id,
                    session_id: None,
                    payload: FrontendCommand::CheckPlaneUpdates,
                };
                let _ = rt.dispatch_result(env);
            }
        }

        let permission_mode = runtime.effective_permission_mode();

        let mut last_auto_opened_task_turn_key = HashMap::new();
        let mut last_seen_task_count = HashMap::new();
        let mut last_seen_task_fingerprint = HashMap::new();
        for session in &snapshot.sessions {
            let sid = session.session_id.clone();
            let count = session.todos.len();
            let fp = Self::session_task_fingerprint(session);
            last_seen_task_count.insert(sid.clone(), count);
            last_seen_task_fingerprint.insert(sid.clone(), fp);
            if count > 0 {
                last_auto_opened_task_turn_key.insert(sid, Self::session_task_turn_key(session));
            }
        }
        let cached_api_key_status = ApiKeyStatusDto {
            connected: false,
            has_key: false,
            source: "none".to_string(),
            base_url: String::new(),
            key_hint: None,
            active_model_id: bootstrap.active_model_id.clone(),
            last_error: None,
        };
        let cached_planes = runtime.available_planes();
        let frame_telemetry = Arc::new(crate::ui::motion::FrameTelemetry::new());
        crate::perf::register_telemetry(&frame_telemetry);
        let mut bridge = Self {
            runtime,
            gpui_prefs_path,
            bootstrap,
            snapshot,
            projection: AgentsProjection::default(),
            active_session_id,
            unread_sessions: HashSet::new(),
            theme_variant,
            local_only,
            view_mode: default_view_mode,
            default_view_mode,
            startup_surface,
            recent_workspaces,
            last_workspace,
            folder_picker_hook: None,
            sidebar_open: true,
            sidebar_auto_collapsed_by_inspector: false,
            sidebar_search: String::new(),
            settings_open: false,
            settings_tab: SettingsTab::Providers,
            settings_focused_plane: None,
            provider_operation: None,
            provider_feedback: None,
            selected_model_id,
            draft_plane_id: None,
            draft_model_id: None,
            last_model_by_plane: HashMap::new(),
            last_effort_by_plane_model: HashMap::new(),
            draft_reasoning_effort: None,
            permission_mode,
            work_mode: ComposerWorkMode::Build,
            approved_plan_ids: HashSet::new(),
            resolved_approval_ids: HashSet::new(),
            steering_notes: HashMap::new(),
            queued_prompts: HashMap::new(),
            paused_queue_sessions: HashSet::new(),
            user_cancelled_sessions: HashSet::new(),
            pending_composer_draft: None,
            trust_banner_dismissed_for: None,
            pending_untrusted_recovery: None,
            dismissed_turn_error_for: None,
            relinked_missing_folder_sessions: HashMap::new(),
            answered_questions: HashMap::new(),
            last_error: None,
            plane_usage: initial_plane_usage,
            plane_usage_refreshing: HashSet::new(),
            plane_updates: initial_plane_updates,
            plane_updates_checking: false,
            plane_installs: initial_plane_installs,
            plane_login_pending: HashSet::new(),
            opened_plane_login_urls: BTreeMap::new(),
            #[cfg(test)]
            login_url_open_history: Vec::new(),
            plane_models_refreshing: HashSet::new(),
            plane_refresh_status: BTreeMap::new(),
            manual_model_refresh_pending: HashSet::new(),
            plane_awaiting_first_auth_notice: HashSet::new(),
            plane_refresh_notice_gen: BTreeMap::new(),
            next_plane_refresh_notice_gen: 0,
            plane_refresh_notice_tasks: BTreeMap::new(),
            plane_redetecting: false,
            plane_auth_required: HashSet::new(),
            git_op_in_flight: false,
            last_editor_handoff_path: None,
            file_tree,
            file_tree_revision: 0,
            open_buffers,
            active_buffer_id,
            open_tabs,
            active_tab,
            git_status,
            git_entries,
            git_branch: rich_branch.or(git_branch),
            git_is_repo,
            git_diff_stats,
            git_feedback: None,
            diffs: HashMap::new(),
            diagnostics,
            lsp_servers,
            quick_open_visible: false,
            command_palette_open: false,
            agents_changes_open: false,
            overview_popover_open: false,
            inspector_overview_mode: false,
            inspector_open: false,
            inspector_tab: InspectorTab::Agents,
            inspector_width_px: if loaded_prefs.inspector_width_px.is_finite()
                && loaded_prefs.inspector_width_px > 0.0
            {
                loaded_prefs
                    .inspector_width_px
                    .clamp(INSPECTOR_MIN_WIDTH_PX, INSPECTOR_PERSIST_MAX_WIDTH_PX)
            } else {
                INSPECTOR_DEFAULT_WIDTH_PX
            },
            inspector_expanded: false,
            inspector_resizing: false,
            inspector_drag_start_x: 0.0,
            inspector_drag_start_width: INSPECTOR_DEFAULT_WIDTH_PX,
            inspector_pinned_closed_sessions: HashSet::new(),
            auto_surface_inspector_pending: false,
            last_auto_opened_task_turn_key,
            last_seen_task_count,
            last_seen_task_fingerprint,
            focused_subagent_id: None,
            subagents: BTreeMap::new(),
            subagent_order: Vec::new(),
            swarm_goals: HashMap::new(),
            agents_selected_diff: None,
            file_preview: None,
            file_preview_revision: 0,
            editor_left_sidebar_open: true,
            editor_left_tab: EditorLeftTab::Files,
            editor_right_dock_open,
            editor_left_width_px: EDITOR_SIDEBAR_WIDTH_PX,
            editor_right_width_px: EDITOR_AGENT_DOCK_WIDTH_PX,
            sound_cues_enabled,
            rich_composer_enabled,
            auto_open_task_list,
            check_updates_on_startup,
            update_status: initial_update_status,
            frame_timing_hud_visible: false,
            frame_telemetry,
            live_sidebar_width_bits: std::sync::atomic::AtomicU32::new(SIDEBAR_WIDTH_PX.to_bits()),
            window_focused: true,
            toasts: ToastQueue::new(),
            agents_sidebar_tab: AgentsSidebarTab::Sessions,
            pending_terminal_focus: false,
            bottom_dock_open: false,
            bottom_dock_tab: BottomDockTab::Terminal,
            bottom_dock_height_px: BOTTOM_DOCK_DEFAULT_HEIGHT_PX,
            terminals: Vec::new(),
            active_terminal_id: None,
            pending_terminal_command: None,
            last_terminal_cols: 80,
            last_terminal_rows: 16,
            workflow_runs: initial_runs,
            workflow_request_ids: HashMap::new(),
            workflow_approvals: Vec::new(),
            workflow_logs: HashMap::new(),
            active_workflow_run_id: initial_wf_id,
            scoped_grants: initial_grants,
            turn_checkpoints: initial_checkpoints,
            decision_traces: Vec::new(),
            live_browser_open: false,
            pending_composer_context: None,
            reply_target: None,
            edit_target: None,
            pending_edit_load: None,
            pending_composer_focus: false,
            #[cfg(test)]
            dispatched_prompts: Vec::new(),
            turn_timings: HashMap::new(),
            active_turn_anchor: HashMap::new(),
            pending_turn_start_ms: HashMap::new(),
            lightbox_image: None,
            cached_api_key_status,
            api_key_status_refresh_gen: 0,
            api_key_status_in_flight: false,
            api_key_status_needs_recheck: false,
            cached_planes,
            cached_dir_exists: std::cell::RefCell::new(HashMap::new()),
            transcript_epoch: 0,
            streaming_delta_seq: 0,
            last_delta_only_session_id: None,
            last_stream_message_id: None,
            stream_flush_scheduled: false,
            has_pending_stream_deltas: false,
            pending_delta_session: None,
            turn_timer_running: false,
            _event_task: event_task,
            _boot_probe_task: boot_probe_task,
            _api_key_status_task: Task::ready(()),
            _connect_task: Task::ready(()),
            _toast_task: Task::ready(()),
            _update_task: startup_update_task,
            _turn_timer_task: Task::ready(()),
            _stream_flush_task: Task::ready(()),
        };
        let initial_updates = bridge.plane_updates.clone();
        bridge.apply_plane_updates_metadata(&initial_updates, Some(cx));
        bridge.sync_cached_planes_from_updates();
        bridge.draft_plane_id = bridge
            .persisted_last_execution_plane_id()
            .filter(|pid| bridge.merged_plane(pid).is_some_and(|m| m.is_ready()));
        bridge.refresh_api_key_status_async(cx);
        bridge
    }
}
