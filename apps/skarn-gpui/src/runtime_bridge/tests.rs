#[cfg(test)]
mod cases {
    use super::super::*;

    #[test]
    fn sidebar_status_respects_strict_mutual_exclusivity_priority() {
        assert_eq!(
            derive_sidebar_status(true, true, true, true),
            SidebarStatus::NeedsApproval
        );
        assert_eq!(
            derive_sidebar_status(false, true, true, true),
            SidebarStatus::Working
        );
        assert_eq!(
            derive_sidebar_status(false, false, true, true),
            SidebarStatus::Error
        );
        assert_eq!(
            derive_sidebar_status(false, false, false, true),
            SidebarStatus::Unread
        );
        assert_eq!(
            derive_sidebar_status(false, false, false, false),
            SidebarStatus::Idle
        );
    }

    #[test]
    fn turn_work_summary_aggregates_steps_calls_issues_and_duration() {
        let thought = "- Read runtime state\n- Check GPUI layout\n";
        let tools = vec![
            ToolWorkItem {
                call_id: "c1".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"src/main.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c2".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"src/theme.rs"}"#.into(),
                result_summary: Some("failed".into()),
                is_err: true,
                policy_blocked: false,
                finished: true,
            },
        ];
        let summary = TurnWorkSummaryData::from_parts("t1", thought.into(), tools, 2.4, false)
            .expect("non-empty work summary");
        assert_eq!(summary.steps_count(), 2);
        assert_eq!(summary.calls_count(), 2);
        assert_eq!(summary.issue_count, 1);
        assert_eq!(
            summary.collapsed_label(),
            "Worked for 2.4s · 2 steps · 2 calls"
        );
        assert_eq!(
            summary.summary_toggle_label(),
            "Show work (2 steps · 2 calls)"
        );
    }

    #[test]
    fn reasoning_selector_hides_on_none_and_filters_mandatory_off_options() {
        let none_cap = ReasoningCapabilityDto::default();
        assert!(visible_reasoning_levels(&none_cap).is_empty());
        assert_eq!(
            resolve_effective_reasoning_effort(Some("high"), &none_cap),
            None
        );

        let mandatory_levels = ReasoningCapabilityDto {
            kind: ReasoningKindDto::Levels,
            supported_levels: vec!["none".into(), "low".into(), "medium".into(), "high".into()],
            default_level: Some("medium".into()),
            mandatory: true,
            supports_custom_passthrough: false,
        };
        let options = visible_reasoning_levels(&mandatory_levels);
        assert_eq!(
            options.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            vec!["low", "medium", "high"]
        );
        assert!(options.iter().any(|o| o.id == "medium" && o.is_default));
    }

    #[test]
    fn context_window_metrics_format_and_tone_match_studio_thresholds() {
        assert_eq!(format_compact_tokens(950), "950");
        assert_eq!(format_compact_tokens(12_400), "12.4k");
        assert_eq!(format_compact_tokens(128_000), "128k");

        let usage = skarn_protocol::ContextWindowUsageDto {
            used_tokens: 96_000,
            context_window: 128_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 12_000,
            system_and_rules_tokens: 2_000,
            tools_tokens: 10_000,
            messages_tokens: 84_000,
            attachments_tokens: 0,
            is_estimated: false,
        };
        let warn = compute_context_metrics(Some(&usage), None, false);
        assert_eq!(warn.percent_rounded, 75);
        assert_eq!(warn.tone, ContextTone::Warn);
        assert!(warn.can_compact);

        let blocked = compute_context_metrics(Some(&usage), None, true);
        assert!(!blocked.can_compact);
    }

    #[test]
    fn minimal_text_change_handles_ascii_and_multibyte_utf16() {
        assert!(compute_minimal_text_change("same", "same").is_none());

        let mut s = "line1\n🦀 hello\nline3".to_string();
        let target = "line1\n🦀 world\nline3";
        let change = compute_minimal_text_change(&s, target).expect("change");
        assert_eq!(change.start.line, 1);
        assert_eq!(change.start.utf16_column, 3); // 🦀 (2 UTF-16) + space (1)
        assert_eq!(change.replacement, "world");
        apply_text_changes_to_string(&mut s, &[change]);
        assert_eq!(s, target);
    }

    fn base_live_session(id: &str, title: &str) -> AgentSessionLiveDto {
        AgentSessionLiveDto {
            session_id: SessionId::new(id).expect("session id"),
            title: title.into(),
            created_at: None,
            updated_at: None,
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: Vec::new(),
            timeline: Vec::new(),
            approvals: Vec::new(),
            plan_phase: skarn_protocol::PlanPhaseDto::default(),
            plan: None,
            todos: Vec::new(),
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

    #[test]
    fn two_round_turn_collapses_into_one_summary_folds_interim_and_clears_recovered_issue() {
        use skarn_protocol::{
            AgentTimelineEntryDto, AgentTurnDoneDto, ChatDeltaDto, MessageDto, MessageId,
            MessageRole, ToolCallStartedDto, ToolResultDto, TurnId,
        };

        let sid = SessionId::new("sess_u3").expect("sid");
        let req = RequestId::new("req_u3").expect("req");
        let t1 = TurnId::new("turn_round_1").expect("t1");
        let t2 = TurnId::new("turn_round_2").expect("t2");
        let m_user = MessageId::new("msg_user_1").expect("mu");
        let m_interim = MessageId::new("msg_interim_1").expect("mi");
        let m_final = MessageId::new("msg_final_2").expect("mf");

        let mut session = base_live_session("sess_u3", "Fix agent loop");
        session.messages.push(MessageDto {
            message_id: m_user,
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Please fix the agent loop".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        // Durable final answer saved at end of Round 2.
        session.messages.push(MessageDto {
            message_id: m_final.clone(),
            session_id: sid.clone(),
            role: MessageRole::Assistant,
            text: "Done! Fixed the issue cleanly.".into(),
            model_id: Some("test/model".into()),
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let relaunch_text =
            "The first agent hit its tool-iteration cap before reporting. Relaunching...";
        session.timeline = vec![
            AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    tool_name: "subagent".into(),
                    args_json: r#"{"task":"inspect"}"#.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 2,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    result_summary: "iteration cap reached".into(),
                    is_err: true,
                    policy_blocked: false,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 3,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    message_id: m_interim,
                    sequence: 1,
                    text: relaunch_text.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 4,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    call_id: "c2".into(),
                    tool_name: "edit_file".into(),
                    args_json: r#"{"path":"src/composer.rs"}"#.into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 5,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    call_id: "c2".into(),
                    result_summary: "updated".into(),
                    is_err: false,
                    policy_blocked: false,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 6,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t2.clone(),
                    message_id: m_final,
                    sequence: 1,
                    text: "Done! Fixed the issue cleanly.".into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 7,
                event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                    request_id: req,
                    session_id: sid,
                    turn_id: t2,
                    total_tokens: 1200,
                    cost_usd: 0.01,
                    num_tools: 2,
                    approved: 0,
                    denied: 0,
                    completed: true,
                    end_message: "ok".into(),
                    model_id: Some("test/model".into()),
                    error: None,
                    context_usage: None,
                }),
            },
        ];

        let mut timings = HashMap::new();
        timings.insert(
            "turn_round_1".to_string(),
            TurnTiming {
                started_at_ms: 10_000,
                finished_at_ms: Some(18_400),
            },
        );
        timings.insert(
            "turn_round_2".to_string(),
            TurnTiming {
                started_at_ms: 18_400,
                finished_at_ms: Some(28_600),
            },
        );

        let items = build_transcript_items_with_timings(&session, &timings, 30_000);
        assert_eq!(items.len(), 2, "expected User + single AssistantTurn");
        assert!(matches!(items[0], TranscriptItem::UserMessage { .. }));
        let TranscriptItem::AssistantTurn {
            work, prose, error, ..
        } = &items[1]
        else {
            panic!("expected single AssistantTurn after UserMessage");
        };
        assert!(error.is_none());
        assert_eq!(prose, "Done! Fixed the issue cleanly.");
        assert!(
            !prose.contains("Relaunching"),
            "interim narration must not leak into final prose"
        );
        let work = work.as_ref().expect("single TurnWorkSummaryData");
        assert_eq!(work.calls_count(), 2);
        assert_eq!(work.steps_count(), 1);
        assert_eq!(work.interim_narrations, vec![relaunch_text.to_string()]);
        assert!((work.duration_seconds - 18.6).abs() < 0.01);
        assert_eq!(work.unresolved_issues, 0);
        assert_eq!(work.issue_count, 0);
        assert_eq!(work.recovered_issues, 1);
        assert!(
            work.tools[0].is_err,
            "expanded inner tool row retains error"
        );
        assert!(!work.tools[1].is_err);
        assert_eq!(
            work.collapsed_label(),
            "Worked for 18.6s · 1 step · 2 calls"
        );
    }

    #[test]
    fn unresolved_error_turn_keeps_top_level_issue_badge() {
        use skarn_protocol::{
            AgentTimelineEntryDto, AgentTurnDoneDto, MessageId, ToolCallStartedDto, ToolResultDto,
            TurnId,
        };

        let sid = SessionId::new("sess_fail").expect("sid");
        let req = RequestId::new("req_fail").expect("req");
        let t1 = TurnId::new("turn_fail").expect("t1");
        let mut session = base_live_session("sess_fail", "Failing turn");
        session.messages.push(skarn_protocol::MessageDto {
            message_id: MessageId::new("msg_u").expect("u"),
            session_id: sid.clone(),
            role: skarn_protocol::MessageRole::User,
            text: "Run broken command".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        session.timeline = vec![
            AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    tool_name: "run_command".into(),
                    args_json: "{}".into(),
                }),
            },
            AgentTimelineEntryDto {
                sequence: 2,
                event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: t1.clone(),
                    call_id: "c1".into(),
                    result_summary: "permission denied".into(),
                    is_err: true,
                    policy_blocked: true,
                }),
            },
            AgentTimelineEntryDto {
                sequence: 3,
                event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                    request_id: req,
                    session_id: sid,
                    turn_id: t1,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    num_tools: 1,
                    approved: 0,
                    denied: 1,
                    completed: false,
                    end_message: "blocked".into(),
                    model_id: None,
                    error: Some(ProtocolErrorDto {
                        code: "policy_blocked".into(),
                        message: "Action blocked".into(),
                        ..Default::default()
                    }),
                    context_usage: None,
                }),
            },
        ];

        let items = build_transcript_items(&session);
        let TranscriptItem::AssistantTurn { work, error, .. } = &items[1] else {
            panic!("expected AssistantTurn");
        };
        assert!(error.is_some());
        let w = work.as_ref().expect("work summary");
        assert_eq!(w.unresolved_issues, 1);
        assert_eq!(w.issue_count, 1);
        assert_eq!(w.recovered_issues, 0);
    }

    #[test]
    fn live_context_metrics_update_above_zero_mid_turn_and_include_subagents() {
        use skarn_protocol::{
            AgentTimelineEntryDto, ChatDeltaDto, MessageDto, MessageId, MessageRole,
            SubagentActivityDto, SubagentCompletedDto, SubagentPolicyDto, SubagentRunState,
            SubagentSnapshotDto, TurnId,
        };

        let sid = SessionId::new("sess_ctx").expect("sid");
        let req = RequestId::new("req_ctx").expect("req");
        let t1 = TurnId::new("t_ctx").expect("t1");
        let mut session = base_live_session("sess_ctx", "Active run");
        session.active_request_id = Some(req.clone());
        session.context_usage = None; // Gateway omitted usage fields.
        session.messages.push(MessageDto {
            message_id: MessageId::new("mu").expect("mu"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Analyze this large codebase and report findings".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });
        session.timeline.push(AgentTimelineEntryDto {
            sequence: 1,
            event: AgentTimelineEventDto::Message(ChatDeltaDto {
                request_id: req,
                session_id: sid.clone(),
                turn_id: t1,
                message_id: MessageId::new("ma").expect("ma"),
                sequence: 1,
                text: "a".repeat(1200),
            }),
        });
        session.subagents.push(SubagentSnapshotDto {
            started: SubagentActivityDto::Started {
                parent_session_id: sid.clone(),
                child_id: "child-1".into(),
                name: Some("Explorer".into()),
                policy: SubagentPolicyDto::ReadOnly,
                mission: "Search modules for auth bugs".into(),
            },
            state: SubagentRunState::Done,
            tool_name: None,
            timeline: vec![SubagentActivityDto::Delta {
                parent_session_id: sid.clone(),
                child_id: "child-1".into(),
                message_id: "sub_m1".into(),
                sequence: 1,
                text: "x".repeat(800),
            }],
            completed: Some(SubagentCompletedDto {
                child_id: "child-1".into(),
                parent_session_id: sid,
                policy: SubagentPolicyDto::ReadOnly,
                ok: true,
                error: None,
                final_message: "Found 2 auth findings".into(),
                artifacts: Vec::new(),
                terminal_status: None,
                steps_used: Some(3),
                max_steps: Some(8),
                elapsed_ms: Some(4_200),
            }),
            cancelled: false,
        });

        let metrics = compute_live_context_metrics(Some(&session), Some(128_000), true);
        assert!(
            metrics.used_tokens > 2_000,
            "expected live token estimate > 2000, got {}",
            metrics.used_tokens
        );
        assert!(
            metrics.percent_rounded >= 1,
            "expected radial ring percent >= 1% mid-turn, got {}%",
            metrics.percent_rounded
        );
        assert!(metrics.is_estimated);
        assert_eq!(metrics.main_thread_tokens, metrics.used_tokens);
        assert_eq!(metrics.subagent_count, 1);
        assert!(metrics.subagent_offloaded_tokens > 200);
    }

    #[test]
    fn structured_plan_extraction_and_turn_file_change_deltas() {
        let prose = "I explored the files.\n\n## Plan\nUpdate the shell safely.\n1. Add toggle pill to composer.rs\n2. Render PlanCard in transcript.rs\n3. Add tests\n";
        let plan = extract_structured_plan("turn-1", prose).expect("plan extracted");
        assert_eq!(plan.title, "Plan");
        assert_eq!(plan.summary.as_deref(), Some("Update the shell safely."));
        assert_eq!(plan.steps.len(), 3);
        assert_eq!(plan.steps[0], "Add toggle pill to composer.rs");

        // Regular prose without a plan heading should not trigger a PlanCard.
        assert!(extract_structured_plan("t2", "Here are three tips:\n1. One\n2. Two\n").is_none());

        let tools = vec![
            ToolWorkItem {
                call_id: "c1".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"a\nb\n","new_string":"a\nb\nc\nd\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c2".into(),
                tool_name: "edit_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"x\ny\n","new_string":"z\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "c3".into(),
                tool_name: "write_file".into(),
                args_summary: r#"{"path":"apps/skarn-gpui/src/command_palette.rs","content":"l1\nl2\nl3\n"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
        ];
        let summary = TurnWorkSummaryData::from_parts("t1", String::new(), tools, 1.8, false)
            .expect("summary");
        assert_eq!(summary.file_changes.len(), 2);
        assert_eq!(
            summary.file_changes[0].path,
            "apps/skarn-gpui/src/composer.rs"
        );
        assert_eq!(summary.file_changes[0].additions, 3);
        assert_eq!(summary.file_changes[0].deletions, 2);
        assert_eq!(leaf_filename(&summary.file_changes[0].path), "composer.rs");
        assert_eq!(summary.total_additions(), 6);
        assert_eq!(summary.total_deletions(), 2);
    }

    #[test]
    fn cli_args_parse_surface_flags_and_workspace_paths() {
        assert_eq!(
            StartupSurface::parse_cli_args(Vec::<String>::new()),
            (None, None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--editor".to_string()]),
            (Some(StartupSurface::Editor), None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--both".to_string()]),
            (Some(StartupSurface::Both), None)
        );
        assert_eq!(
            StartupSurface::parse_cli_args(["--agents".to_string()]),
            (Some(StartupSurface::Agents), None)
        );

        let cli_dir = tempfile::tempdir().expect("cli tempdir");
        let cli_file = cli_dir.path().join("hello.rs");
        std::fs::write(&cli_file, "fn main() {}\n").expect("write cli file");
        let expected_dir = skarn_fs::strip_verbatim_prefix(
            &std::fs::canonicalize(cli_dir.path())
                .unwrap_or_else(|_| cli_dir.path().to_path_buf())
                .to_string_lossy(),
        )
        .into_owned();

        let (surf_dir, ws_dir) =
            StartupSurface::parse_cli_args([cli_dir.path().to_string_lossy().to_string()]);
        assert_eq!(surf_dir, None);
        assert_eq!(ws_dir.as_deref(), Some(expected_dir.as_str()));

        let (surf_file, ws_file) = StartupSurface::parse_cli_args([
            "--editor".to_string(),
            cli_file.to_string_lossy().to_string(),
        ]);
        assert_eq!(surf_file, Some(StartupSurface::Editor));
        assert_eq!(ws_file.as_deref(), Some(expected_dir.as_str()));

        let missing = cli_dir.path().join("does-not-exist-xyz");
        assert_eq!(
            StartupSurface::parse_cli_args([missing.to_string_lossy().to_string()]),
            (None, None)
        );
    }

    #[test]
    fn streaming_header_label_switches_from_thinking_to_responding_when_prose_begins() {
        let mut work = TurnWorkSummaryData::from_parts(
            "t_header_lbl",
            "Analyzing repository layout".into(),
            Vec::new(),
            12.4,
            true,
        )
        .expect("work summary");
        assert!(
            work.collapsed_label().contains("thinking ..."),
            "before visible prose, expected thinking label, got {}",
            work.collapsed_label()
        );

        work.has_visible_prose = true;
        assert!(
            work.collapsed_label().contains("responding ..."),
            "once visible prose starts, expected responding label, got {}",
            work.collapsed_label()
        );
        assert!(
            !work.collapsed_label().contains("thinking ..."),
            "header must not remain stuck on thinking ... while prose streams"
        );
    }

    #[test]
    fn project_key_respects_os_case_sensitivity() {
        #[cfg(windows)]
        {
            assert_eq!(
                project_key(Some(r"\\?\Z:\Fixtures\Skarn\")),
                project_key(Some("z:/fixtures/skarn"))
            );
            assert_eq!(
                project_key(Some(r"Z:\Fixtures\\Skarn///")),
                "z:/fixtures/skarn"
            );
        }
        #[cfg(not(windows))]
        {
            assert_ne!(
                project_key(Some("/fixtures/Skarn")),
                project_key(Some("/fixtures/skarn"))
            );
            assert_eq!(project_key(Some("/fixtures//Skarn/")), "/fixtures/Skarn");
            assert_eq!(project_key(Some("/")), "/");
        }
        assert_eq!(project_key(None), "__no_project__");
        assert_eq!(project_key(Some("   ")), "__no_project__");
    }

    #[test]
    fn update_progress_callback_forwards_nonzero_bytes_and_percent() {
        let progress = Arc::new(UpdateDownloadProgress::new(1000));
        let cb = progress.callback();
        assert_eq!(progress.snapshot(), (0, 1000));
        assert!(!progress.is_done());
        cb(250, 1000);
        let (downloaded, total) = progress.snapshot();
        assert_eq!((downloaded, total), (250, 1000));
        let pct = (downloaded as f64 / total as f64 * 100.0).round();
        assert_eq!(pct, 25.0);
        cb(1000, 1000);
        progress.mark_done();
        assert_eq!(progress.snapshot(), (1000, 1000));
        assert!(progress.is_done());
    }

    #[test]
    fn toast_all_hovered_helper_tracks_pause_state() {
        let now = std::time::Instant::now();
        let mut q = crate::toasts::ToastQueue::new();
        assert!(!q.all_hovered());
        let id = q.push(ToastTone::Error, "Failed", Some("detail".into()), now);
        assert!(!q.all_hovered());
        assert!(q.set_hovered(id, true, now));
        assert!(!q.set_hovered(id, true, now)); // duplicate hover emits no spurious notify
        assert!(q.all_hovered());
        assert!(q.set_hovered(id, false, now));
        assert!(!q.all_hovered());
    }

    #[gpui::test]
    async fn provider_disconnect_defers_keyring_work_and_serializes_mutations(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        let dir = tempfile::tempdir().unwrap();
        // This constructor uses the in-memory key source.
        let runtime = Arc::new(SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge = cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx)));
        bridge.update(cx, |b, cx| {
            b.disconnect_provider(cx);
            b.connect_provider(String::new(), String::new(), false, cx);
            assert!(b.provider_operation == Some(ProviderOperation::Disconnect));
            assert!(b.provider_feedback.is_none());
        });
        cx.run_until_parked();
        bridge.read_with(cx, |b, _| {
            assert!(b.provider_operation.is_none());
            assert!(matches!(b.provider_feedback, Some(Ok(_))));
        });
    }

    #[test]
    fn keyring_status_and_update_install_stay_off_ui_thread() {
        let src = include_str!("mod.rs");

        // 1. `refresh_runtime_caches` must never call `runtime.api_key_status()`.
        let cache_fn = src
            .split("pub fn refresh_runtime_caches(&mut self) {")
            .nth(1)
            .expect("refresh_runtime_caches exists")
            .split('}')
            .next()
            .expect("refresh_runtime_caches body");
        assert!(
            !cache_fn.contains("api_key_status"),
            "refresh_runtime_caches must not call runtime.api_key_status() synchronously"
        );

        // 2. `download_and_install_update` must run `install_verified_update` inside
        //    `background_executor().spawn(...)`, never inside `this.update(...)`.
        let update_fn = include_str!("updates.rs")
            .split("pub fn download_and_install_update(")
            .nth(1)
            .expect("download_and_install_update exists");
        let spawn_idx = update_fn
            .find("install_verified_update(")
            .expect("install_verified_update call");
        let before = &update_fn[..spawn_idx];
        assert!(
            before
                .rfind("background_executor()")
                .is_some_and(|bg| before.rfind("this.update(").is_none_or(|upd| bg > upd)),
            "install_verified_update must execute on background_executor(), not inside this.update()"
        );
    }

    #[gpui::test]
    async fn delete_session_removes_inactive_and_active_without_resurrection_on_resync(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bridge = cx.update(|cx| cx.new(|cx| RuntimeBridge::with_runtime(rt, false, cx)));

        let (sid_a, sid_b) = cx.update(|cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                let a = b.active_session_id.clone().expect("sid_a");
                b.new_session(cx);
                let b_id = b.active_session_id.clone().expect("sid_b");
                b.last_stream_message_id = Some("msg-stale".into());
                (a, b_id)
            })
        });
        assert_ne!(sid_a, sid_b);

        // 1. Delete inactive session (sid_a) -> active session (sid_b) remains selected.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_a.clone(), cx));
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert_eq!(b.active_session_id.as_ref(), Some(&sid_b));
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_a));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_a));
        });

        // 2. Resync does not resurrect sid_a.
        cx.update(|cx| {
            bridge.update(cx, |b, _| b.resync_from_runtime());
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.snapshot.sessions.iter().all(|s| s.session_id != sid_a));
            assert!(b
                .bootstrap
                .agent_sessions
                .iter()
                .all(|s| s.session_id != sid_a));
        });

        // 3. Delete active session (sid_b) -> resets cleanly to empty state & clears last_stream_message_id.
        cx.update(|cx| {
            bridge.update(cx, |b, cx| b.delete_session(sid_b.clone(), cx));
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.active_session_id.is_none());
            assert!(b.last_stream_message_id.is_none());
            assert!(b.snapshot.sessions.is_empty());
            assert!(b.bootstrap.agent_sessions.is_empty());
        });

        // 4. Resync after deleting the last session keeps state cleanly empty.
        cx.update(|cx| {
            bridge.update(cx, |b, _| b.resync_from_runtime());
        });
        cx.read(|cx| {
            let b = bridge.read(cx);
            assert!(b.active_session_id.is_none());
            assert!(b.snapshot.sessions.is_empty());
            assert!(b.bootstrap.agent_sessions.is_empty());
        });
    }
}
