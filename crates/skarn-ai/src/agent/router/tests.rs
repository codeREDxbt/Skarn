#[cfg(test)]
mod cases {
    // -----------------------------------------------------------------------------
    // Tests — routing and the approval split
    // -----------------------------------------------------------------------------

    use std::path::Path;

    use serde_json::Value;

    use super::super::super::tools::fs;
    use super::super::super::tools::testutil::{temp_root, touch};
    use super::super::super::{plan, ApprovalCard};
    use super::super::manifest::{
        WORKFLOW_COMMAND_MAX_BYTES, WORKFLOW_CONFIRMED, WORKFLOW_DEFAULT_MAX_COST_USD,
        WORKFLOW_MAX_COMMANDS, WORKFLOW_SCRIPT_MAX_BYTES,
    };
    use super::super::*;
    use crate::chat_types::ToolCall;

    fn call(name: &str, arguments: &str) -> ToolCall {
        ToolCall {
            id: "call_1".to_owned(),
            name: name.to_owned(),
            arguments: arguments.to_owned(),
        }
    }

    fn ctx(root: &Path) -> ToolContext {
        ToolContext::new(root, AgentToolSettings::default())
    }

    #[test]
    fn manifest_is_section_17_1s_ten_tools_plus_manifest_v2_and_9e_wait() {
        let manifest = tool_manifest();
        let names: Vec<&str> = manifest.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "read_file",
                "list_dir",
                "fuzzy_find",
                "search_files",
                "write_file",
                "edit_file",
                "delete_file",
                "bash",
                "web_search",
                "web_fetch",
                // §18.4: manifest v2 is additive — the ten §17.1 tools and
                // exactly one new entry.
                "run_workflow",
                // Phase 9b: manifest v3 adds plan mode and real todos.
                "enter_plan_mode",
                "exit_plan_mode",
                "todo_read",
                "todo_write",
                // Phase 9e: the background completion wait.
                "wait",
                // §19.3/§19.4: subagent spawning, steering and escalation.
                "spawn_subagent",
                "send_message",
                "ask_user_question",
                "manage_todo",
            ],
            "§17.1's closed set plus manifest v2/v3's additive tools"
        );
        for spec in &manifest {
            assert!(
                !spec.description.is_empty(),
                "{} needs a description",
                spec.name
            );
            assert!(
                spec.parameters.get("type").and_then(Value::as_str) == Some("object"),
                "{}: parameters must be a JSON-Schema object",
                spec.name
            );
            assert!(
                spec.parameters
                    .get("properties")
                    .is_some_and(|p| p.as_object().is_some()),
                "{}: parameters must carry properties",
                spec.name
            );
            assert!(
                spec.parameters
                    .get("required")
                    .is_some_and(|r| r.as_array().is_some()),
                "{}: parameters must list required",
                spec.name
            );
        }
    }

    #[test]
    fn manifest_v2_run_workflow_describes_the_facade_and_confirmation() {
        let spec = tool_manifest()
            .into_iter()
            .find(|spec| spec.name == "run_workflow")
            .expect("§18.4: run_workflow is manifest v2");

        let description = spec.description.to_lowercase();
        for needle in ["facade", "confirm", "script", "command", "cost"] {
            assert!(
                description.contains(needle),
                "the description must tell the model about `{needle}`: {}",
                spec.description
            );
        }
        for facade in [
            "agent(",
            "phase(",
            "world.run",
            "files.",
            "git.",
            "report(",
            "artifact.",
            "log(",
        ] {
            assert!(
                spec.description.contains(facade),
                "the fixed facade member `{facade}` must be named: {}",
                spec.description
            );
        }
        for absent in ["fetch", "fs", "process"] {
            assert!(
                description.contains(absent),
                "the description must warn that `{absent}` is absent"
            );
        }

        let properties = spec.parameters["properties"]
            .as_object()
            .expect("run_workflow parameters are an object");
        let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["commands", "max_cost_usd", "name", "script"]);
        assert_eq!(properties["commands"]["type"], "array");
        assert_eq!(properties["commands"]["items"]["type"], "string");
        assert_eq!(properties["max_cost_usd"]["type"], "number");
        let required: Vec<&str> = spec.parameters["required"]
            .as_array()
            .expect("required list")
            .iter()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(required, ["name", "script", "commands"]);
    }

    #[tokio::test]
    async fn ask_user_question_builds_a_question_card_with_options_and_free_text() {
        let root = temp_root("route-question");
        let call = call(
            "ask_user_question",
            &serde_json::json!({
                "questions": [{
                    "question": "Which file?",
                    "options": [
                        {"label": "src/a.rs", "description": "left"},
                        {"label": "src/b.rs", "description": "right"}
                    ],
                    "allow_free_text": false
                }]
            })
            .to_string(),
        );
        match execute_tool(&ctx(&root), call).await {
            ToolOutcome::NeedsApproval(ApprovalCard::Question(card)) => {
                assert_eq!(card.questions.len(), 1);
                assert_eq!(card.questions[0].options.len(), 2);
                assert!(!card.questions[0].allow_free_text);
            }
            other => panic!("expected a question card, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unanswerable_question_is_a_model_visible_error_not_a_card() {
        let root = temp_root("route-question-error");
        let call = call(
            "ask_user_question",
            &serde_json::json!({
                "questions": [{
                    "question": "Pick",
                    "options": [],
                    "allow_free_text": false
                }]
            })
            .to_string(),
        );
        assert!(matches!(
            execute_tool(&ctx(&root), call).await,
            ToolOutcome::Ready(result) if !result.ok && result.content.contains("cannot be answered")
        ));
    }

    #[tokio::test]
    async fn spawn_subagent_without_a_runtime_is_a_visible_error() {
        let root = temp_root("route-spawn");
        let call = call(
            "spawn_subagent",
            &serde_json::json!({"policy": "read-only", "mission": "review"}).to_string(),
        );
        assert!(matches!(
            execute_tool(&ctx(&root), call).await,
            ToolOutcome::Ready(result) if !result.ok && result.content.contains("not available")
        ));
    }

    #[tokio::test]
    async fn read_only_policy_rejects_writes_on_both_router_paths() {
        let root = temp_root("route-policy");
        let ctx = ctx(&root).with_policy(crate::agent::SubagentPolicy::ReadOnly);
        let write = call("write_file", r#"{"path":"a.rs","content":"x"}"#);
        assert!(matches!(
            execute_tool(&ctx, write.clone()).await,
            ToolOutcome::Ready(result) if !result.ok && result.content.contains("disabled")
        ));
        let approved = execute_approved(&ctx, write).await;
        assert!(!approved.ok);
        assert!(approved.content.contains("disabled"));
        assert!(!root.join("a.rs").exists(), "the write never reached disk");
    }

    #[tokio::test]
    async fn run_workflow_always_builds_a_workflow_card() {
        let root = temp_root("route-workflow-card");
        let script = "phase('scan');\n\
                      const reviewer = agent('reviewer');\n\
                      await reviewer.ask({ instructions: 'review src' });\n\
                      await world.run('cargo', ['test'], { timeoutMs: 120000 });\n\
                      report({ ok: true });\n";
        let args = serde_json::json!({
            "name": "repo-audit",
            "script": script,
            "commands": ["cargo test", "git status", "cargo test"],
        });
        let outcome = execute_tool(&ctx(&root), call("run_workflow", &args.to_string())).await;
        match outcome {
            ToolOutcome::NeedsApproval(ApprovalCard::Workflow {
                name,
                script: card_script,
                commands,
                max_cost_usd,
            }) => {
                assert_eq!(name, "repo-audit");
                assert_eq!(card_script, script, "the card shows the full script");
                assert_eq!(
                    commands,
                    ["cargo test", "git status"],
                    "the model-supplied command set is deduped in supplied order"
                );
                assert_eq!(
                    max_cost_usd, WORKFLOW_DEFAULT_MAX_COST_USD,
                    "an omitted cap falls back to §18.1's $5 default"
                );
            }
            other => panic!("run_workflow must park on a workflow card, got {other:?}"),
        }
        // Nothing ran and nothing was written: the card is the confirmation.
        assert!(!root.join(".skarn").exists());
        assert!(!root.join(".selora").exists()); // skarn-v1-migration-compat
        assert!(std::fs::read_dir(&root).unwrap().next().is_none());

        // An explicit cap reaches the card verbatim; a gate-free workflow
        // (empty command set) is legitimate and still cards.
        let capped = serde_json::json!({
            "name": "docs-pass",
            "script": "log('nothing to gate');\n",
            "commands": [],
            "max_cost_usd": 1.25,
        });
        match execute_tool(&ctx(&root), call("run_workflow", &capped.to_string())).await {
            ToolOutcome::NeedsApproval(ApprovalCard::Workflow {
                commands,
                max_cost_usd,
                ..
            }) => {
                assert!(commands.is_empty());
                assert_eq!(max_cost_usd, 1.25);
            }
            other => panic!("a gate-free workflow still needs confirmation, got {other:?}"),
        }
    }

    #[test]
    fn workflow_card_serializes_for_parked_session_persistence() {
        // Phase R3 stores parked cards; the wire shape is part of the
        // session contract, so pin it here (§17.4 / §18.1).
        let card = ApprovalCard::Workflow {
            name: "repo-audit".to_owned(),
            script: "log('hi');\n".to_owned(),
            commands: vec!["cargo test".to_owned()],
            max_cost_usd: 5.0,
        };
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "Workflow": {
                    "name": "repo-audit",
                    "script": "log('hi');\n",
                    "commands": ["cargo test"],
                    "max_cost_usd": 5.0,
                }
            })
        );
        let back: ApprovalCard = serde_json::from_value(json).unwrap();
        assert_eq!(back, card);
    }

    #[tokio::test]
    async fn run_workflow_malformed_or_oversized_plans_are_model_visible_errors() {
        let root = temp_root("route-workflow-errors");
        let oversized = "x".repeat(WORKFLOW_SCRIPT_MAX_BYTES + 1);
        let too_many_commands: Vec<String> = (0..=WORKFLOW_MAX_COMMANDS)
            .map(|index| format!("cmd {index}"))
            .collect();
        let long_command = "c".repeat(WORKFLOW_COMMAND_MAX_BYTES + 1);
        let cases: Vec<(&str, Value)> = vec![
            (
                "missing script",
                serde_json::json!({"name": "n", "commands": []}),
            ),
            (
                "non-string script",
                serde_json::json!({"name": "n", "script": 7, "commands": []}),
            ),
            (
                "blank script",
                serde_json::json!({"name": "n", "script": "  \n\t", "commands": []}),
            ),
            (
                "oversized script",
                serde_json::json!({"name": "n", "script": oversized, "commands": []}),
            ),
            (
                "missing name",
                serde_json::json!({"script": "log('x')", "commands": []}),
            ),
            (
                "blank name",
                serde_json::json!({"name": "   ", "script": "log('x')", "commands": []}),
            ),
            (
                "multiline name",
                serde_json::json!({"name": "a\nb", "script": "log('x')", "commands": []}),
            ),
            (
                "missing commands",
                serde_json::json!({"name": "n", "script": "log('x')"}),
            ),
            (
                "commands not an array",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": "cargo test"}),
            ),
            (
                "non-string command",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": ["ok", 3]}),
            ),
            (
                "blank command",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": ["ok", "  "]}),
            ),
            (
                "multiline command",
                serde_json::json!({
                    "name": "n",
                    "script": "log('x')",
                    "commands": ["cargo test\nRemove-Item -Recurse ."]
                }),
            ),
            (
                "oversized command",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": [long_command]}),
            ),
            (
                "too many commands",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": too_many_commands}),
            ),
            (
                "zero cap",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": [], "max_cost_usd": 0}),
            ),
            (
                "negative cap",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": [], "max_cost_usd": -1}),
            ),
            (
                "non-numeric cap",
                serde_json::json!({"name": "n", "script": "log('x')", "commands": [], "max_cost_usd": "5"}),
            ),
        ];
        for (case, args) in cases {
            match execute_tool(&ctx(&root), call("run_workflow", &args.to_string())).await {
                ToolOutcome::Ready(result) => {
                    assert!(!result.ok, "{case} must be a model-visible error");
                    assert_eq!(result.id, "call_1");
                    assert!(
                        !result.content.is_empty(),
                        "{case} needs an explainable error"
                    );
                }
                ToolOutcome::NeedsApproval(card) => {
                    panic!("{case} must not build a card the user has to decode, got {card:?}")
                }
            }
        }

        // The 64 KiB cap is inclusive — one byte over is rejected above,
        // exactly 64 KiB still cards.
        let at_cap = serde_json::json!({
            "name": "big",
            "script": "x".repeat(WORKFLOW_SCRIPT_MAX_BYTES),
            "commands": [],
        });
        assert!(matches!(
            execute_tool(&ctx(&root), call("run_workflow", &at_cap.to_string())).await,
            ToolOutcome::NeedsApproval(ApprovalCard::Workflow { .. })
        ));
    }

    #[tokio::test]
    async fn execute_approved_revalidates_and_acknowledges_workflow_without_running_it() {
        let root = temp_root("route-workflow-approved");
        let script = "phase('go');\nlog('hello');\n";
        let args = serde_json::json!({
            "name": "audit",
            "script": script,
            "commands": ["cargo test"],
            "max_cost_usd": 2.5,
        });
        let c = call("run_workflow", &args.to_string());

        // Routing only requests confirmation — no engine, no journal.
        assert!(matches!(
            execute_tool(&ctx(&root), c.clone()).await,
            ToolOutcome::NeedsApproval(ApprovalCard::Workflow { .. })
        ));
        assert!(!root.join(".skarn").exists());
        assert!(!root.join(".selora").exists()); // skarn-v1-migration-compat

        // An approved call re-validates the payload and acknowledges confirmation.
        // Success here is not evidence that a script started or completed.
        let result = execute_approved(&ctx(&root), c).await;
        assert!(
            result.ok,
            "confirmation succeeds without reporting an engine result: {}",
            result.content
        );
        assert!(
            result.content.contains(WORKFLOW_CONFIRMED),
            "{}",
            result.content
        );
        assert!(result.content.contains("audit"), "{}", result.content);
        assert!(
            result.content.contains("1 command"),
            "the acknowledgment echoes the supplied command count: {}",
            result.content
        );
        assert!(result.content.contains("$2.50"), "{}", result.content);
        assert!(
            result.content.contains("confirmation acknowledged"),
            "{}",
            result.content
        );
        assert!(
            result
                .content
                .contains("does not report workflow startup or completion"),
            "{}",
            result.content
        );
        assert_eq!(result.id, "call_1");
        assert!(
            !root.join(".skarn").exists() && !root.join(".selora").exists(), // skarn-v1-migration-compat
            "a confirmation acknowledgment must not create a run journal"
        );
        assert!(
            std::fs::read_dir(&root).unwrap().next().is_none(),
            "no workflow side effects may reach the workspace"
        );

        // Re-validation still applies on the approved path: a stale or
        // corrupted approval cannot smuggle an oversized script through.
        let oversized = serde_json::json!({
            "name": "big",
            "script": "x".repeat(WORKFLOW_SCRIPT_MAX_BYTES + 1),
            "commands": [],
        });
        let result =
            execute_approved(&ctx(&root), call("run_workflow", &oversized.to_string())).await;
        assert!(!result.ok);
        assert!(result.content.contains("caps it at"), "{}", result.content);
        assert!(!root.join(".skarn").exists());
        assert!(!root.join(".selora").exists()); // skarn-v1-migration-compat
    }

    #[tokio::test]
    async fn read_tools_execute_immediately_as_ready() {
        let root = temp_root("route-read");
        touch(&root, "src/main.rs", "fn main() {}\n");
        for (name, args) in [
            ("read_file", r#"{"path":"src/main.rs"}"#),
            ("list_dir", r#"{"path":"."}"#),
            ("fuzzy_find", r#"{"query":"main"}"#),
            ("search_files", r#"{"query":"fn main"}"#),
        ] {
            let outcome = execute_tool(&ctx(&root), call(name, args)).await;
            match outcome {
                ToolOutcome::Ready(result) => {
                    assert!(result.ok, "{name}: {}", result.content);
                    assert_eq!(result.id, "call_1");
                }
                ToolOutcome::NeedsApproval(_) => {
                    panic!("{name} is read-only — it must never need approval (§17.1)")
                }
            }
        }
    }

    #[tokio::test]
    async fn write_edit_delete_build_cards_never_ready() {
        let root = temp_root("route-cards");
        touch(&root, "f.txt", "alpha\nbeta\n");
        let write = execute_tool(
            &ctx(&root),
            call(
                "write_file",
                r#"{"path":"new.rs","content":"fn main() {}"}"#,
            ),
        )
        .await;
        match write {
            ToolOutcome::NeedsApproval(ApprovalCard::Diff { path, diff }) => {
                assert_eq!(path, "new.rs");
                assert!(diff.contains("+fn main() {}"), "{diff}");
            }
            other => panic!("write_file must build a diff card, got {other:?}"),
        }
        // Nothing hit disk without approval.
        assert!(!root.join("new.rs").exists());

        let edit = execute_tool(
            &ctx(&root),
            call(
                "edit_file",
                r#"{"path":"f.txt","old_str":"beta","new_str":"BETA"}"#,
            ),
        )
        .await;
        match edit {
            ToolOutcome::NeedsApproval(ApprovalCard::Diff { path, diff }) => {
                assert_eq!(path, "f.txt");
                assert!(diff.contains("-beta") && diff.contains("+BETA"), "{diff}");
            }
            other => panic!("edit_file must build a diff card, got {other:?}"),
        }
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha\nbeta\n",
            "no unapproved write may reach disk"
        );

        let delete = execute_tool(&ctx(&root), call("delete_file", r#"{"path":"f.txt"}"#)).await;
        match delete {
            ToolOutcome::NeedsApproval(ApprovalCard::Delete { path }) => assert_eq!(path, "f.txt"),
            other => panic!("delete_file must build a delete card, got {other:?}"),
        }
        assert!(root.join("f.txt").exists(), "no unapproved delete");
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn allowlisted_bash_auto_runs_and_others_get_a_card() {
        let root = temp_root("route-bash");
        let settings = AgentToolSettings {
            auto_approve_commands: vec!["Write-Output".to_owned()],
            workspace_trusted: true,
            ..AgentToolSettings::default()
        };
        let ctx = ToolContext::new(&root, settings);
        let auto = execute_tool(&ctx, call("bash", r#"{"command":"Write-Output agent"}"#)).await;
        match auto {
            ToolOutcome::Ready(result) => {
                assert!(result.ok, "{}", result.content);
                assert!(result.content.contains("agent"));
            }
            other => panic!("allowlisted bash must auto-run (§17.5), got {other:?}"),
        }
        let carded = execute_tool(
            &ctx,
            call("bash", r#"{"command":"Remove-Item -Recurse ."}"#),
        )
        .await;
        match carded {
            ToolOutcome::NeedsApproval(ApprovalCard::Command { command }) => {
                assert_eq!(command, "Remove-Item -Recurse .");
            }
            other => panic!("non-allowlisted bash must build a command card, got {other:?}"),
        }
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn untrusted_workspace_allows_allowlisted_but_blocks_risky_shell() {
        let root = temp_root("route-untrusted-bash");
        let ctx = ToolContext::new(
            &root,
            AgentToolSettings {
                auto_approve_commands: vec!["Write-Output".to_owned()],
                ..AgentToolSettings::default()
            },
        );

        // §17.5: the read-only allowlist still auto-runs without trust.
        let allowed = execute_tool(&ctx, call("bash", r#"{"command":"Write-Output safe"}"#)).await;
        match allowed {
            ToolOutcome::Ready(result) => {
                assert!(result.ok, "{}", result.content);
                assert!(result.content.contains("safe"));
            }
            other => panic!("allowlisted bash must auto-run without trust, got {other:?}"),
        }

        // Risky/unknown commands never execute, even after an explicit
        // approval: the router refuses before a card is made or a decision
        // is consumed.
        for command in [
            "cargo test",
            "Remove-Item -Recurse .",
            "echo hi; Remove-Item Cargo.toml",
        ] {
            let tool_call = call("bash", &serde_json::json!({"command": command}).to_string());
            match execute_tool(&ctx, tool_call.clone()).await {
                ToolOutcome::Ready(result) => {
                    assert!(!result.ok);
                    assert!(result.content.contains("workspace is untrusted"));
                }
                other => panic!("untrusted risky command must be blocked: {other:?}"),
            }
            let result = execute_approved(&ctx, tool_call).await;
            assert!(!result.ok, "approval must not bypass workspace trust");
            assert!(result.content.contains("workspace is untrusted"));
        }
    }

    #[tokio::test]
    async fn web_tools_route_through_the_web_module() {
        let root = temp_root("route-web");
        // No network: an unparseable URL fails inside web_fetch before
        // any request. The router must deliver the failure as a Ready
        // outcome with the call's id stamped (5e's results carry an
        // empty id; the router owns the mapping).
        let fetch = execute_tool(&ctx(&root), call("web_fetch", r#"{"url":"not a url"}"#)).await;
        match fetch {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert_eq!(result.id, "call_1");
                assert!(result.content.contains("web_fetch"), "{}", result.content);
            }
            other => panic!("web tools never need approval, got {other:?}"),
        }
        // web_search itself performs a real query (DuckDuckGo or Brave) —
        // it is 5e's to test; here we only check argument validation
        // stays model-visible without a card.
        let bad = execute_tool(&ctx(&root), call("web_search", r#"{"query": 7}"#)).await;
        match bad {
            ToolOutcome::Ready(result) => assert!(!result.ok, "{}", result.content),
            other => panic!("invalid web_search arguments must error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn wait_tool_requires_a_runtime_and_returns_the_child_result() {
        let root = temp_root("route-wait");
        let missing = execute_tool(&ctx(&root), call("wait", "{}")).await;
        match missing {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.content.contains("no subagent runtime"),
                    "{}",
                    result.content
                );
            }
            other => panic!("wait without a runtime must be a model-visible error, got {other:?}"),
        }

        let runtime = crate::agent::subagent::SubagentRuntime::new();
        runtime
            .register(crate::agent::subagent::SpawnRequest::new(
                "session-1",
                "child-1",
                crate::agent::subagent::SubagentPolicy::ReadOnly,
                "review",
            ))
            .expect("register");
        runtime.complete(
            "child-1",
            crate::agent::subagent::ChildOutcome::success("finished"),
        );
        let parent = ToolContext::new(&root, AgentToolSettings::default())
            .with_subagents(runtime, "session-1");
        match execute_tool(&parent, call("wait", r#"{"child_ids":["child-1"]}"#)).await {
            ToolOutcome::Ready(result) => {
                assert!(result.ok, "{}", result.content);
                let body: serde_json::Value = serde_json::from_str(&result.content).unwrap();
                assert_eq!(body["status"], "completed");
                assert_eq!(body["children"][0]["final_message"], "finished");
            }
            other => panic!("wait must resolve through the runtime, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn unknown_tool_is_a_model_visible_error() {
        let root = temp_root("route-unknown");
        let outcome = execute_tool(&ctx(&root), call("rm_rf_everything", "{}")).await;
        match outcome {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.content.contains("unknown tool"),
                    "{}",
                    result.content
                );
            }
            other => panic!("unknown tools error out, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn bad_and_missing_arguments_are_model_visible_errors() {
        let root = temp_root("route-args");
        for (name, args) in [
            ("read_file", "not json at all"),
            ("read_file", r#"{"path": 42}"#),
            ("read_file", r#"{}"#),
            ("write_file", r#"{"path":"a.txt"}"#), // missing content
            ("bash", r#"{"timeout_secs":"soon"}"#),
        ] {
            let outcome = execute_tool(&ctx(&root), call(name, args)).await;
            match outcome {
                ToolOutcome::Ready(result) => {
                    assert!(
                        !result.ok,
                        "{name} `{args}` should error, got {}",
                        result.content
                    );
                }
                ToolOutcome::NeedsApproval(_) => {
                    panic!("{name} `{args}` must not produce a card from invalid arguments")
                }
            }
        }
    }

    #[tokio::test]
    async fn write_planning_failures_are_errors_not_cards() {
        let root = temp_root("route-plan-err");
        // Escape paths never even build a card.
        let escape = execute_tool(
            &ctx(&root),
            call("write_file", r#"{"path":"../out.txt","content":"x"}"#),
        )
        .await;
        match escape {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(result.content.contains("escapes"), "{}", result.content);
            }
            other => panic!("an escaping write must be an error, got {other:?}"),
        }
        let delete_escape =
            execute_tool(&ctx(&root), call("delete_file", r#"{"path":"../../x"}"#)).await;
        match delete_escape {
            ToolOutcome::Ready(result) => assert!(!result.ok),
            other => panic!("an escaping delete must be an error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn approved_calls_execute_and_rejected_ones_do_not() {
        let root = temp_root("route-approved");
        // write
        let c = call(
            "write_file",
            r#"{"path":"made.txt","content":"approved\n"}"#,
        );
        let outcome = execute_tool(&ctx(&root), c.clone()).await;
        assert!(matches!(outcome, ToolOutcome::NeedsApproval(_)));
        let result = execute_approved(&ctx(&root), c).await;
        assert!(result.ok, "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("made.txt")).unwrap(),
            "approved\n"
        );

        // edit
        touch(&root, "e.txt", "one two\n");
        let c = call(
            "edit_file",
            r#"{"path":"e.txt","old_str":"two","new_str":"TWO"}"#,
        );
        assert!(matches!(
            execute_tool(&ctx(&root), c.clone()).await,
            ToolOutcome::NeedsApproval(_)
        ));
        let result = execute_approved(&ctx(&root), c).await;
        assert!(result.ok, "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("e.txt")).unwrap(),
            "one TWO\n"
        );

        // delete
        let c = call("delete_file", r#"{"path":"e.txt"}"#);
        assert!(matches!(
            execute_tool(&ctx(&root), c.clone()).await,
            ToolOutcome::NeedsApproval(_)
        ));
        let result = execute_approved(&ctx(&root), c).await;
        assert!(result.ok, "{}", result.content);
        assert!(!root.join("e.txt").exists());

        // An approved write still re-checks the guards: a stale call whose
        // path escaped would be refused even here.
        let stale = call("write_file", r#"{"path":"../escape.txt","content":"x"}"#);
        let result = execute_approved(&ctx(&root), stale).await;
        assert!(!result.ok);
        assert!(result.content.contains("escapes"));
        assert!(!root.join("../escape.txt").exists());
    }

    #[tokio::test]
    async fn execute_approved_rejects_read_only_tools() {
        let root = temp_root("route-approved-readonly");
        touch(&root, "f.txt", "x");
        let c = call("read_file", r#"{"path":"f.txt"}"#);
        let result = execute_approved(&ctx(&root), c).await;
        assert!(!result.ok);
        assert!(result.content.contains("not a side-effecting tool"));
    }

    #[tokio::test]
    #[cfg(windows)]
    async fn approved_bash_runs() {
        let root = temp_root("route-approved-bash");
        let ctx = ToolContext::new(
            &root,
            AgentToolSettings {
                workspace_trusted: true,
                ..AgentToolSettings::default()
            },
        );
        let c = call(
            "bash",
            r#"{"command":"Set-Content -LiteralPath ran.txt -Value ran; Get-Content ran.txt"}"#,
        );
        match execute_tool(&ctx, c.clone()).await {
            ToolOutcome::NeedsApproval(_) => {}
            other => panic!("expected a command card, got {other:?}"),
        }
        let result = execute_approved(&ctx, c).await;
        assert!(result.ok, "{}", result.content);
        assert!(result.content.contains("ran"));
    }

    #[test]
    fn denied_result_is_the_section_17_4_message() {
        let c = call("delete_file", r#"{"path":"x"}"#);
        let result = denied_result(&c);
        assert!(!result.ok);
        assert_eq!(result.content, "user denied this action");
        assert_eq!(result.id, "call_1");
    }

    #[test]
    fn tool_context_canonicalizes_the_root() {
        let root = temp_root("ctx");
        let ctx = ctx(&root);
        assert!(ctx.root.is_absolute());
        // A path inside the root still resolves (containment compares
        // canonical against canonical).
        assert!(fs::resolve_rooted(&ctx.root, ".").is_ok());
    }

    // -----------------------------------------------------------------
    // Phase 9b — plan mode, live todos, manifest v3
    // -----------------------------------------------------------------

    /// A context whose session shares `plan` with the test.
    fn ctx_with_plan(root: &Path, plan: &plan::PlanStore) -> ToolContext {
        ToolContext::new(root, AgentToolSettings::default()).with_plan(plan.clone())
    }

    async fn enter_plan(ctx: &ToolContext) {
        match execute_tool(ctx, call("enter_plan_mode", "{}")).await {
            ToolOutcome::Ready(result) => assert!(result.ok, "{}", result.content),
            other => panic!("enter_plan_mode must run without a card, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn plan_mode_rejects_every_side_effect_before_disk_but_reads_work() {
        let root = temp_root("plan-gate");
        touch(&root, "f.txt", "alpha\n");
        touch(&root, "src/main.rs", "fn main() {}\n");
        let store = plan::new_store();
        let ctx = ctx_with_plan(&root, &store);
        enter_plan(&ctx).await;
        assert_eq!(plan::snapshot(&store).phase, plan::PlanPhase::Planning);

        // Reads and todo tools still run while planning.
        for (name, args) in [
            ("read_file", r#"{"path":"f.txt"}"#),
            ("list_dir", r#"{"path":"."}"#),
            ("fuzzy_find", r#"{"query":"main"}"#),
            ("search_files", r#"{"query":"fn main"}"#),
        ] {
            match execute_tool(&ctx, call(name, args)).await {
                ToolOutcome::Ready(result) => assert!(result.ok, "{name}: {}", result.content),
                other => panic!("{name} must stay usable while planning, got {other:?}"),
            }
        }
        match execute_tool(&ctx, call("todo_write", r#"{"todos":[{"title":"Audit"}]}"#)).await {
            ToolOutcome::Ready(result) => assert!(result.ok, "{}", result.content),
            other => panic!("todo_write must work while planning, got {other:?}"),
        }

        // Every side-effecting tool is structurally refused — no card, no
        // disk write, no bash child. This includes allowlisted bash.
        let allowlisted = ToolContext::new(
            &root,
            AgentToolSettings {
                auto_approve_commands: vec!["Write-Output".to_owned()],
                ..AgentToolSettings::default()
            },
        )
        .with_plan(store.clone());
        for (name, args) in [
            ("write_file", r#"{"path":"new.txt","content":"x"}"#),
            (
                "edit_file",
                r#"{"path":"f.txt","old_str":"alpha","new_str":"beta"}"#,
            ),
            ("delete_file", r#"{"path":"f.txt"}"#),
            ("bash", r#"{"command":"Write-Output side-effect"}"#),
            ("bash", r#"{"command":"Remove-Item -Recurse ."}"#),
            (
                "run_workflow",
                r#"{"name":"w","script":"log('x');","commands":[]}"#,
            ),
        ] {
            let outcome = if name == "bash" {
                execute_tool(&allowlisted, call(name, args)).await
            } else {
                execute_tool(&ctx, call(name, args)).await
            };
            match outcome {
                ToolOutcome::Ready(result) => {
                    assert!(!result.ok, "{name} must be refused: {}", result.content);
                    assert!(
                        result.content.contains("approve the plan first"),
                        "{name}: {}",
                        result.content
                    );
                }
                other => panic!("{name} must not build a card during planning, got {other:?}"),
            }
        }
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha\n",
            "no planning write/delete may reach disk"
        );
        assert!(!root.join("new.txt").exists());

        // The approved path re-checks the gate: a pre-plan approval cannot
        // execute a write while the session is still planning.
        let stale = call("write_file", r#"{"path":"new.txt","content":"x"}"#);
        let result = execute_approved(&ctx, stale).await;
        assert!(!result.ok);
        assert!(result.content.contains("approve the plan first"));
        assert!(!root.join("new.txt").exists());
    }

    #[tokio::test]
    async fn exit_plan_mode_cards_then_approval_flips_and_writes_card_again() {
        let root = temp_root("plan-approve");
        let store = plan::new_store();
        let ctx = ctx_with_plan(&root, &store);
        enter_plan(&ctx).await;

        let exit = call(
            "exit_plan_mode",
            r#"{"summary":"Add the file","plan":["Read the tree","Write new.txt","Verify"]}"#,
        );
        match execute_tool(&ctx, exit.clone()).await {
            ToolOutcome::NeedsApproval(ApprovalCard::Plan { summary, steps }) => {
                assert_eq!(summary.as_deref(), Some("Add the file"));
                assert_eq!(steps.len(), 3);
            }
            other => panic!("exit_plan_mode must build a plan card, got {other:?}"),
        }
        assert_eq!(
            plan::snapshot(&store).phase,
            plan::PlanPhase::Planning,
            "a card is not an approval — the session stays planning"
        );

        // Approve: the session flips, the approved plan is stored, and its
        // steps seed the (empty) todo list.
        let approved = execute_approved(&ctx, exit).await;
        assert!(approved.ok, "{}", approved.content);
        assert!(approved.content.contains("execution mode"));
        assert!(approved
            .content
            .contains("still needs its own approval card"));
        let snapshot = plan::snapshot(&store);
        assert_eq!(snapshot.phase, plan::PlanPhase::Executing);
        assert_eq!(snapshot.plan.as_ref().unwrap().steps.len(), 3);
        assert_eq!(snapshot.todos.len(), 3);

        // A write after approval still cards (no new trust primitive) and
        // then executes only through the approved path.
        let write = call("write_file", r#"{"path":"new.txt","content":"ok\n"}"#);
        match execute_tool(&ctx, write.clone()).await {
            ToolOutcome::NeedsApproval(ApprovalCard::Diff { path, .. }) => {
                assert_eq!(path, "new.txt")
            }
            other => panic!("an approved plan must not skip the diff card, got {other:?}"),
        }
        assert!(!root.join("new.txt").exists());
        let result = execute_approved(&ctx, write).await;
        assert!(result.ok, "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("new.txt")).unwrap(),
            "ok\n"
        );
    }

    #[tokio::test]
    async fn deny_or_revise_keeps_planning_and_nothing_runs() {
        let root = temp_root("plan-revise");
        let store = plan::new_store();
        let ctx = ctx_with_plan(&root, &store);
        enter_plan(&ctx).await;
        let exit = call("exit_plan_mode", r#"{"plan":["One step"]}"#);

        // Deny is handled by the loop as a normal denial; the router never
        // flips the phase, so a following write stays blocked.
        assert!(matches!(
            execute_tool(&ctx, exit.clone()).await,
            ToolOutcome::NeedsApproval(ApprovalCard::Plan { .. })
        ));
        let write = call("write_file", r#"{"path":"x.txt","content":"x"}"#);
        let result = execute_tool(&ctx, write.clone()).await;
        match result {
            ToolOutcome::Ready(result) => assert!(!result.ok),
            ToolOutcome::NeedsApproval(_) => panic!("planning must never card a write"),
        }
        assert!(!root.join("x.txt").exists());

        // The revise result is model-visible and keeps the session planning.
        let revised = revise_plan_result(&exit);
        assert!(!revised.ok);
        assert!(revised.content.contains("still in plan mode"));
        assert_eq!(plan::snapshot(&store).phase, plan::PlanPhase::Planning);
        assert!(!root.join("x.txt").exists());
    }

    #[tokio::test]
    async fn todos_round_trip_through_session_state_and_alias_uses_real_storage() {
        let root = temp_root("todo-store");
        let store = plan::new_store();
        let ctx = ctx_with_plan(&root, &store);

        // No fabrication: an empty session reports an empty list.
        match execute_tool(&ctx, call("todo_read", "{}")).await {
            ToolOutcome::Ready(result) => {
                assert!(result.ok);
                assert!(result.content.contains("No todos"), "{}", result.content);
            }
            other => panic!("todo_read must be a ready read, got {other:?}"),
        }

        let written = r#"{"todos":[{"title":"Read","status":"completed"},{"title":"Write","status":"in_progress"}]}"#;
        match execute_tool(&ctx, call("todo_write", written)).await {
            ToolOutcome::Ready(result) => {
                assert!(result.ok);
                assert!(result.content.contains("Stored 2 todo(s)"));
                assert!(result.content.contains("[in_progress] Write"));
            }
            other => panic!("todo_write must be a ready write, got {other:?}"),
        }
        // The store is the source of truth (not the success text).
        assert_eq!(plan::snapshot(&store).todos.len(), 2);

        // todo_read returns the stored list after a *different* call —
        // session-scoped, not turn-scoped.
        match execute_tool(&ctx, call("todo_read", "{}")).await {
            ToolOutcome::Ready(result) => {
                assert!(result.content.contains("Read"), "{}", result.content);
                assert!(result.content.contains("Write"), "{}", result.content);
            }
            other => panic!("todo_read must return the stored list, got {other:?}"),
        }

        // The legacy alias writes the same store; a JSON string is accepted
        // because the old schema declared `todos` as a string.
        let alias = serde_json::json!({
            "todos": serde_json::json!([{ "title": "Alias step" }]).to_string()
        });
        match execute_tool(&ctx, call("manage_todo", &alias.to_string())).await {
            ToolOutcome::Ready(result) => assert!(result.ok, "{}", result.content),
            other => panic!("manage_todo is an alias, got {other:?}"),
        }
        let snapshot = plan::snapshot(&store);
        assert_eq!(snapshot.todos.len(), 1);
        assert_eq!(snapshot.todos[0].title, "Alias step");

        // An empty array clears the stored list; success is still backed
        // by storage.
        match execute_tool(&ctx, call("todo_write", r#"{"todos":[]}"#)).await {
            ToolOutcome::Ready(result) => assert!(result.ok),
            other => panic!("clearing is a ready write, got {other:?}"),
        }
        assert!(plan::snapshot(&store).todos.is_empty());
    }

    #[tokio::test]
    async fn plan_and_todo_malformed_arguments_are_model_visible_errors() {
        let root = temp_root("plan-args");
        let store = plan::new_store();
        let ctx = ctx_with_plan(&root, &store);
        let cases = [
            ("exit_plan_mode", "{}"),
            ("exit_plan_mode", r#"{"plan":[]}"#),
            ("exit_plan_mode", r#"{"plan":"not an array"}"#),
            ("exit_plan_mode", r#"{"plan":[7]}"#),
            // A valid plan outside plan mode is still refused: the tool
            // cannot fabricate plan mode.
            ("exit_plan_mode", r#"{"plan":["valid step"]}"#),
            ("todo_write", "{}"),
            ("todo_write", r#"{"todos":[{"title":""}]}"#),
            ("todo_write", r#"{"todos":[{"title":"x","status":"done"}]}"#),
            ("manage_todo", r#"{"todos":"not json"}"#),
            ("manage_todo", "{}"),
        ];
        for (name, args) in cases {
            match execute_tool(&ctx, call(name, args)).await {
                ToolOutcome::Ready(result) => {
                    assert!(!result.ok, "{name} `{args}` must error");
                    assert_eq!(result.id, "call_1");
                }
                ToolOutcome::NeedsApproval(card) => {
                    panic!("{name} `{args}` must not card, got {card:?}")
                }
            }
        }
        // Failed writes never mutate the session.
        assert!(plan::snapshot(&store).todos.is_empty());
        assert!(plan::snapshot(&store).plan.is_none());
        assert_eq!(plan::snapshot(&store).phase, plan::PlanPhase::Executing);
    }

    #[test]
    fn plan_card_serializes_for_parked_session_persistence() {
        let card = ApprovalCard::Plan {
            summary: Some("Do the thing".into()),
            steps: vec!["First".into(), "Second".into()],
        };
        let json = serde_json::to_value(&card).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "Plan": {
                    "summary": "Do the thing",
                    "steps": ["First", "Second"],
                }
            })
        );
        let back: ApprovalCard = serde_json::from_value(json).unwrap();
        assert_eq!(back, card);
    }

    #[tokio::test]
    async fn policy_rejection_sets_policy_blocked_flag() {
        let root = temp_root("policy-blocked");
        std::fs::write(root.join("note.txt"), "hello\n").unwrap();

        let mut read_only_ctx = ToolContext::new(&root, AgentToolSettings::default());
        read_only_ctx.permission_mode = skarn_decision::PermissionMode::ReadOnly;
        match execute_tool(
            &read_only_ctx,
            call("write_file", r#"{"path":"note.txt","content":"updated\n"}"#),
        )
        .await
        {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.policy_blocked,
                    "read-only write must set policy_blocked"
                );
            }
            other => panic!("expected policy-blocked Ready, got {other:?}"),
        }

        let untrusted_ctx = ToolContext::new(
            &root,
            AgentToolSettings {
                workspace_trusted: false,
                ..AgentToolSettings::default()
            },
        );
        match execute_tool(&untrusted_ctx, call("bash", r#"{"command":"echo hi"}"#)).await {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.policy_blocked,
                    "untrusted workspace bash must set policy_blocked"
                );
            }
            other => panic!("expected policy-blocked Ready, got {other:?}"),
        }

        let trusted_ctx = ToolContext::new(
            &root,
            AgentToolSettings {
                workspace_trusted: true,
                ..AgentToolSettings::default()
            },
        );
        match execute_tool(
            &trusted_ctx,
            call("read_file", r#"{"path":"../escape.txt"}"#),
        )
        .await
        {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.policy_blocked,
                    "path traversal read must set policy_blocked"
                );
            }
            other => panic!("expected policy-blocked Ready, got {other:?}"),
        }
        match execute_tool(
            &trusted_ctx,
            call("write_file", r#"{"path":"../escape.txt","content":"bad"}"#),
        )
        .await
        {
            ToolOutcome::Ready(result) => {
                assert!(!result.ok);
                assert!(
                    result.policy_blocked,
                    "path traversal write must set policy_blocked"
                );
            }
            other => panic!("expected policy-blocked Ready, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn pass_h1_scratch_mode_guides_fs_tools_and_allows_todos() {
        let scratch_ctx = ToolContext::scratch(AgentToolSettings::default());
        assert!(!scratch_ctx.has_workspace);

        for (tool_name, args) in [
            (
                "write_file",
                r#"{"path":"main.rs","content":"fn main() {}"}"#,
            ),
            (
                "edit_file",
                r#"{"path":"main.rs","old_str":"a","new_str":"b"}"#,
            ),
            ("delete_file", r#"{"path":"main.rs"}"#),
            ("bash", r#"{"command":"git status"}"#),
            ("read_file", r#"{"path":"main.rs"}"#),
        ] {
            match execute_tool(&scratch_ctx, call(tool_name, args)).await {
                ToolOutcome::Ready(result) => {
                    assert!(!result.ok, "{tool_name} must not execute without a project");
                    let parsed: Value = serde_json::from_str(&result.content)
                        .expect("scratch error must be clean structured JSON");
                    assert_eq!(parsed["error_code"], "no_project_attached");
                    assert_eq!(parsed["action_required"], "attach_project_folder");
                }
                other => panic!("expected structured guidance for {tool_name}, got {other:?}"),
            }
        }

        // Non-workspace session tools (todo_write, todo_read, enter_plan_mode) still work normally.
        match execute_tool(
            &scratch_ctx,
            call(
                "todo_write",
                r#"{"todos":[{"title":"Research API options","status":"in_progress"}]}"#,
            ),
        )
        .await
        {
            ToolOutcome::Ready(result) => assert!(result.ok),
            other => panic!("expected Ready for todo_write in scratch mode, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn router_repairs_fenced_and_double_encoded_json_and_returns_schema_error_on_malformed() {
        let dir =
            std::env::temp_dir().join(format!("skarn-hotfix1-router-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        std::fs::write(dir.join("hello.txt"), "hello world").expect("write");
        let ctx = ToolContext::new(&dir, AgentToolSettings::default());

        // Markdown-fenced arguments succeed cleanly.
        match execute_tool(
            &ctx,
            call("read_file", "```json\n{\"path\":\"hello.txt\"}\n```"),
        )
        .await
        {
            ToolOutcome::Ready(res) => {
                assert!(res.ok, "expected ok, got {}", res.content);
                assert!(res.content.contains("hello world"));
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // Double-encoded JSON string arguments succeed cleanly.
        match execute_tool(&ctx, call("read_file", r#""{\"path\":\"hello.txt\"}""#)).await {
            ToolOutcome::Ready(res) => {
                assert!(res.ok, "expected ok, got {}", res.content);
                assert!(res.content.contains("hello world"));
            }
            other => panic!("expected Ready, got {other:?}"),
        }

        // Malformed JSON returns a crisp structured self-correction error with expected schema.
        match execute_tool(&ctx, call("read_file", "{path: oops")).await {
            ToolOutcome::Ready(res) => {
                assert!(!res.ok);
                assert!(
                    res.content.starts_with("Invalid arguments for read_file:"),
                    "unexpected error: {}",
                    res.content
                );
                assert!(
                    res.content.contains("Expected schema:"),
                    "expected schema hint in {}",
                    res.content
                );
                assert!(res.content.contains("\"path\""));
            }
            other => panic!("expected Ready error result, got {other:?}"),
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn force_bash_approval_gates_allowlisted_commands() {
        let dir = std::env::temp_dir().join(format!("skarn-force-bash-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let settings = AgentToolSettings {
            workspace_trusted: true,
            auto_approve_commands: vec!["git status".to_owned(), "cargo test".to_owned()],
            ..AgentToolSettings::default()
        };
        let mut ctx = ToolContext::new(&dir, settings);
        ctx.force_bash_approval = true;
        let call = ToolCall {
            id: "b-allow-1".to_owned(),
            name: "bash".to_owned(),
            arguments: r#"{"command":"git status"}"#.to_owned(),
        };
        let outcome = execute_tool(&ctx, call).await;
        assert!(matches!(
            outcome,
            ToolOutcome::NeedsApproval(ApprovalCard::Command { .. })
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
