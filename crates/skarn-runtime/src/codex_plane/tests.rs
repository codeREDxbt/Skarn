#[cfg(test)]
mod cases {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use serde_json::{json, Value};
    use skarn_protocol::{DecisionDto, PlaneId, PlaneKind, PlaneUsageStatus, SessionId};

    use super::super::protocol::{
        build_codex_turn_start_params, sanitize_codex_model_arg, separator_between_codex_messages,
    };
    use super::super::usage::take_idle_codex_session;
    use super::super::*;

    #[test]
    fn usage_refresh_takes_idle_session_without_deadlocking() {
        let id = SessionId::new("sess-idle").unwrap();
        let sessions = Mutex::new(BTreeMap::from([(id.clone(), ())]));
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let entry = take_idle_codex_session(&sessions);
            tx.send((entry, sessions.into_inner().unwrap())).unwrap();
        });

        let (entry, remaining) = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("idle session removal did not complete");
        worker.join().unwrap();
        assert_eq!(entry, Some((id, ())));
        assert!(remaining.is_empty());
    }

    #[test]
    fn codex_spec_and_notification_parser_handle_lifecycle_events() {
        let spec = CodexAppServerSpec::codex();
        assert_eq!(spec.id.as_str(), "codex_app_server");
        assert_eq!(spec.kind, PlaneKind::CodexAppServer);
        assert_eq!(spec.base_args, vec!["app-server"]);
        let caps = CodexAppServerSpec::capabilities();
        assert!(caps.streaming && caps.worktrees && caps.approvals);
        assert!(!caps.checkpoints && !caps.vision);

        assert_eq!(
            parse_codex_notification(
                "item/agentMessage/delta",
                &json!({"itemId": "m1", "delta": "hi"})
            ),
            CodexEvent::AgentDelta {
                item_id: Some("m1".into()),
                text: "hi".into(),
            }
        );
        assert_eq!(
            parse_codex_notification(
                "item/started",
                &json!({"item": {"id": "c1", "type": "commandExecution", "command": "cargo test"}})
            ),
            CodexEvent::ToolStarted {
                call_id: "c1".into(),
                tool_name: "codex.command".into(),
                args_json: r#"{"command":"cargo test"}"#.into(),
            }
        );
        assert_eq!(
            parse_codex_notification(
                "item/completed",
                &json!({"item": {"id": "c1", "type": "commandExecution", "status": "completed", "exitCode": 0, "aggregatedOutput": "ok"}})
            ),
            CodexEvent::ToolCompleted {
                call_id: "c1".into(),
                summary: "ok".into(),
                is_err: false,
            }
        );
        assert_eq!(
            parse_codex_notification(
                "turn/completed",
                &json!({"turn": {"id": "t1", "status": "interrupted"}})
            ),
            CodexEvent::TurnCompleted {
                status: "interrupted".into(),
                error_message: None,
            }
        );
        assert_eq!(
            parse_codex_notification("item/futureEvent/v2", &json!({})),
            CodexEvent::Ignore
        );

        let approval = parse_codex_approval_request(
            "item/commandExecution/requestApproval",
            &json!({"command": "git status", "reason": "Inspect repo"}),
        )
        .unwrap();
        assert_eq!(approval.0, "codex.command");
        assert_eq!(approval.1, "git status");
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Approve),
            json!({"decision": "accept"})
        );
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Deny),
            json!({"decision": "decline"})
        );
        assert_eq!(
            codex_approval_decision_payload(DecisionDto::Stop),
            json!({"decision": "cancel"})
        );
    }

    #[test]
    fn codex_rate_limits_parser_classifies_by_duration_and_handles_weekly_only() {
        let pid = PlaneId::codex_app_server();
        // Both 5h (300m) and 7d (10080m), deliberately putting weekly in `primary`!
        let swapped = json!({
            "rateLimits": {
                "primary": { "windowDurationMins": 10080, "usedPercent": 9.0, "resetsAt": 1767400000 },
                "secondary": { "windowDurationMins": 300, "usedPercent": 18.0, "resetsAt": 1766920800 },
                "credits": { "balance": "120.5" },
                "planType": "pro"
            }
        });
        let snap = parse_codex_rate_limits(&pid, &swapped, 1_766_910_000).unwrap();
        assert_eq!(snap.status, PlaneUsageStatus::Available);
        assert_eq!(snap.plan_label.as_deref(), Some("pro"));
        assert_eq!(snap.credits_label.as_deref(), Some("120.5"));
        assert_eq!(snap.groups.len(), 1);
        let windows = &snap.groups[0].windows;
        assert_eq!(windows.len(), 2);
        // Sorted 5h first, weekly second, strictly classified by windowDurationMins.
        assert_eq!(windows[0].kind, skarn_protocol::UsageWindowKind::FiveHour);
        assert_eq!(windows[0].label, "5h");
        assert!((windows[0].remaining_percent - 82.0).abs() < 0.01);
        assert_eq!(windows[1].kind, skarn_protocol::UsageWindowKind::Weekly);
        assert_eq!(windows[1].label, "7d");
        assert!((windows[1].remaining_percent - 91.0).abs() < 0.01);

        // Weekly-only ChatGPT Plus shape (`primary` is 10080m, `secondary` is null).
        let weekly_only = json!({
            "rateLimits": {
                "primary": { "windowDurationMins": 10080, "usedPercent": 86.0, "resetsAt": 1767400000 },
                "secondary": null,
                "credits": { "unlimited": true },
                "planType": "plus"
            }
        });
        let snap2 = parse_codex_rate_limits(&pid, &weekly_only, 1_766_910_000).unwrap();
        assert_eq!(snap2.groups[0].windows.len(), 1);
        assert_eq!(
            snap2.groups[0].windows[0].kind,
            skarn_protocol::UsageWindowKind::Weekly
        );
        assert!((snap2.groups[0].windows[0].remaining_percent - 14.0).abs() < 0.01);
        assert_eq!(snap2.credits_label.as_deref(), Some("Unlimited"));

        // Over-100% usedPercent clamps remaining to 0.0.
        let clamped = json!({
            "primary": { "windowDurationMins": 300, "usedPercent": 125.0 }
        });
        let snap3 = parse_codex_rate_limits(&pid, &clamped, 10).unwrap();
        assert_eq!(snap3.groups[0].windows[0].remaining_percent, 0.0);

        // Notification parser wraps `account/rateLimits/updated`.
        assert!(matches!(
            parse_codex_notification("account/rateLimits/updated", &weekly_only),
            CodexEvent::RateLimitsUpdated(_)
        ));
    }

    #[test]
    fn codex_permission_params_maps_review_auto_autopilot() {
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::ReadOnly),
            ("on-request", "read-only")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Review),
            ("on-request", "workspace-write")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Auto),
            ("on-request", "workspace-write")
        );
        assert_eq!(
            codex_permission_params(skarn_protocol::AgentModeDto::Autopilot),
            ("never", "danger-full-access")
        );
    }

    #[test]
    fn sanitize_codex_model_arg_blocks_invalid_and_cross_plane_ids() {
        assert_eq!(
            sanitize_codex_model_arg("gpt-5.4").as_deref(),
            Some("gpt-5.4")
        );
        assert_eq!(
            sanitize_codex_model_arg("o3-mini").as_deref(),
            Some("o3-mini")
        );
        assert_eq!(
            sanitize_codex_model_arg("openai/gpt-5.4-mini").as_deref(),
            Some("openai/gpt-5.4-mini")
        );
        assert_eq!(sanitize_codex_model_arg("default"), None);
        assert_eq!(sanitize_codex_model_arg("--model"), None);
        assert_eq!(sanitize_codex_model_arg("claude-sonnet-4-6"), None);
        assert_eq!(sanitize_codex_model_arg("nvidia/nemotron-4-340b"), None);
    }

    #[test]
    fn codex_turn_start_params_forwards_sanitized_effort() {
        for effort in [
            "low",
            "medium",
            "high",
            "xhigh",
            "max",
            "ultra",
            "persistent",
        ] {
            let params = build_codex_turn_start_params(
                "thread-1",
                "hi",
                "on-request",
                Some("gpt-6.3-astra"),
                Some(effort),
            );
            assert_eq!(
                params.get("model").and_then(Value::as_str),
                Some("gpt-6.3-astra")
            );
            assert_eq!(params.get("effort").and_then(Value::as_str), Some(effort));
        }

        for invalid in ["", "   ", "--effort", "high depth", "high\nfoo"] {
            let params = build_codex_turn_start_params(
                "thread-1",
                "hi",
                "on-request",
                Some("gpt-6.3-astra"),
                Some(invalid),
            );
            assert!(
                params.get("effort").is_none(),
                "invalid Codex effort {invalid:?} must be omitted"
            );
        }

        let params_none = build_codex_turn_start_params(
            "thread-1",
            "hi",
            "on-request",
            Some("gpt-6.3-astra"),
            None,
        );
        assert!(params_none.get("effort").is_none());
    }

    #[test]
    fn separator_between_codex_messages_inserts_paragraph_breaks_across_items() {
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.", "I found seven.", true),
            "\n\n"
        );
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.\n", "I found seven.", true),
            "\n"
        );
        assert_eq!(
            separator_between_codex_messages(
                "verify the updated PDFs.\n\n",
                "I found seven.",
                true
            ),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("verify the updated PDFs.", "\nI found seven.", true),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("", "First message.", true),
            ""
        );
        assert_eq!(
            separator_between_codex_messages("Streaming", " chunk", false),
            ""
        );
    }
}
