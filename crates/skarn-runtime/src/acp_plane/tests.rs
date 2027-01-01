#[cfg(test)]
mod cases {
    use std::time::Duration;

    use serde_json::json;
    use skarn_protocol::{PlaneSlashCommand, PlaneUsageStatus, SubagentTerminalStatus};

    use super::super::protocol::sanitize_acp_model_arg;
    use super::super::session::{record_available_commands_update, select_acp_mode_id};
    use super::super::swarm::AcpSwarmTracker;
    use super::super::*;
    use crate::events::RuntimeEvent;

    #[test]
    fn acp_presets_and_auth_error_guidance_match_tos_invariants() {
        let agy = AcpPlaneSpec::antigravity();
        assert_eq!(agy.id.as_str(), "antigravity_acp");
        assert_eq!(agy.kind, PlaneKind::AntigravityAcp);
        assert_eq!(agy.candidates[0].0, "agy");
        assert_eq!(agy.candidates[0].1, vec!["acp"]);
        assert!(!agy.candidates[0].1.iter().any(|a| a == "-p"));
        assert_eq!(agy.candidates[1].0, "antigravity-acp");

        let auth_err = acp_error_dto(&agy, -32000, "Authentication required");
        assert!(auth_err.is_auth_error);
        assert!(!auth_err.retryable);
        assert!(auth_err.message.contains("agy acp --login"));
        assert!(auth_err.message.contains("agy auth login"));

        let gem = AcpPlaneSpec::gemini_cli();
        assert_eq!(gem.id.as_str(), "gemini_cli_acp");
        assert_eq!(gem.kind, PlaneKind::GeminiCliAcp);
        assert_eq!(gem.candidates[0].0, "gemini");
        assert_eq!(gem.candidates[0].1, vec!["--acp"]);

        let custom = AcpPlaneSpec::custom(
            PlaneId::new("my_local_acp").unwrap(),
            "My ACP",
            "my-acp-bin",
            vec!["--stdio".into()],
            "Run my-acp-bin login.",
        );
        assert_eq!(custom.kind, PlaneKind::CustomAcp);
    }

    #[test]
    fn acp_preferred_mode_ids_maps_review_auto_autopilot() {
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Review,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("ask")
        );
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Auto,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("auto")
        );
        assert!(
            select_acp_mode_id(
                PlaneKind::AntigravityAcp,
                skarn_protocol::AgentModeDto::Autopilot,
                &["ask".into(), "auto".into(), "turbo".into()]
            )
            .as_deref()
                == Some("turbo")
        );
    }

    #[test]
    fn acp_update_parser_and_permission_response_round_trip() {
        assert_eq!(
            parse_acp_session_update(&json!({
                "sessionId": "s1",
                "update": {
                    "sessionUpdate": "agent_message_chunk",
                    "content": { "type": "text", "text": "hello " }
                }
            })),
            AcpUpdateEvent::MessageChunk("hello ".into())
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "agent_thought_chunk", "content": { "text": "hmm" } }
            })),
            AcpUpdateEvent::ThoughtChunk
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": "tc1",
                    "title": "read_file",
                    "rawInput": { "path": "src/main.rs" }
                }
            })),
            AcpUpdateEvent::ToolCall {
                call_id: "tc1".into(),
                subagent_id: None,
                tool_name: "read_file".into(),
                args_json: r#"{"path":"src/main.rs"}"#.into(),
            }
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call_update",
                    "toolCallId": "tc1",
                    "status": "completed",
                    "rawOutput": "file contents"
                }
            })),
            AcpUpdateEvent::ToolCallUpdate {
                call_id: "tc1".into(),
                subagent_id: None,
                status: "completed".into(),
                summary: "file contents".into(),
            }
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "usage_update", "used": 0, "size": 1048576 }
            })),
            AcpUpdateEvent::Ignore
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "available_commands_update",
                    "availableCommands": [
                        { "name": "swarm", "description": "Run swarm" },
                        { "name": "/boost", "description": "Boost", "input": { "hint": "goal" } }
                    ]
                }
            })),
            AcpUpdateEvent::AvailableCommands(vec![
                PlaneSlashCommand {
                    name: "swarm".into(),
                    description: "Run swarm".into(),
                    input_hint: None,
                },
                PlaneSlashCommand {
                    name: "boost".into(),
                    description: "Boost".into(),
                    input_hint: Some("goal".into()),
                },
            ])
        );
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": { "sessionUpdate": "future_acp_update_v9" }
            })),
            AcpUpdateEvent::Ignore
        );

        let (_name, target, _input, options, subagent_id) = parse_acp_permission_request(&json!({
            "toolCall": { "toolCallId": "tc2", "title": "Run cargo test", "kind": "execute" },
            "options": [
                { "optionId": "allow-1", "name": "Allow once", "kind": "allow_once" },
                { "optionId": "allow-all", "name": "Always allow", "kind": "allow_always" },
                { "optionId": "deny-1", "name": "Reject", "kind": "reject_once" }
            ]
        }));
        assert!(subagent_id.is_none());
        assert_eq!(target, "Run cargo test");
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Approve),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow-1" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::ApproveAllThisTurn),
            json!({ "outcome": { "outcome": "selected", "optionId": "allow-all" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Deny),
            json!({ "outcome": { "outcome": "selected", "optionId": "deny-1" } })
        );
        assert_eq!(
            build_acp_permission_response(&options, DecisionDto::Stop),
            json!({ "outcome": { "outcome": "cancelled" } })
        );
    }

    #[test]
    fn antigravity_usage_parser_handles_multigroup_schemas_unsupported_and_malformed() {
        let pid = PlaneId::antigravity_acp();
        let multi = r#"{
            "status": "SUCCESS",
            "command": {
                "data": {
                    "credits": { "balance": 250 },
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "buckets": [
                                { "id": "b1", "window": "weekly", "used_percent": 15.0, "resets_at": "2026-12-31T09:00:00Z" },
                                { "id": "b2", "window": "five_hour", "remaining_percent": 82.5, "resets_at": 1766920800 }
                            ]
                        },
                        {
                            "name": "Partner Models",
                            "buckets": [
                                { "id": "b3", "window": "five_hour", "utilization": 0.4, "status": "ok" }
                            ]
                        }
                    ]
                }
            }
        }"#;
        let snap = parse_antigravity_usage_json(&pid, multi, 1_766_910_000);
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.credits_label.as_deref(), Some("250"));
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.groups[0].name.as_deref(), Some("Gemini Models"));
        // Sorted 5h before 7d regardless of wire order.
        assert_eq!(snap.groups[0].windows[0].label, "5h");
        assert!((snap.groups[0].windows[0].remaining_percent - 82.5).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].label, "7d");
        assert!((snap.groups[0].windows[1].remaining_percent - 85.0).abs() < 0.01);
        assert_eq!(snap.groups[1].name.as_deref(), Some("Partner Models"));
        assert!((snap.groups[1].windows[0].remaining_percent - 60.0).abs() < 0.01);

        // API-key / unsupported responses return Unsupported cleanly.
        let api_key_resp =
            r#"{"status":"ERROR","message":"Usage is not available for API key sessions"}"#;
        let unsupported = parse_antigravity_usage_json(&pid, api_key_resp, 10);
        assert_eq!(unsupported.status, PlaneUsageStatus::Unsupported);
        assert!(unsupported.groups.is_empty());

        // Auth required response maps to AuthRequired.
        let auth_resp = r#"{"status":"AUTH_REQUIRED","message":"Please sign in"}"#;
        assert_eq!(
            parse_antigravity_usage_json(&pid, auth_resp, 10).status,
            PlaneUsageStatus::AuthRequired
        );

        // Malformed or empty output never panics and returns Unsupported.
        assert_eq!(
            parse_antigravity_usage_json(&pid, "not json at all {{{", 10).status,
            PlaneUsageStatus::Unsupported
        );
        assert_eq!(
            parse_antigravity_usage_json(&pid, "   ", 10).status,
            PlaneUsageStatus::Unsupported
        );
    }

    #[test]
    fn sanitize_acp_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-4-hydrogen-high").as_deref(),
            Some("gemini-4-hydrogen-high")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-pro-orchestrator").as_deref(),
            Some("gemini-pro-orchestrator")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "claude-opus-5-5-xhigh").as_deref(),
            Some("claude-opus-5-5-xhigh")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gemini-2.5-pro").as_deref(),
            Some("gemini-2.5-pro")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "claude-sonnet-4-6").as_deref(),
            Some("claude-sonnet-4-6")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "nvidia/nemotron-4-340b"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "gpt-5.4"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::GeminiCliAcp, "gemini-2.5-flash").as_deref(),
            Some("gemini-2.5-flash")
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::GeminiCliAcp, "claude-sonnet-4-6"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "--bad"),
            None
        );
        assert_eq!(
            sanitize_acp_model_arg(PlaneKind::AntigravityAcp, "default"),
            None
        );
    }

    #[test]
    fn antigravity_acp_launch_injects_isolated_profile_args_and_env() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let spec = AcpPlaneSpec::antigravity();
        let base_args = vec!["acp".to_owned()];
        let (args, env) = resolve_acp_launch_args_and_env(&spec, Some(tmp.path()), &base_args);
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        assert_eq!(args[0], "acp");
        assert_eq!(args[1], "--gemini-dir");
        assert_eq!(args[2], skarn_fs::display_path(&profile.root));
        assert_eq!(args[3], "--app-data-dir");
        assert_eq!(args[4], crate::plane_discovery::AGY_ACP_APP_DATA_SUBDIR);
        assert!(env.contains(&(
            crate::plane_discovery::AGY_CLI_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::AGY_ACP_FORCE_FILE_TOKEN_STORAGE_ENV.to_owned(),
            "1".to_owned()
        )));
        assert!(env.contains(&(
            crate::plane_discovery::GEMINI_HOME_ENV.to_owned(),
            skarn_fs::display_path(&profile.gemini_home)
        )));

        // Non-Antigravity planes (Gemini CLI) keep original args/env untouched.
        let gemini_spec = AcpPlaneSpec::gemini_cli();
        let (g_args, g_env) =
            resolve_acp_launch_args_and_env(&gemini_spec, Some(tmp.path()), &["--acp".to_owned()]);
        assert_eq!(g_args, vec!["--acp".to_owned()]);
        assert!(g_env.is_empty());

        // Calling again with already-present --gemini-dir does not duplicate args.
        let (args2, _) = resolve_acp_launch_args_and_env(&spec, Some(tmp.path()), &args);
        assert_eq!(args2, args);
    }

    #[test]
    fn parse_antigravity_acp_meta_usage_handles_tier_only_quota_and_secret_scrubbing() {
        let pid = PlaneId::antigravity_acp();

        // Live agy v1.6.5 shape: tier metadata only, no quota percentages.
        let v165_session_new = json!({
            "sessionId": "session-test-1",
            "_meta": {
                "antigravity": {
                    "tier": {
                        "name": "Google AI Pro · Trial",
                        "id": "g1-pro-tier",
                        "upgradeUri": "https://example.invalid/upgrade"
                    }
                }
            }
        });
        let snap = parse_antigravity_acp_meta_usage(&pid, &v165_session_new, 1_766_910_000);
        assert_eq!(snap.status, PlaneUsageStatus::Unavailable);
        assert!(snap.groups.is_empty());
        assert_eq!(snap.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(snap.note.as_deref(), Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE));
        assert!(!snap
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        // Future agy shape exposing quota groups & credits inside _meta.antigravity.
        let with_quota = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "name": "Example Pro Tier" },
                    "usage": {
                        "credits": { "balance": 120 },
                        "groups": [
                            {
                                "name": "Gemini Models",
                                "buckets": [
                                    { "window": "five_hour", "remaining_percent": 68.0, "resets_at": 1766920800 }
                                ]
                            }
                        ]
                    }
                }
            }
        });
        let q_snap = parse_antigravity_acp_meta_usage(&pid, &with_quota, 1_766_910_100);
        assert_eq!(q_snap.status, PlaneUsageStatus::Available);
        assert_eq!(q_snap.plan_label.as_deref(), Some("Example Pro Tier"));
        assert_eq!(q_snap.credits_label.as_deref(), Some("120"));
        assert_eq!(q_snap.groups.len(), 1);
        assert_eq!(q_snap.groups[0].windows[0].label, "5h");
        assert!((q_snap.groups[0].windows[0].remaining_percent - 68.0).abs() < 0.01);
        assert_eq!(q_snap.note, None);

        // Secret-bearing tier name is scrubbed safely.
        let leaky = json!({
            "_meta": {
                "antigravity": {
                    "tier": { "name": "Bearer secret_token_value" }
                }
            }
        });
        let scrubbed = parse_antigravity_acp_meta_usage(&pid, &leaky, 1_766_910_200);
        assert_eq!(scrubbed.plan_label, None);
        assert_eq!(scrubbed.status, PlaneUsageStatus::Unavailable);
    }

    #[test]
    fn authenticated_antigravity_usage_snapshot_never_prompts_login() {
        let plane = AcpPlane::antigravity();
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Google AI Pro · Trial".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);

        // Before any probe, returns tier-aware Unavailable (never AuthRequired / --login).
        let initial = plane.usage_snapshot();
        assert_eq!(initial.status, PlaneUsageStatus::Unavailable);
        assert_eq!(initial.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert!(!initial
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        // Even if a stale AuthRequired snapshot was cached, guard overrides it.
        plane
            .shared
            .usage
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .last_snapshot = Some(PlaneUsageSnapshotDto {
            plane_id: PlaneId::antigravity_acp(),
            status: PlaneUsageStatus::AuthRequired,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: Some(1_766_910_000),
            note: Some("Run `agy acp --login` to view quota".to_owned()),
        });
        let guarded = plane.usage_snapshot();
        assert_eq!(guarded.status, PlaneUsageStatus::Unavailable);
        assert_eq!(guarded.plan_label.as_deref(), Some("Google AI Pro · Trial"));
        assert_eq!(
            guarded.note.as_deref(),
            Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE)
        );
        assert!(!guarded
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));
    }

    #[cfg(unix)]
    fn write_unix_script_acp(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, body).expect("write unix test script");
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).expect("chmod unix test script");
        path
    }

    #[cfg(windows)]
    fn write_windows_ps_shim_acp(dir: &Path, name: &str, ps_body: &str) -> PathBuf {
        let ps_path = dir.join(format!("{name}.ps1"));
        let cmd_path = dir.join(format!("{name}.cmd"));
        std::fs::write(&ps_path, ps_body).expect("write ps1 script");
        let cmd_body = format!(
            "@echo off\r\npowershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File \"{}\" %*\r\n",
            ps_path.display()
        );
        std::fs::write(&cmd_path, cmd_body).expect("write cmd shim");
        cmd_path
    }

    #[test]
    fn isolated_antigravity_refresh_usage_uses_acp_probe_instead_of_usage_cli() {
        let tmp = tempfile::tempdir().expect("tempdir");
        #[cfg(unix)]
        let exe = write_unix_script_acp(
            tmp.path(),
            "fake-agy-acp-usage",
            r#"#!/bin/sh
if [ "$1" = "usage" ]; then
  echo "Error: Please sign in to view account usage." >&2
  exit 1
fi
IFS= read -r _init || exit 2
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}'
IFS= read -r _new || exit 3
printf '%s\n' '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example AI Pro \u00b7 Trial"}}}}}'
IFS= read -r _close || true
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim_acp(
            tmp.path(),
            "fake-agy-acp-usage",
            r#"
if ($args.Count -gt 0 -and $args[0] -eq 'usage') {
  [Console]::Error.WriteLine('Error: Please sign in to view account usage.')
  exit 1
}
$null = [Console]::In.ReadLine()
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1}}')
[Console]::Out.Flush()
$newLine = [Console]::In.ReadLine()
if ([string]::IsNullOrEmpty($newLine)) { exit 3 }
[Console]::Out.WriteLine('{"jsonrpc":"2.0","id":2,"result":{"sessionId":"s1","models":{"availableModels":[{"modelId":"gemini-4-hydrogen-high","name":"Gemini Hydrogen (High)"}]},"_meta":{"antigravity":{"tier":{"name":"Example AI Pro \u00b7 Trial"}}}}}')
[Console]::Out.Flush()
$null = [Console]::In.ReadLine()
exit 0
"#,
        );

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        plane.set_discovery_cache(Arc::clone(&cache));
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();
        plane.refresh_usage(Arc::clone(&log), true, None);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got_snapshot = None;
        while std::time::Instant::now() < deadline {
            if let Ok(rt_event) = rx.try_recv() {
                if let Some(env) = rt_event.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        got_snapshot = Some(snapshot.clone());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let snap = got_snapshot.expect("expected PlaneUsageUpdated event");
        assert_eq!(snap.status, PlaneUsageStatus::Unavailable);
        assert_eq!(snap.plan_label.as_deref(), Some("Example AI Pro · Trial"));
        assert_eq!(snap.note.as_deref(), Some(ANTIGRAVITY_ISOLATED_USAGE_NOTE));
        assert!(!snap
            .note
            .as_deref()
            .unwrap_or("")
            .contains("agy acp --login"));

        let cached_entry = cache.get(&PlaneId::antigravity_acp()).expect("cache entry");
        assert_eq!(cached_entry.auth_state, PlaneAuthState::Authenticated);
        assert_eq!(
            cached_entry.account_label.as_deref(),
            Some("Example AI Pro · Trial")
        );
        assert_eq!(cached_entry.models.len(), 1);
    }

    #[test]
    fn parse_antigravity_usage_json_parses_real_sanitized_remaining_fraction_schema() {
        let pid = PlaneId::antigravity_acp();
        let fixture = r#"{
            "conversation_id": "",
            "status": "SUCCESS",
            "response": "Gemini Models\tWeekly Limit Remaining\t33%\t2027-01-04T15:28:50Z\nGemini Models\tFive Hour Limit Remaining\t0%\t2026-12-29T22:15:17Z\n",
            "duration_seconds": 0,
            "num_turns": 0,
            "usage": {
                "input_tokens": 0,
                "output_tokens": 0,
                "thinking_tokens": 0,
                "cache_read_tokens": 0,
                "total_tokens": 0
            },
            "command": {
                "name": "usage",
                "data": {
                    "description": "Within each group, models share a weekly limit and a 5-hour limit.",
                    "groups": [
                        {
                            "name": "Gemini Models",
                            "description": "Models within this group: Gemini Helium, Gemini Hydrogen",
                            "buckets": [
                                {
                                    "id": "gemini-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.3344425559043884,
                                    "reset_time": "2027-01-04T15:28:50Z"
                                },
                                {
                                    "id": "gemini-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0,
                                    "reset_time": "2026-12-29T22:15:17Z"
                                }
                            ]
                        },
                        {
                            "name": "Claude / GPT Models",
                            "description": "Models within this group: Claude, GPT",
                            "buckets": [
                                {
                                    "id": "claude-weekly",
                                    "name": "Weekly Limit Remaining",
                                    "window": "weekly",
                                    "remaining_fraction": 0.72,
                                    "reset_time": "2027-01-04T15:28:50Z"
                                },
                                {
                                    "id": "claude-5h",
                                    "name": "Five Hour Limit Remaining",
                                    "window": "5h",
                                    "remaining_fraction": 0.5,
                                    "reset_time": "2026-12-29T22:15:17Z"
                                }
                            ]
                        }
                    ]
                }
            }
        }"#;

        let snap = parse_antigravity_usage_json(&pid, fixture, 1_798_582_200);
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.groups.len(), 2);
        assert_eq!(snap.note, None);

        let gemini = &snap.groups[0];
        assert_eq!(gemini.name.as_deref(), Some("Gemini Models"));
        assert_eq!(gemini.windows.len(), 2);
        assert_eq!(gemini.windows[0].label, "5h");
        assert!((gemini.windows[0].remaining_percent - 0.0).abs() < 0.01);
        assert_eq!(gemini.windows[0].resets_at_epoch_secs, Some(1_798_582_517));
        assert_eq!(gemini.windows[1].label, "7d");
        assert!((gemini.windows[1].remaining_percent - 33.444).abs() < 0.05);
        assert_eq!(gemini.windows[1].resets_at_epoch_secs, Some(1_799_076_530));

        let other = &snap.groups[1];
        assert_eq!(other.name.as_deref(), Some("Claude / GPT Models"));
        assert_eq!(other.windows.len(), 2);
        assert_eq!(other.windows[0].label, "5h");
        assert!((other.windows[0].remaining_percent - 50.0).abs() < 0.01);
        assert_eq!(other.windows[1].label, "7d");
        assert!((other.windows[1].remaining_percent - 72.0).abs() < 0.01);
    }

    #[test]
    fn isolated_antigravity_usage_home_probe_runs_usage_cli_and_preserves_plan_label() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        crate::plane_discovery::ensure_antigravity_profile_dirs(&profile).unwrap();
        std::fs::write(
            crate::plane_discovery::antigravity_source_token_path(&profile),
            b"opaque-test-fixture",
        )
        .unwrap();

        #[cfg(unix)]
        let exe = write_unix_script_acp(
            tmp.path(),
            "fake-agy-usage-home",
            r#"#!/bin/sh
if [ "$1" != "usage" ] || [ "$2" != "--json" ]; then
  echo "unexpected args" >&2
  exit 2
fi
if [ "$AGY_CLI_FORCE_FILE_TOKEN_STORAGE" != "1" ] || [ "$AGY_ACP_FORCE_FILE_TOKEN_STORAGE" != "1" ] || [ "$AGY_CLI_DISABLE_AUTO_UPDATE" != "true" ]; then
  echo "missing env" >&2
  exit 3
fi
if [ ! -f "$HOME/.gemini/antigravity-cli/antigravity-oauth-token" ]; then
  echo "missing synced token" >&2
  exit 4
fi
printf '%s\n' '{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.4,"reset_time":"2027-01-04T15:28:50Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}]}]}}}'
exit 0
"#,
        );
        #[cfg(windows)]
        let exe = write_windows_ps_shim_acp(
            tmp.path(),
            "fake-agy-usage-home",
            r#"
if ($args.Count -lt 2 -or $args[0] -ne 'usage' -or $args[1] -ne '--json') {
  [Console]::Error.WriteLine('unexpected args')
  exit 2
}
if ($env:AGY_CLI_FORCE_FILE_TOKEN_STORAGE -ne '1' -or $env:AGY_ACP_FORCE_FILE_TOKEN_STORAGE -ne '1' -or $env:AGY_CLI_DISABLE_AUTO_UPDATE -ne 'true') {
  [Console]::Error.WriteLine('missing env')
  exit 3
}
$tok = Join-Path $env:USERPROFILE '.gemini\antigravity-cli\antigravity-oauth-token'
if (-not (Test-Path -LiteralPath $tok)) {
  [Console]::Error.WriteLine('missing synced token')
  exit 4
}
[Console]::Out.WriteLine('{"status":"SUCCESS","command":{"name":"usage","data":{"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-weekly","window":"weekly","remaining_fraction":0.4,"reset_time":"2027-01-04T15:28:50Z"},{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}]}]}}}')
exit 0
"#,
        );

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Example AI Pro · Trial".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();
        plane.refresh_usage(Arc::clone(&log), false, None);

        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got_snapshot = None;
        while std::time::Instant::now() < deadline {
            if let Ok(rt_event) = rx.try_recv() {
                if let Some(env) = rt_event.envelope() {
                    if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                        got_snapshot = Some(snapshot.clone());
                        break;
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let snap = got_snapshot.expect("expected PlaneUsageUpdated event");
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.plan_label.as_deref(), Some("Example AI Pro · Trial"));
        assert_eq!(snap.groups.len(), 1);
        assert_eq!(snap.groups[0].windows[0].label, "5h");
        assert!((snap.groups[0].windows[0].remaining_percent - 80.0).abs() < 0.01);
        assert_eq!(snap.groups[0].windows[1].label, "7d");
        assert!((snap.groups[0].windows[1].remaining_percent - 40.0).abs() < 0.01);
        assert!(
            AGY_USAGE_PROBE_TIMEOUT >= Duration::from_secs(15),
            "agy usage --json cold calls need >5s headroom"
        );
    }

    #[test]
    fn record_available_commands_update_retains_non_empty_and_notifies_listener() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let tmp = tempfile::tempdir().expect("tempdir");
        let fake_exe = tmp.path().join("fake-agy");
        std::fs::write(&fake_exe, b"").expect("write dummy executable");
        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((fake_exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = Arc::clone(&calls);
        cache.set_change_listener(Arc::new(move |pid| {
            assert_eq!(pid.as_str(), "antigravity_acp");
            calls_cb.fetch_add(1, Ordering::Relaxed);
        }));
        plane.set_discovery_cache(Arc::clone(&cache));

        let cmds = vec![PlaneSlashCommand {
            name: "swarm".into(),
            description: "Run swarm".into(),
            input_hint: None,
        }];
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), cmds.clone());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(plane.descriptor().slash_commands, cmds);

        // Identical list does not double-notify.
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), cmds.clone());
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Empty update retains previously cached non-empty commands.
        record_available_commands_update(&plane.shared, &PlaneId::antigravity_acp(), Vec::new());
        assert_eq!(plane.descriptor().slash_commands, cmds);
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn acp_plane_usage_refresh_deduplicates_in_flight_and_respects_cooldown() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = crate::plane_discovery::antigravity_profile_paths(tmp.path());
        crate::plane_discovery::ensure_antigravity_profile_dirs(&profile).unwrap();
        std::fs::write(
            crate::plane_discovery::antigravity_source_token_path(&profile),
            b"opaque-dedup-fixture",
        )
        .unwrap();
        let counter_path = tmp.path().join("probe-count.txt");
        let counter_str = skarn_fs::display_path(&counter_path);

        #[cfg(unix)]
        let exe = {
            let escaped = counter_str.replace('\'', "'\\''");
            write_unix_script_acp(
                tmp.path(),
                "fake-agy-usage-dedup",
                &format!(
                    r#"#!/bin/sh
printf '1\n' >> '{escaped}'
sleep 0.25
printf '%s\n' '{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}}]}}]}}}}}}'
exit 0
"#
                ),
            )
        };
        #[cfg(windows)]
        let exe = {
            let escaped = counter_str.replace('\'', "''");
            write_windows_ps_shim_acp(
                tmp.path(),
                "fake-agy-usage-dedup",
                &format!(
                    r#"
Add-Content -LiteralPath '{escaped}' -Value '1'
Start-Sleep -Milliseconds 250
[Console]::Out.WriteLine('{{"status":"SUCCESS","command":{{"name":"usage","data":{{"groups":[{{"name":"Gemini Models","buckets":[{{"id":"gemini-5h","window":"5h","remaining_fraction":0.8,"reset_time":"2026-12-29T22:15:17Z"}}]}}]}}}}}}')
exit 0
"#
                ),
            )
        };

        let mut spec = AcpPlaneSpec::antigravity();
        spec.fixed_executable = Some((exe, vec!["acp".to_owned()]));
        let plane = AcpPlane::new(spec);
        let cache = Arc::new(crate::plane_discovery::PlaneDiscoveryCache::new());
        cache.replace(
            &PlaneId::antigravity_acp(),
            PlaneAuthState::Authenticated,
            Some("Example Plan".to_owned()),
            Vec::new(),
            None,
        );
        plane.set_discovery_cache(cache);
        plane.configure_usage_cache_dir(tmp.path());

        let core =
            skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).expect("valid core id");
        let log = Arc::new(crate::state::EventLog::new(core));
        let mut rx = log.subscribe();

        let wait_for_usage =
            |rx: &mut tokio::sync::broadcast::Receiver<crate::events::RuntimeEvent>| {
                let deadline = std::time::Instant::now() + Duration::from_secs(10);
                while std::time::Instant::now() < deadline {
                    if let Ok(rt_event) = rx.try_recv() {
                        if let Some(env) = rt_event.envelope() {
                            if let FrontendEvent::PlaneUsageUpdated { snapshot } = &env.payload {
                                return snapshot.clone();
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                panic!("timed out waiting for PlaneUsageUpdated");
            };

        // Two concurrent non-forced refreshes coalesce into a single probe subprocess.
        plane.refresh_usage(Arc::clone(&log), false, None);
        plane.refresh_usage(Arc::clone(&log), false, None);
        let first = wait_for_usage(&mut rx);
        assert_eq!(first.status, PlaneUsageStatus::Available);
        // Let any duplicate task (if dedup were broken) finish writing to the counter file.
        std::thread::sleep(Duration::from_millis(350));
        let count_lines = |p: &std::path::Path| -> usize {
            std::fs::read_to_string(p)
                .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count())
                .unwrap_or(0)
        };
        assert_eq!(
            count_lines(&counter_path),
            1,
            "concurrent refreshes must coalesce into one subprocess"
        );

        // Immediate non-forced refresh within USAGE_CACHE_TTL serves cache with zero new spawn.
        plane.refresh_usage(Arc::clone(&log), false, None);
        let cached = wait_for_usage(&mut rx);
        assert_eq!(cached.status, PlaneUsageStatus::Available);
        assert_eq!(
            count_lines(&counter_path),
            1,
            "non-forced refresh within cooldown must reuse cached snapshot"
        );

        // Explicit forced refresh bypasses cooldown and spawns a second subprocess.
        plane.refresh_usage(Arc::clone(&log), true, None);
        let forced = wait_for_usage(&mut rx);
        assert_eq!(forced.status, PlaneUsageStatus::Available);
        assert_eq!(
            count_lines(&counter_path),
            2,
            "forced refresh must bypass cooldown"
        );
    }

    #[test]
    fn split_worker_tool_call_id_and_swarm_tool_detection_handle_edge_cases() {
        let worker_uuid = "f47ac10b-58cc-4372-a567-0e02b2c3d479";
        assert_eq!(
            split_worker_tool_call_id(&format!("{worker_uuid}:call-42")),
            (Some(worker_uuid.to_owned()), "call-42".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("worker-alpha-1:read_file"),
            (Some("worker-alpha-1".to_owned()), "read_file".to_owned())
        );
        // Ordinary / namespaced IDs remain coordinator calls.
        assert_eq!(
            split_worker_tool_call_id("call_12345"),
            (None, "call_12345".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("mcp:read_file"),
            (None, "mcp:read_file".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("tool:abc"),
            (None, "tool:abc".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id("http://example.com"),
            (None, "http://example.com".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id(":call-1"),
            (None, ":call-1".to_owned())
        );
        assert_eq!(
            split_worker_tool_call_id(&format!("{worker_uuid}:")),
            (None, format!("{worker_uuid}:"))
        );

        // Swarm coordination tool names (optionally namespaced).
        assert!(is_swarm_coordination_tool("swarm"));
        assert!(is_swarm_coordination_tool("default_api:swarm"));
        assert!(is_swarm_coordination_tool("acp.read_board"));
        assert!(is_swarm_coordination_tool("post_message"));
        assert!(is_swarm_coordination_tool("swarm_wait"));
        assert!(!is_swarm_coordination_tool("read_file"));
        assert!(!is_swarm_coordination_tool("edit_file"));

        // ACP update & permission parsing preserve full call_id and populate subagent_id.
        assert_eq!(
            parse_acp_session_update(&json!({
                "update": {
                    "sessionUpdate": "tool_call",
                    "toolCallId": format!("{worker_uuid}:tc-9"),
                    "title": "read_file",
                    "rawInput": { "path": "Cargo.toml" }
                }
            })),
            AcpUpdateEvent::ToolCall {
                call_id: format!("{worker_uuid}:tc-9"),
                subagent_id: Some(worker_uuid.to_owned()),
                tool_name: "read_file".into(),
                args_json: r#"{"path":"Cargo.toml"}"#.into(),
            }
        );
        let (_, _, _, _, perm_worker) = parse_acp_permission_request(&json!({
            "toolCall": {
                "toolCallId": format!("{worker_uuid}:perm-1"),
                "title": "Run tests",
                "kind": "execute"
            },
            "options": [
                { "optionId": "allow-1", "name": "Allow", "kind": "allow_once" }
            ]
        }));
        assert_eq!(perm_worker.as_deref(), Some(worker_uuid));
    }

    #[test]
    fn acp_swarm_plan_cache_enriches_workers_and_tolerates_partial_or_malformed_json() {
        assert!(parse_acp_swarm_plan("").is_none());
        assert!(parse_acp_swarm_plan("{not json").is_none());
        assert!(parse_acp_swarm_plan("{}").is_none());

        let partial = parse_acp_swarm_plan(r#"{"goal":{"title":"Audit runtime"}}"#)
            .expect("partial goal-only plan should parse");
        assert_eq!(
            partial.goal.as_ref().and_then(|g| g.title.as_deref()),
            Some("Audit runtime")
        );
        assert!(partial.threads.is_empty());

        let tmp = tempfile::tempdir().expect("tempdir");
        let acp_sid = "sess-swarm-01";
        let plan_path = acp_swarm_plan_path(tmp.path(), acp_sid).expect("valid plan path");
        assert!(acp_swarm_plan_path(tmp.path(), "../escape").is_none());
        assert!(acp_swarm_plan_path(tmp.path(), "a/b").is_none());

        let mut cache = AcpSwarmPlanCache::default();
        // Absent file returns None cleanly without error.
        let (absent, changed) = cache.load_if_changed(&plan_path);
        assert!(absent.is_none());
        assert!(!changed);

        std::fs::create_dir_all(plan_path.parent().expect("parent")).expect("mkdir");
        let worker_id = "11111111-2222-3333-4444-555555555555";
        std::fs::write(
            &plan_path,
            json!({
                "goal": { "title": "Ship Tracks 2.2 and 3.2", "line": "Parallel workers" },
                "tasks": { "researcher": "Inspect ACP wire framing" },
                "threads": [{
                    "id": worker_id,
                    "title": "ACP Researcher",
                    "goal": "Map worker tool IDs",
                    "tasks": ["Check tool_call", "Check permissions"]
                }]
            })
            .to_string(),
        )
        .expect("write plan.json");

        let (loaded, did_change) = cache.load_if_changed(&plan_path);
        assert!(did_change);
        let plan = loaded.expect("plan loaded");
        assert_eq!(
            plan.goal.as_ref().and_then(|g| g.title.as_deref()),
            Some("Ship Tracks 2.2 and 3.2")
        );
        assert_eq!(plan.threads.len(), 1);
        assert_eq!(plan.threads[0].tasks.len(), 2);

        // Unchanged file hits mtime+size cache.
        let (_, changed_again) = cache.load_if_changed(&plan_path);
        assert!(!changed_again);
    }

    #[test]
    fn acp_swarm_tracker_lifecycle_settles_workers_cleanly_on_turn_end() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let acp_sid = "sess-lifecycle-01";
        let worker_id = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let plan_path = acp_swarm_plan_path(tmp.path(), acp_sid).expect("plan path");
        std::fs::create_dir_all(plan_path.parent().expect("parent")).expect("mkdir");
        std::fs::write(
            &plan_path,
            json!({
                "goal": { "title": "Refactor Overview" },
                "threads": [{
                    "id": worker_id,
                    "title": "UI Worker",
                    "tasks": ["Move Overview card", "Run tests"]
                }]
            })
            .to_string(),
        )
        .expect("write plan");

        let log = crate::state::EventLog::new(
            skarn_protocol::CoreInstanceId::new("core-test-swarm").expect("core id"),
        );
        let mut rx = log.subscribe();
        let parent = SessionId::new("sess-parent-1").expect("session id");
        let mut tracker = AcpSwarmTracker::new(
            parent.clone(),
            Some(tmp.path().to_path_buf()),
            acp_sid.into(),
        );

        tracker.on_tool_call(
            &log,
            worker_id,
            &format!("{worker_id}:c1"),
            "read_file",
            r#"{"path":"src/main.rs"}"#,
        );
        tracker.on_tool_call_update(
            &log,
            worker_id,
            &format!("{worker_id}:c1"),
            "completed",
            "Read 120 lines",
        );
        tracker.on_permission_requested(&log, worker_id, "bash");
        tracker.on_permission_resolved(&log, worker_id);
        tracker.settle_all(&log, SubagentTerminalStatus::Completed, "Done");

        let mut saw_plan = false;
        let mut saw_started = false;
        let mut saw_waiting = false;
        let mut saw_finished = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                RuntimeEvent::SwarmPlanUpdated { goal_title, .. } => {
                    assert_eq!(goal_title.as_deref(), Some("Refactor Overview"));
                    saw_plan = true;
                }
                RuntimeEvent::SubagentStarted { id, mission, .. } => {
                    assert_eq!(id, worker_id);
                    assert_eq!(mission, "UI Worker");
                    saw_started = true;
                }
                RuntimeEvent::SubagentProgress { summary_line, .. } => {
                    if summary_line.as_deref() == Some("Waiting approval") {
                        saw_waiting = true;
                    }
                }
                RuntimeEvent::SubagentFinished {
                    id,
                    status,
                    steps_used,
                    ..
                } => {
                    assert_eq!(id, worker_id);
                    assert_eq!(status, SubagentTerminalStatus::Completed);
                    assert_eq!(steps_used, 1);
                    saw_finished = true;
                }
                _ => {}
            }
        }
        assert!(saw_plan, "expected SwarmPlanUpdated");
        assert!(saw_started, "expected SubagentStarted");
        assert!(saw_waiting, "expected Waiting approval progress");
        assert!(saw_finished, "expected SubagentFinished");
    }
}
