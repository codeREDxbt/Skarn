#[cfg(test)]
mod cases {
    use super::super::turn::{
        build_claude_turn_args, sanitize_claude_effort_arg, sanitize_claude_model_arg,
    };
    use super::super::*;
    use crate::plane_usage::{claude_usage_cache_path, save_cached_usage};
    use skarn_protocol::{PlaneUsageStatus, UsageWindowKind};

    #[test]
    fn failed_launch_releases_its_cancellation_sender() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = crate::SkarnRuntime::from_settings_path_without_keyring(
            dir.path().join("settings.json"),
        );
        let engine = runtime.sessions();
        let session_id = engine.new_session().unwrap();
        let mut spec = ExternalCliSpec::claude_agent();
        let invalid = dir.path().join("invalid.exe");
        std::fs::write(&invalid, b"invalid executable").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&invalid, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        spec.fixed_executable = Some(invalid);
        let plane = ExternalCliPlane::new(spec);
        let mut events = runtime.subscribe();
        let id = RequestId::new("launch-failure").unwrap();
        plane
            .start_turn(
                &engine,
                PlaneTurnRequest {
                    log: runtime.event_log(),
                    retry: None,
                    envelope_session: Some(session_id.clone()),
                    request_id: id.clone(),
                    workspace_root: Some(dir.path().to_owned()),
                    payload: skarn_protocol::AgentRequestDto {
                        session_id,
                        prompt: "test".into(),
                        mode: skarn_protocol::AgentModeDto::Review,
                        model_id: None,
                        reasoning_effort: None,
                        system_instructions: None,
                        temperature: None,
                        editor_context: None,
                        attachments: vec![],
                        context_mentions: vec![],
                    },
                },
            )
            .unwrap();
        crate::async_rt::block_on(async {
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                loop {
                    let event = events.recv().await.unwrap();
                    if let Some(FrontendEvent::AgentTurnDone(done)) =
                        event.envelope().map(|event| &event.payload)
                    {
                        assert_eq!(done.request_id, id);
                        assert!(done.error.is_some());
                        break;
                    }
                }
            })
            .await
            .unwrap();
        });
        assert!(plane.cancels.lock().unwrap().is_empty());
    }

    #[test]
    fn claude_agent_descriptor_follows_branding_and_capability_rules() {
        let spec = ExternalCliSpec::claude_agent();
        assert_eq!(spec.id.as_str(), "claude_agent_cli");
        assert_eq!(spec.kind, PlaneKind::ClaudeAgentCli);
        assert_eq!(spec.display_name, "Claude Agent");
        assert!(!spec.display_name.contains("Claude Code"));

        let args = (spec.build_args)("line1\r\nline2 & %PATH% \"quoted\"");
        assert_eq!(
            args,
            vec![
                "-p",
                "--output-format",
                "stream-json",
                "--verbose",
                "--include-partial-messages",
            ]
        );
        assert!(!args
            .iter()
            .any(|a| a.contains("line1") || a.contains('\n') || a.contains('\r')));
        assert!(!args.iter().any(|a| a == "--bare"));

        let caps = ExternalCliSpec::capabilities();
        assert!(caps.streaming);
        assert!(caps.worktrees);
        assert!(!caps.approvals);
        assert!(!caps.checkpoints);
        assert!(!caps.vision);
    }

    #[test]
    fn claude_stream_parser_handles_deltas_tools_unknown_types_and_is_error_on_success() {
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hel"}}}"#
            ),
            vec![ClaudeStreamEvent::TextDelta("Hel".into())]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"thinking_delta","thinking":"..."}}}"#
            ),
            vec![ClaudeStreamEvent::Thinking]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"assistant","message":{"model":"claude-sonnet","content":[{"type":"tool_use","id":"call_1","name":"Read","input":{"path":"a.rs"}}]}}"#
            ),
            vec![
                ClaudeStreamEvent::Model("claude-sonnet".into()),
                ClaudeStreamEvent::ToolStarted {
                    call_id: "call_1".into(),
                    tool_name: "Read".into(),
                    args_json: r#"{"path":"a.rs"}"#.into(),
                }
            ]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"call_1","content":"ok","is_error":false}]}}"#
            ),
            vec![ClaudeStreamEvent::ToolFinished {
                call_id: "call_1".into(),
                summary: "ok".into(),
                is_err: false,
            }]
        );
        // Critical: `is_error: true` MUST surface as ResultError even with `subtype: "success"`.
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"result","subtype":"success","is_error":true,"result":"Not logged in. Please run /login"}"#
            ),
            vec![ClaudeStreamEvent::ResultError {
                message: "Not logged in. Please run /login".into(),
            }]
        );
        assert_eq!(
            parse_claude_stream_line(
                r#"{"type":"result","subtype":"success","is_error":false,"result":"Done","usage":{"input_tokens":10,"output_tokens":5},"total_cost_usd":0.01}"#
            ),
            vec![ClaudeStreamEvent::ResultOk {
                final_text: Some("Done".into()),
                tokens: 15,
                cost: 0.01,
            }]
        );
        // Unknown future event types and malformed lines are skipped cleanly.
        assert!(parse_claude_stream_line(r#"{"type":"future_event_v9","data":123}"#).is_empty());
        assert!(parse_claude_stream_line("not valid json {{{").is_empty());
    }

    #[test]
    fn claude_rate_limit_parser_prefers_unified_windows_and_persists_cache() {
        let pid = PlaneId::claude_agent_cli();
        // Claude CLI 2.1.x+ shape: `unifiedWindows` present, NO flat `utilization`.
        let unified_line = r#"{
            "type": "rate_limit_event",
            "rate_limit_info": {
                "status": "allowed",
                "unifiedWindows": {
                    "five_hour": { "utilization": 0.25, "resetsAt": 1766920800 },
                    "seven_day": { "utilization": 0.10, "resetsAt": 1767400000 }
                }
            }
        }"#;
        let events = parse_claude_stream_line(unified_line);
        assert_eq!(events.len(), 1);
        let ClaudeStreamEvent::RateLimit(snap) = &events[0] else {
            panic!("expected RateLimit event");
        };
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.note.as_deref(), Some("Updates on next turn"));
        assert_eq!(snap.groups[0].windows.len(), 2);
        assert_eq!(snap.groups[0].windows[0].kind, UsageWindowKind::FiveHour);
        assert!((snap.groups[0].windows[0].remaining_percent - 75.0).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].kind, UsageWindowKind::Weekly);
        assert!((snap.groups[0].windows[1].remaining_percent - 90.0).abs() < 0.01);

        // Legacy fallback when `unifiedWindows` is absent.
        let legacy_line = r#"{
            "type": "rate_limit_event",
            "rate_limit_info": {
                "rateLimitType": "five_hour",
                "utilization": 0.86,
                "resetsAt": 1766920800,
                "status": "allowed_warning"
            }
        }"#;
        let legacy_events = parse_claude_stream_line(legacy_line);
        assert_eq!(legacy_events.len(), 1);
        let ClaudeStreamEvent::RateLimit(legacy_snap) = &legacy_events[0] else {
            panic!("expected RateLimit event");
        };
        assert_eq!(legacy_snap.groups[0].windows.len(), 1);
        assert_eq!(
            legacy_snap.groups[0].windows[0].kind,
            UsageWindowKind::FiveHour
        );
        assert!((legacy_snap.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);

        // Cache persistence across fresh plane instances.
        let dir = tempfile::tempdir().unwrap();
        let cache = claude_usage_cache_path(dir.path());
        save_cached_usage(&cache, snap).unwrap();
        let fresh_plane = ExternalCliPlane::claude_agent();
        fresh_plane.configure_usage_cache_dir(dir.path());
        let loaded = fresh_plane.usage_snapshot();
        assert_eq!(loaded.plane_id, pid);
        assert_eq!(loaded.status, PlaneUsageStatus::Available);
        assert_eq!(loaded.groups[0].windows.len(), 2);
    }

    #[test]
    fn claude_permission_args_maps_all_modes() {
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::ReadOnly),
            &["--permission-mode", "plan"]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Review),
            &[] as &[&str]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Auto),
            &["--permission-mode", "acceptEdits"]
        );
        assert_eq!(
            claude_permission_args(skarn_protocol::AgentModeDto::Autopilot),
            &["--dangerously-skip-permissions"]
        );
    }

    #[test]
    fn sanitize_claude_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_claude_model_arg("claude-sonnet-4-6").as_deref(),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(
            sanitize_claude_model_arg("sonnet").as_deref(),
            Some("sonnet")
        );
        assert_eq!(sanitize_claude_model_arg("default"), None);
        assert_eq!(sanitize_claude_model_arg("--model"), None);
        assert_eq!(sanitize_claude_model_arg("openai/gpt-5.4"), None);
        assert_eq!(sanitize_claude_model_arg("meta/llama-3.3-70b"), None);
        assert_eq!(sanitize_claude_model_arg("claude sonnet"), None);
    }

    #[test]
    fn sanitize_and_forward_claude_effort_flag() {
        for level in ["low", "medium", "high", "xhigh", "max"] {
            let args = build_claude_turn_args(
                vec!["-p".to_owned()],
                skarn_protocol::AgentModeDto::Review,
                Some("sonnet"),
                Some(&level.to_ascii_uppercase()),
            );
            let idx = args
                .iter()
                .position(|a| a == "--effort")
                .expect("--effort flag present");
            assert_eq!(args.get(idx + 1).map(String::as_str), Some(level));
        }

        for invalid in [
            "",
            "none",
            "minimal",
            "ultra",
            "persistent",
            "--effort",
            "high;id",
        ] {
            assert_eq!(sanitize_claude_effort_arg(invalid), None);
            let args = build_claude_turn_args(
                vec!["-p".to_owned()],
                skarn_protocol::AgentModeDto::Review,
                Some("opus"),
                Some(invalid),
            );
            assert!(
                !args.iter().any(|a| a == "--effort"),
                "invalid effort {invalid:?} must be omitted"
            );
        }
    }
}
