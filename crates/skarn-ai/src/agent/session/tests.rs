#[cfg(test)]
mod cases {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use skarn_core::SkarnError;
    use tokio::sync::mpsc;
    use uuid::Uuid;

    use crate::agent::turn::ChatStream;
    use crate::agent::ApprovalCard;
    use crate::chat_types::ToolCall;
    use crate::types::{ChatEvent, ChatMessage, ChatReceipt, ChatRequest, Role};

    use super::super::compaction::{bound_summary_to, is_compaction_summary};
    use super::super::types::DEFAULT_NATIVE_PLANE_ID;
    use super::super::*;

    static TEST_DIR_SEQ: AtomicUsize = AtomicUsize::new(0);

    fn temp_root() -> PathBuf {
        let n = TEST_DIR_SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "skarn-agent-session-test-{}-{n}",
            std::process::id()
        ))
    }

    fn tool_call(id: &str, name: &str) -> ToolCall {
        ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
        }
    }

    fn entries() -> Vec<TranscriptEntry> {
        vec![
            TranscriptEntry::User {
                id: "m1".into(),
                timestamp: 1,
                content: "fix the build".into(),
                images: Vec::new(),
                context_mentions: Vec::new(),
            },
            TranscriptEntry::Assistant {
                id: "m2".into(),
                timestamp: 2,
                content: "reading".into(),
                tool_calls: None,
                model_id: None,
            },
            TranscriptEntry::ToolCalls {
                id: "m3".into(),
                timestamp: 3,
                calls: vec![tool_call("c1", "read_file")],
            },
            TranscriptEntry::Tool {
                id: "m4".into(),
                timestamp: 4,
                call_id: "c1".into(),
                ok: true,
                content: "fn main() {}".into(),
            },
        ]
    }

    #[test]
    fn transcript_round_trips_and_a_torn_tail_is_recovered() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        store
            .create(
                "s1",
                "Fix the build",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create");
        for entry in entries() {
            store.append("s1", &entry).expect("append");
        }
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries, entries());
        assert!(!loaded.transcript.recovered_tail);
        let conversation = loaded.conversation();
        assert_eq!(conversation.len(), 3);
        assert_eq!(conversation[1].tool_calls.as_ref().unwrap().len(), 1);
        assert_eq!(conversation[2].tool_call_id.as_deref(), Some("c1"));

        // A process died mid-append: a partial JSON object with no newline.
        let path = store.session_dir("s1").unwrap().join(TRANSCRIPT_FILE);
        let mut file = OpenOptions::new().append(true).open(&path).expect("open");
        file.write_all(br#"{"kind":"assistant","id":"torn""#)
            .expect("write torn");
        file.sync_all().expect("sync");
        drop(file);

        let loaded = store.load("s1").expect("load").expect("session");
        assert!(loaded.transcript.recovered_tail);
        assert_eq!(loaded.transcript.entries, entries(), "valid prefix kept");

        // The next append truncates the torn tail instead of gluing to it.
        store
            .append(
                "s1",
                &TranscriptEntry::User {
                    id: "m5".into(),
                    timestamp: 5,
                    content: "continue".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append after torn tail");
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries.len(), 5);
        assert!(!loaded.transcript.recovered_tail);
        assert_eq!(loaded.transcript.entries[4].id(), "m5");

        // A corrupt record mid-file is a damaged tail too: recovery keeps the
        // parseable prefix and never invents a record.
        let mut body = fs::read(&path).expect("read");
        body.extend_from_slice(b"\n{ not json }\n");
        body.extend_from_slice(
            b"{\"kind\":\"user\",\"id\":\"good\",\"timestamp\":9,\"content\":\"x\"}\n",
        );
        fs::write(&path, &body).expect("write damaged");
        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.transcript.entries.len(), 5);
        assert!(loaded.transcript.recovered_tail);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn state_and_parks_round_trip_and_auto_approve_is_absent() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let mut state = store
            .create("s1", "Resume me", Some("model-a"), AgentSessionMode::Plan)
            .expect("create");
        state.plan = PlanState {
            status: PlanStatus::Proposed,
            plan: Some("1. read\n2. write".into()),
            updated_at: 5,
        };
        let parks = vec![
            ParkedCard::Approval {
                approval_id: Uuid::nil().to_string(),
                tool_name: "edit_file".into(),
                card: ApprovalCard::Diff {
                    path: "src/main.rs".into(),
                    diff: "@@ -1 +1 @@".into(),
                },
                request_id: Some("req-1".into()),
                turn_id: Some("turn-1".into()),
                created_at: 6,
            },
            ParkedCard::Question {
                question_id: "q1".into(),
                prompt: "Which branch?".into(),
                options: vec!["main".into(), "release".into()],
                created_at: 7,
            },
        ];
        store.set_parks(&mut state, parks.clone()).expect("parks");
        store
            .save_todos(
                "s1",
                &[TodoItem {
                    id: "t1".into(),
                    title: "write tests".into(),
                    status: TodoStatus::InProgress,
                    active_form: None,
                    updated_at: 0,
                }],
            )
            .expect("todos");

        let loaded = store.load("s1").expect("load").expect("session");
        assert_eq!(loaded.state.parks, parks);
        assert_eq!(loaded.state.mode, AgentSessionMode::Plan);
        assert_eq!(loaded.state.plan.status, PlanStatus::Proposed);
        assert_eq!(loaded.todos.len(), 1);

        // Trust is not a durable field: the JSON cannot arm a restored session.
        let json = fs::read_to_string(store.session_dir("s1").unwrap().join(STATE_FILE))
            .expect("state json");
        assert!(!json.contains("auto_approve"));
        assert!(!json.contains("autoApprove"));

        let list = store.list().expect("list");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].pending.as_ref().unwrap().kind, "approval");
        assert!(!list[0].compacted);

        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn the_api_key_is_never_written() {
        const KEY: &str = "sk-skarn-test-key-do-not-persist";
        let root = temp_root();
        let store = AgentSessionStore::new(&root).with_redaction_key(KEY);
        let mut state = store
            .create("s1", "key test", Some(KEY), AgentSessionMode::Execute)
            .expect("create");
        state.plan.plan = Some(format!("use {KEY} only in memory"));
        store.save_state(&state).expect("state");
        store
            .append(
                "s1",
                &TranscriptEntry::User {
                    id: "m1".into(),
                    timestamp: 1,
                    content: format!("my key is {KEY}"),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append");
        store
            .set_parks(
                &mut state,
                vec![
                    ParkedCard::Approval {
                        approval_id: "a1".into(),
                        tool_name: "bash".into(),
                        card: ApprovalCard::Command {
                            command: format!("echo {KEY}"),
                        },
                        request_id: None,
                        turn_id: None,
                        created_at: 0,
                    },
                    ParkedCard::Approval {
                        approval_id: "plan".into(),
                        tool_name: "exit_plan_mode".into(),
                        card: ApprovalCard::Plan {
                            summary: Some(format!("summary {KEY}")),
                            steps: vec![format!("step {KEY}")],
                        },
                        request_id: None,
                        turn_id: None,
                        created_at: 0,
                    },
                ],
            )
            .expect("park");

        for name in [STATE_FILE, TRANSCRIPT_FILE, TODOS_FILE] {
            let text =
                fs::read_to_string(store.session_dir("s1").unwrap().join(name)).unwrap_or_default();
            assert!(!text.contains(KEY), "{name} leaked the API key");
        }
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn list_and_load_are_session_scoped_and_validated() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        store
            .create("a", "A", None, AgentSessionMode::Execute)
            .expect("a");
        store
            .create("b", "B", None, AgentSessionMode::Explore)
            .expect("b");
        assert_eq!(store.list().expect("list").len(), 2);
        assert!(store.load("missing").expect("load").is_none());
        assert!(store.session_dir("../escape").is_err());
        assert!(store.load("../escape").is_err());
        let _ = fs::remove_dir_all(root);
    }

    // -----------------------------------------------------------------------
    // Compaction
    // -----------------------------------------------------------------------

    #[test]
    fn compaction_keeps_original_system_instructions_and_paired_recent_tools() {
        let original = ChatMessage::system("Never alter generated files. Keep the project policy.");
        let conversation = vec![
            original.clone(),
            ChatMessage::user("old"),
            ChatMessage::assistant("old answer"),
            ChatMessage::user("latest"),
        ];
        let compacted = compacted_conversation("summary", &[], &conversation, 1);
        assert_eq!(compacted[0], original);
        assert!(compacted[1].content.contains("summary"));
        assert_eq!(compacted.last().unwrap().content, "latest");
    }

    #[test]
    fn repeated_compaction_replaces_previous_summary_and_rolls_it_into_summary_request() {
        let original = ChatMessage::system("Base system policy.");
        let handoff = ChatMessage::system("[Model Handoff] You are now `model-b`.");
        let first_conversation = vec![
            original.clone(),
            handoff.clone(),
            ChatMessage::user("turn 1"),
            ChatMessage::assistant("answer 1"),
            ChatMessage::user("turn 2"),
        ];
        let mut after_first = compacted_conversation("first summary", &[], &first_conversation, 1);
        after_first.push(ChatMessage::assistant("answer 2"));
        after_first.push(ChatMessage::user("turn 3"));

        let request = summary_request("m", &after_first, &[]);
        assert!(
            request
                .messages
                .iter()
                .any(|m| m.role == Role::User && m.content.contains("first summary")),
            "second summary request must include prior compaction summary"
        );
        assert!(
            !request
                .messages
                .iter()
                .skip(1)
                .any(|m| m.content.contains("Base system policy.")),
            "base system prompt must stay excluded from summary request body"
        );

        let after_second = compacted_conversation("second summary", &[], &after_first, 1);
        assert_eq!(after_second[0], original);
        assert_eq!(after_second[1], handoff);
        let summary_msgs: Vec<&ChatMessage> = after_second
            .iter()
            .filter(|m| is_compaction_summary(m))
            .collect();
        assert_eq!(summary_msgs.len(), 1, "summaries must never stack");
        assert!(summary_msgs[0].content.contains("second summary"));
        assert!(!summary_msgs[0].content.contains("first summary"));
        assert_eq!(after_second.last().unwrap().content, "turn 3");
    }

    struct ScriptedChat {
        deltas: Vec<String>,
        error: Option<SkarnError>,
        requests: Arc<Mutex<Vec<ChatRequest>>>,
    }

    impl ScriptedChat {
        fn ok(deltas: &[&str]) -> Self {
            Self {
                deltas: deltas.iter().map(|delta| (*delta).to_owned()).collect(),
                error: None,
                requests: Arc::new(Mutex::new(Vec::new())),
            }
        }
    }

    impl ChatStream for ScriptedChat {
        fn stream_round(
            &mut self,
            request: ChatRequest,
            events: mpsc::UnboundedSender<ChatEvent>,
        ) -> crate::agent::turn::ChatRoundFuture<'_> {
            self.requests.lock().expect("requests").push(request);
            let deltas = self.deltas.clone();
            let error = self
                .error
                .as_ref()
                .map(|error| SkarnError::Net(error.to_string()));
            Box::pin(async move {
                for delta in deltas {
                    let _ = events.send(ChatEvent::Delta(delta));
                }
                match error {
                    Some(error) => Err(error),
                    None => Ok(ChatReceipt {
                        request_id: Uuid::nil(),
                        model: "m".into(),
                        prompt_tokens: 10,
                        cache_read_tokens: 0,
                        completion_tokens: 10,
                        cost_usd: 0.0,
                        duration_ms: 1,
                        estimated: true,
                    }),
                }
            })
        }
    }

    #[test]
    fn threshold_is_eighty_percent() {
        assert!(!should_compact(799, 1000));
        assert!(should_compact(800, 1000));
        assert!(should_compact(900, 1000));
        assert!(!should_compact(100, 0), "unknown budget never compacts");
    }

    #[tokio::test]
    async fn compaction_carries_summary_todos_and_last_messages() {
        let conversation: Vec<ChatMessage> = (0..12)
            .map(|index| {
                let filler = "x".repeat(200);
                if index % 2 == 0 {
                    ChatMessage::user(format!("user {index} {filler}"))
                } else {
                    ChatMessage::assistant(format!("assistant {index} {filler}"))
                }
            })
            .collect();
        let todos = vec![TodoItem {
            id: "t1".into(),
            title: "finish compaction".into(),
            status: TodoStatus::Pending,
            active_form: None,
            updated_at: 0,
        }];
        let mut chat = ScriptedChat::ok(&["summary part one. ", "summary part two."]);

        let outcome = compact_conversation(&mut chat, "m", &conversation, &todos, 4, 0)
            .await
            .expect("compaction");
        assert_eq!(outcome.summary, "summary part one. summary part two.");
        assert_eq!(outcome.cursor.messages_before, 12);
        assert_eq!(outcome.cursor.keep_last, 4);
        assert_eq!(outcome.conversation.len(), 5, "summary + last 4");
        let system = &outcome.conversation[0];
        assert_eq!(system.role, Role::System);
        assert!(system.content.contains("summary part one"));
        assert!(system.content.contains("finish compaction"));
        assert!(outcome.conversation[4].content.starts_with("assistant 11"));
        assert!(outcome.tokens_after < outcome.tokens_before);

        let requests = chat.requests.lock().expect("requests");
        assert_eq!(requests.len(), 1, "exactly one summarize round");
        assert!(requests[0].tools.is_none(), "the summary is tool-free");

        // The full history is untouched in the transcript (compaction is a
        // cursor, not a rewrite).
        assert_eq!(conversation.len(), 12);
    }

    #[tokio::test]
    async fn compaction_refuses_pending_cards_and_surfaces_failures() {
        let conversation: Vec<ChatMessage> = (0..8)
            .map(|index| ChatMessage::user(format!("m{index}")))
            .collect();
        let mut chat = ScriptedChat::ok(&["never used"]);
        let error = compact_conversation(&mut chat, "m", &conversation, &[], 2, 1)
            .await
            .expect_err("pending card");
        assert_eq!(error, CompactionError::PendingCards { count: 1 });

        let mut failing = ScriptedChat::ok(&["partial summary"]);
        failing.error = Some(SkarnError::Net("gateway down".into()));
        let error = compact_conversation(&mut failing, "m", &conversation, &[], 2, 0)
            .await
            .expect_err("summary failure");
        match error {
            CompactionError::SummaryFailed {
                message,
                partial_summary,
            } => {
                assert!(message.contains("gateway down"));
                assert_eq!(partial_summary.as_deref(), Some("partial summary"));
            }
            other => panic!("wrong error: {other:?}"),
        }

        let mut empty = ScriptedChat::ok(&["   "]);
        assert_eq!(
            compact_conversation(&mut empty, "m", &conversation, &[], 2, 0)
                .await
                .unwrap_err(),
            CompactionError::EmptySummary
        );
    }

    #[test]
    fn summaries_are_bounded_without_splitting_characters() {
        let summary = "é".repeat(200);
        let bounded = bound_summary_to(&summary, 100);
        assert_eq!(bounded.chars().count(), 100);
        assert!(bounded.ends_with("[summary truncated]"));
        assert_eq!(bound_summary_to(&summary, 10).chars().count(), 10);
        assert_eq!(bound_summary_to("short", 10), "short");
    }

    #[test]
    fn compaction_metadata_round_trips_and_keeps_the_transcript() {
        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let mut state = store
            .create("s1", "compacted", None, AgentSessionMode::Execute)
            .expect("create");
        for entry in entries() {
            store.append("s1", &entry).expect("append");
        }
        let before = store.load_transcript("s1").expect("transcript");
        store
            .record_compaction(
                &mut state,
                CompactionCursor {
                    compacted_at: 42,
                    messages_before: 4,
                    messages_after: 3,
                    summary_chars: 12,
                    keep_last: 2,
                },
            )
            .expect("record");
        let after = store.load_transcript("s1").expect("transcript");
        assert_eq!(after.entries, before.entries, "history preserved");
        let loaded = store.load("s1").expect("load").expect("session");
        assert!(loaded.state.compaction.is_compacted());
        let _ = fs::remove_dir_all(root);
    }

    #[test]
    fn legacy_session_state_and_string_chat_message_deserialize_and_base64_scrubs() {
        let legacy_state: AgentSessionState = serde_json::from_str(
            r#"{
                "schema": 1,
                "session_id": "s-legacy",
                "title": "Legacy",
                "created_at": 1,
                "updated_at": 2,
                "model": "gpt-4o",
                "mode": "execute"
            }"#,
        )
        .expect("legacy state loads");
        assert_eq!(legacy_state.reasoning_effort, None);
        assert!(!legacy_state.pinned);
        assert_eq!(legacy_state.branch_name, None);
        assert!(!legacy_state.title_is_custom);

        let legacy_msg: ChatMessage =
            serde_json::from_str(r#"{"role":"user","content":"hello plain world"}"#)
                .expect("legacy string ChatMessage loads");
        assert_eq!(legacy_msg.content, "hello plain world");
        assert!(legacy_msg.images.is_empty());

        let root = temp_root();
        let store = AgentSessionStore::new(&root);
        let _ = store
            .create("s-img", "img", None, AgentSessionMode::Execute)
            .unwrap();
        store
            .append(
                "s-img",
                &TranscriptEntry::User {
                    id: "m1".into(),
                    timestamp: 1,
                    content: "see data:image/png;base64,iVBORw0KGgo=".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .unwrap();
        let raw =
            fs::read_to_string(store.session_dir("s-img").unwrap().join(TRANSCRIPT_FILE)).unwrap();
        assert!(!raw.contains("iVBORw0KGgo="));
        assert!(raw.contains("[image: image/png,"));
        let _ = fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn pass_h1_compacted_handoff_summary_and_scratch_store_metadata() {
        assert!(!should_compact_for_handoff(75, Some(100), false));
        assert!(should_compact_for_handoff(76, Some(100), false));
        assert!(should_compact_for_handoff(10, Some(100_000), true));

        let scratch_dir = temp_root();
        let scratch_store = AgentSessionStore::from_store_root(&scratch_dir);
        let scratch_state = scratch_store
            .create(
                "s-scratch",
                "Scratch session",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .unwrap();
        assert_eq!(scratch_state.project_path, None);
        assert_eq!(scratch_state.project_name, None);
        let _ = fs::remove_dir_all(&scratch_dir);

        let conv = vec![
            ChatMessage::user("Refactor router.rs for scratch mode"),
            ChatMessage {
                role: Role::Assistant,
                content: "<think>checking fs.rs</think>\nUpdating router gating for scratch mode."
                    .into(),
                images: vec![],
                tool_calls: Some(vec![tool_call("tc1", "edit_file")]),
                tool_call_id: None,
            },
            ChatMessage::tool_result("tc1", "Updated src/main.rs successfully"),
        ];
        let todos = vec![TodoItem {
            id: "t1".into(),
            title: "Run cargo test workspace".into(),
            status: TodoStatus::InProgress,
            active_form: None,
            updated_at: 1,
        }];
        let mut failing_chat = ScriptedSummaryChat { fail: true };
        let fallback =
            build_handoff_summary_with_fallback(Some(&mut failing_chat), "model-a", &conv, &todos)
                .await;
        assert!(fallback.contains("## Goal"));
        assert!(fallback.contains("## Key Decisions"));
        assert!(fallback.contains("## Files Touched"));
        assert!(fallback.contains("## Open Tasks"));
        assert!(fallback.contains("## Immediate Next Step"));
        assert!(fallback.contains("Run cargo test workspace"));
        assert!(fallback.contains("src/main.rs"));
        assert!(!fallback.contains("checking fs.rs"));
    }

    struct ScriptedSummaryChat {
        fail: bool,
    }

    impl ChatStream for ScriptedSummaryChat {
        fn stream_round(
            &mut self,
            _request: ChatRequest,
            _events: mpsc::UnboundedSender<ChatEvent>,
        ) -> crate::agent::turn::ChatRoundFuture<'_> {
            let fail = self.fail;
            Box::pin(async move {
                if fail {
                    return Err(SkarnError::Ai("offline".into()));
                }
                Ok(ChatReceipt {
                    request_id: Uuid::nil(),
                    model: "m".into(),
                    prompt_tokens: 1,
                    cache_read_tokens: 0,
                    completion_tokens: 1,
                    cost_usd: 0.0,
                    duration_ms: 1,
                    estimated: true,
                })
            })
        }
    }

    #[test]
    fn context_window_usage_projects_provider_tokens_post_compaction_and_model_switch() {
        let messages = vec![
            ChatMessage::user("x".repeat(4_000)),
            ChatMessage::assistant("y".repeat(4_000)),
        ];
        // 1. Pre-compaction: actual provider counts win over chars/4 estimate.
        let pre = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 200_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &messages,
            attachments_tokens: 300,
            compacted_summary_tokens: 0,
            latest_usage: Some(crate::types::LatestRoundUsage {
                input_tokens: 40_000,
                cache_read_tokens: 10_000,
                output_tokens: 2_500,
                is_estimated: false,
            }),
        });
        assert_eq!(pre.used_tokens, 52_500);
        assert_eq!(pre.context_window, 200_000);
        assert!(!pre.is_estimated);
        assert_eq!(pre.system_and_tools_tokens, 1_200);
        assert_eq!(pre.attachments_tokens, 300);
        assert_eq!(pre.messages_tokens, 51_000);
        assert!((pre.compaction_threshold_ratio - 0.85).abs() < f32::EPSILON);

        // 2. Post-compaction reset: latest_usage cleared, tail compacted cleanly.
        let compacted_tail = vec![ChatMessage::user("continue")];
        let post = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 200_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &compacted_tail,
            attachments_tokens: 0,
            compacted_summary_tokens: 250,
            latest_usage: None,
        });
        assert!(post.is_estimated);
        assert!(post.used_tokens < pre.used_tokens);
        assert_eq!(post.messages_tokens, 2 + 250);
        assert_eq!(post.used_tokens, 1_200 + 252);

        // 3. Mid-session model switch recalculates against the new context_window.
        let switched = project_context_window_usage(ContextWindowProjectionInput {
            context_window: 32_000,
            compaction_threshold_ratio: CONTEXT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 1_200,
            messages: &messages,
            attachments_tokens: 300,
            compacted_summary_tokens: 0,
            latest_usage: Some(crate::types::LatestRoundUsage {
                input_tokens: 20_000,
                cache_read_tokens: 0,
                output_tokens: 1_000,
                is_estimated: false,
            }),
        });
        assert_eq!(switched.used_tokens, 21_000);
        assert_eq!(switched.context_window, 32_000);
        let ratio = switched.used_tokens as f32 / switched.context_window as f32;
        assert!(ratio > 0.65 && ratio < 0.66);
    }

    #[test]
    fn local_date_line_formats_date_weekday_offset_and_keeps_same_day_cache_stable() {
        // 2026-12-11T00:05:00Z = Friday
        let base_days = days_from_civil(2026, 12, 11);
        let morning_utc = base_days * 86_400 + 300;
        let evening_utc = base_days * 86_400 + 18 * 3_600 + 42;

        // Same UTC day with UTC+05:30 produces identical date header across seconds/hours.
        let line_morning = format_local_date_line(morning_utc, 330);
        let line_evening = format_local_date_line(evening_utc, 330);
        assert_eq!(
            line_morning,
            "Current local date: 2026-12-11 (Friday), UTC+05:30"
        );
        assert_eq!(line_morning, line_evening);

        // Negative offset crosses midnight backwards to 2026-12-10 (Thursday).
        let line_la = format_local_date_line(morning_utc, -480);
        assert_eq!(
            line_la,
            "Current local date: 2026-12-10 (Thursday), UTC-08:00"
        );

        // Zero offset prints UTC+00:00.
        assert_eq!(
            format_local_date_line(morning_utc, 0),
            "Current local date: 2026-12-11 (Friday), UTC+00:00"
        );
    }

    #[test]
    fn legacy_v013_durable_session_state_defaults_plane_id_to_native_skarn() {
        let legacy_json = r#"{
            "schema": 1,
            "session_id": "sess-legacy-013",
            "title": "Legacy Durable Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model": "gpt-4o",
            "mode": "execute"
        }"#;
        let state: AgentSessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(state.plane_id, DEFAULT_NATIVE_PLANE_ID);
    }

    #[test]
    fn legacy_v013_durable_session_state_defaults_to_direct_isolation() {
        let legacy_json = r#"{
            "schema": 1,
            "session_id": "sess-legacy-wt",
            "title": "Legacy Direct Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model": "gpt-4o",
            "mode": "execute",
            "project_path": "/tmp/repo"
        }"#;
        let state: AgentSessionState = serde_json::from_str(legacy_json).unwrap();
        assert_eq!(state.workspace_isolation, WorkspaceIsolation::Direct);
        assert_eq!(state.worktree_path, None);
        assert_eq!(state.worktree_branch, None);
        assert_eq!(state.base_repo_root, None);
        assert_eq!(state.effective_workspace_root(), Some("/tmp/repo"));

        let mut isolated = state;
        isolated.workspace_isolation = WorkspaceIsolation::Worktree;
        isolated.worktree_path = Some("/tmp/skarn-data/worktrees/h/s".into());
        isolated.worktree_branch = Some("skarn/s".into());
        isolated.base_repo_root = Some("/tmp/repo".into());
        assert_eq!(
            isolated.effective_workspace_root(),
            Some("/tmp/skarn-data/worktrees/h/s")
        );
    }

    #[test]
    fn fresh_writes_use_skarn_and_legacy_sessions_remain_readable() {
        let root = temp_root();
        let legacy_dir = root.join(LEGACY_AGENT_SESSIONS_DIR).join("sess-legacy");
        let legacy_shadow_dir = root.join(LEGACY_AGENT_SESSIONS_DIR).join("sess-shared");
        fs::create_dir_all(&legacy_dir).expect("mkdir legacy");
        fs::create_dir_all(&legacy_shadow_dir).expect("mkdir legacy shadow");

        let legacy_state = serde_json::json!({
            "schema": SESSION_SCHEMA,
            "session_id": "sess-legacy",
            "title": "Legacy Session",
            "created_at": 1700000000000_u64,
            "updated_at": 1700000001000_u64,
            "model": "gpt-4o",
            "mode": "execute"
        });
        let legacy_shadow_state = serde_json::json!({
            "schema": SESSION_SCHEMA,
            "session_id": "sess-shared",
            "title": "Old Shadow Title",
            "created_at": 1700000000000_u64,
            "updated_at": 1700000001000_u64,
            "model": "gpt-4o",
            "mode": "execute"
        });
        fs::write(legacy_dir.join(STATE_FILE), legacy_state.to_string()).expect("write state");
        fs::write(
            legacy_dir.join(TODOS_FILE),
            serde_json::to_string(&vec![TodoItem {
                id: "t1".into(),
                title: "Verify fallback".into(),
                status: TodoStatus::Pending,
                active_form: None,
                updated_at: 0,
            }])
            .expect("todos json"),
        )
        .expect("write todos");
        let user_entry = TranscriptEntry::User {
            id: "u1".into(),
            timestamp: 1,
            content: "hello from legacy".into(),
            images: Vec::new(),
            context_mentions: Vec::new(),
        };
        fs::write(
            legacy_dir.join(TRANSCRIPT_FILE),
            format!("{}\n", serde_json::to_string(&user_entry).unwrap()),
        )
        .expect("write transcript");
        fs::write(
            legacy_shadow_dir.join(STATE_FILE),
            legacy_shadow_state.to_string(),
        )
        .expect("write shadow state");

        let store = AgentSessionStore::new(&root);
        // Fresh writes strictly target `.skarn/agent-sessions`.
        store
            .create(
                "sess-fresh",
                "Fresh Skarn Session",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create fresh");
        store
            .create(
                "sess-shared",
                "New Primary Title",
                Some("model-a"),
                AgentSessionMode::Execute,
            )
            .expect("create shared");
        assert!(root
            .join(".skarn/agent-sessions/sess-fresh/state.json")
            .is_file());
        assert!(root
            .join(".skarn/agent-sessions/sess-shared/state.json")
            .is_file());
        assert!(!root.join(".selora/agent-sessions/sess-fresh").exists()); // skarn-v1-migration-compat

        // Legacy sessions load non-destructively, and `.skarn` shadows duplicates.
        assert!(store.exists("sess-legacy"));
        let loaded = store.load("sess-legacy").expect("load").expect("present");
        assert_eq!(loaded.state.title, "Legacy Session");
        assert_eq!(loaded.todos.len(), 1);
        assert_eq!(loaded.transcript.entries.len(), 1);

        let listed = store.list().expect("list");
        let ids: Vec<&str> = listed.iter().map(|s| s.session_id.as_str()).collect();
        assert!(ids.contains(&"sess-fresh"));
        assert!(ids.contains(&"sess-legacy"));
        assert_eq!(ids.iter().filter(|id| **id == "sess-shared").count(), 1);
        let shared = listed
            .iter()
            .find(|s| s.session_id == "sess-shared")
            .expect("shared summary");
        assert_eq!(shared.title, "New Primary Title");

        // Delete never destroys legacy files on disk, yet tombstones deleted
        // legacy & shadowed sessions so they stay deleted across resync/restart.
        store.delete("sess-legacy").expect("delete legacy");
        assert!(legacy_dir.join(STATE_FILE).is_file());
        assert!(legacy_shadow_dir.join(STATE_FILE).is_file());
        assert!(!store.exists("sess-legacy"));
        assert!(store.load("sess-legacy").expect("load legacy").is_none());

        let reloaded = AgentSessionStore::new(&root);
        let reloaded_ids: Vec<String> = reloaded
            .list()
            .expect("list reloaded")
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert!(!reloaded_ids.iter().any(|id| id == "sess-legacy"));
        assert!(reloaded_ids.iter().any(|id| id == "sess-fresh"));
        assert!(reloaded_ids.iter().any(|id| id == "sess-shared"));

        // Deleting a shadowed session removes `.skarn` AND suppresses the legacy shadow.
        reloaded.delete("sess-shared").expect("delete shared");
        assert!(!root.join(".skarn/agent-sessions/sess-shared").exists());
        assert!(legacy_shadow_dir.join(STATE_FILE).is_file());
        assert!(!reloaded.exists("sess-shared"));
        let after_shared: Vec<String> = AgentSessionStore::new(&root)
            .list()
            .expect("list after shared delete")
            .into_iter()
            .map(|s| s.session_id)
            .collect();
        assert!(!after_shared.iter().any(|id| id == "sess-shared"));

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn handoff_preserves_prior_compaction_summary() {
        let summary_msg = ChatMessage::system(format!(
            "{}Goal: refactor auth module cleanly.",
            crate::agent::session::compaction::COMPACTION_SUMMARY_PREFIX
        ));
        let convo = vec![
            summary_msg,
            ChatMessage::user("Continue with tests"),
            ChatMessage::assistant("Running unit tests now."),
        ];
        let extractive = extractive_handoff_summary(&convo, &[]);
        assert!(extractive.contains("refactor auth module cleanly"));

        let req = handoff_summary_request("test-model", &convo, &[]);
        assert!(req
            .messages
            .iter()
            .any(|m| m.content.contains("prior summary:")
                && m.content.contains("refactor auth module cleanly")));
    }

    #[test]
    fn atomic_write_handles_concurrent_writes_cleanly() {
        let root = std::env::temp_dir().join(format!("skarn-atomic-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&root).unwrap();
        let target = root.join("state.json");
        let handles: Vec<_> = (0..8)
            .map(|i| {
                let path = target.clone();
                std::thread::spawn(move || {
                    for j in 0..10 {
                        let payload = format!(r#"{{"thread":{i},"iter":{j}}}"#);
                        store_io::atomic_write(&path, payload.as_bytes()).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        let final_text = fs::read_to_string(&target).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&final_text).unwrap();
        assert!(parsed.get("thread").is_some());
        let _ = fs::remove_dir_all(&root);
    }
}
