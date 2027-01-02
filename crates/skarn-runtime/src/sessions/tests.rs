#[cfg(test)]
mod cases {
    use super::super::*;
    use crate::state::SkarnRuntime as DesktopState;
    use skarn_protocol::{
        AgentRequestDto, ChatRequestDto, DecisionDto, EditorContextDto, EventEnvelope,
        FrontendCommand, RequestEnvelope, Selection, TextPosition, WorkspaceId, PROTOCOL_VERSION,
    };
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};
    use wiremock::matchers::{body_string_contains, header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const TEST_TIMEOUT: Duration = Duration::from_secs(10);

    // ------------------------------------------------------------------
    // Fixtures and helpers
    // ------------------------------------------------------------------

    fn gateway_settings(base_url: String) -> skarn_settings::Settings {
        let mut settings = skarn_settings::Settings::default();
        settings.skarn.base_url = base_url;
        settings
    }

    fn seed_supported_test_model(state: &DesktopState) {
        state.sessions().set_models_and_connection(
            vec![Model {
                id: "test-model".into(),
                display_name: "Test Model".into(),
                context_window: Some(128_000),
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: ToolCapability::Supported,
                tool_support_status: ToolSupportStatus::Verified,
                model_category: ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: false,
                available: true,
                family: "test".into(),
            }],
            ConnectionStatus::Connected,
            Some("test-model".into()),
        );
    }

    fn envelope(
        state: &DesktopState,
        command: FrontendCommand,
    ) -> RequestEnvelope<FrontendCommand> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
        let request_id = format!("transport-{}", NEXT_REQUEST.fetch_add(1, Ordering::Relaxed));
        RequestEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: Some(WorkspaceId::new("no-workspace").expect("valid id")),
            core_instance_id: Some(state.core_instance_id()),
            request_id: RequestId::new(request_id).expect("valid id"),
            session_id: None,
            payload: command,
        }
    }

    fn send_chat(request_id: &str, session: &str, message: &str) -> FrontendCommand {
        FrontendCommand::SendChat {
            request_id: RequestId::new(request_id).expect("valid id"),
            request: ChatRequestDto {
                session_id: SessionId::new(session).expect("valid id"),
                message: message.into(),
                model_id: Some("test-model".into()),
            },
        }
    }

    fn send_agent(request_id: &str, session: &str, prompt: &str) -> FrontendCommand {
        FrontendCommand::SendAgent {
            request_id: RequestId::new(request_id).expect("valid id"),
            request: AgentRequestDto {
                session_id: SessionId::new(session).expect("valid id"),
                prompt: prompt.into(),
                model_id: Some("test-model".into()),
                mode: AgentModeDto::Review,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: Vec::new(),
            },
        }
    }

    fn agent_decision(
        request_id: &str,
        approval_id: &str,
        decision: DecisionDto,
    ) -> FrontendCommand {
        FrontendCommand::AgentDecision {
            resolution: None,
            request_id: RequestId::new(request_id).expect("valid id"),
            approval_id: ApprovalId::new(approval_id).expect("valid id"),
            decision,
        }
    }

    fn stop_chat(request_id: &str) -> FrontendCommand {
        FrontendCommand::StopChat {
            request_id: RequestId::new(request_id).expect("valid id"),
        }
    }

    /// A tempdir workspace with a seeded NOTES.md the tools are rooted at.
    fn temp_workspace(label: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("skarn-z3-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("workspace dir");
        std::fs::write(root.join("NOTES.md"), "notes-body-xyz\n").expect("seed file");
        root
    }

    /// The SSE chunk builders (the client's own test fixtures' shapes).
    fn content_chunk(text: &str) -> serde_json::Value {
        serde_json::json!({ "choices": [ { "delta": { "content": text } } ] })
    }
    fn fragment_chunk(index: usize, id: &str, name: &str, arguments: &str) -> serde_json::Value {
        serde_json::json!({
            "choices": [ { "delta": { "tool_calls": [ {
                "index": index, "id": id, "type": "function",
                "function": { "name": name, "arguments": arguments }
            } ] } } ]
        })
    }
    fn usage_chunk(reason: &str, prompt: u32, completion: u32, cost: f64) -> serde_json::Value {
        serde_json::json!({
            "choices": [ { "delta": {}, "finish_reason": reason } ],
            "usage": { "prompt_tokens": prompt, "completion_tokens": completion, "cost_usd": cost }
        })
    }
    fn sse(chunks: &[serde_json::Value]) -> String {
        let mut body = String::new();
        for chunk in chunks {
            body.push_str("data: ");
            body.push_str(&chunk.to_string());
            body.push_str("\n\n");
        }
        body.push_str("data: [DONE]\n\n");
        body
    }

    /// One streaming round that calls tools: a content marker (the mock
    /// gateway's body matcher), one fragment per call, then `tool_calls`.
    fn tool_round_sse(calls: &[(&str, &str, &str)], marker: &str, cost: f64) -> String {
        let mut chunks = vec![content_chunk(marker)];
        for (index, (id, name, arguments)) in calls.iter().enumerate() {
            chunks.push(fragment_chunk(index, id, name, arguments));
        }
        chunks.push(usage_chunk("tool_calls", 100, 50, cost));
        sse(&chunks)
    }

    /// One streaming round that is the final answer.
    fn answer_round_sse(text: &str, cost: f64) -> String {
        sse(&[content_chunk(text), usage_chunk("stop", 100, 50, cost)])
    }

    /// Wait until a parked approval differs from `previous` (a decision
    /// unparks the turn, which then parks again on the next card).
    fn wait_for_new_approval(
        state: &DesktopState,
        previous: Option<&str>,
    ) -> skarn_protocol::ApprovalDto {
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            if let Some(pending) = state.bootstrap().chat.pending_approval {
                if previous != Some(pending.approval_id.as_str()) {
                    return pending;
                }
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for a new parked approval"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// A mock gateway: one SSE round per `(body marker, response)`, mounted
    /// in the given order (wiremock matches in mount order — mount the most
    /// specific marker first). `expect_hits` arms a hit-count verification
    /// per round (wiremock verifies on drop) — false for turns that are
    /// stopped before their script plays out.
    fn mock_gateway(rounds: Vec<(&str, String)>, expect_hits: bool) -> MockServer {
        crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            for (marker, body) in rounds {
                let mut mock = Mock::given(method("POST"))
                    .and(path("/v1/chat/completions"))
                    .and(body_string_contains(marker.to_owned()))
                    .respond_with(ResponseTemplate::new(200).set_body_string(body));
                if expect_hits {
                    mock = mock.expect(1);
                }
                mock.mount(&server).await;
            }
            server
        })
    }

    /// Wait until the mock gateway has received at least one request — the
    /// stop tests must not race their cancellation against the relay's
    /// first request (the egui tests' synchronization rule).
    fn sync_with_server(server: &MockServer) {
        let deadline = Instant::now() + TEST_TIMEOUT;
        while crate::async_rt::block_on(async { server.received_requests().await })
            .is_none_or(|requests| requests.is_empty())
        {
            assert!(
                Instant::now() < deadline,
                "the request never reached the mock gateway"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Poll the recorded event log until an event matching the predicate
    /// lands (the relays run on tauri::async_runtime's workers; the poll
    /// never blocks the runtime).
    fn wait_for(
        state: &DesktopState,
        predicate: impl Fn(&EventEnvelope<FrontendEvent>) -> bool,
    ) -> Vec<EventEnvelope<FrontendEvent>> {
        let deadline = Instant::now() + TEST_TIMEOUT;
        loop {
            let events = state.events_after(0);
            if events.iter().any(&predicate) {
                return events;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the event; recorded so far:\n{events:#?}"
            );
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// A compact event tag for order assertions.
    fn tag(event: &EventEnvelope<FrontendEvent>) -> String {
        match &event.payload {
            FrontendEvent::AgentStateChanged(dto) => match dto.state {
                AgentPhase::Thinking => "state:thinking".into(),
                AgentPhase::RunningTool => {
                    format!("state:running:{}", dto.tool_name.as_deref().unwrap_or("?"))
                }
                AgentPhase::AwaitingApproval => "state:awaiting".into(),
                AgentPhase::Done => "state:done".into(),
            },
            FrontendEvent::ChatDelta(dto) => format!("delta:{}", dto.text),
            FrontendEvent::ToolCallStarted(dto) => format!("tool_start:{}", dto.tool_name),
            FrontendEvent::ToolResult(dto) => format!("tool_result:{}", dto.call_id),
            FrontendEvent::ApprovalNeeded(dto) => format!("approval:{}", dto.tool_name),
            FrontendEvent::AgentTurnDone(_) => "turn_done".into(),
            FrontendEvent::ChatCompleted(_) => "completed".into(),
            FrontendEvent::ChatFailed(dto) => format!("failed:{}", dto.error.code),
            other => format!("other:{other:?}"),
        }
    }

    fn find_payload<T>(
        events: &[EventEnvelope<FrontendEvent>],
        predicate: impl Fn(&FrontendEvent) -> Option<T> + Copy,
    ) -> T {
        events
            .iter()
            .filter_map(|event| predicate(&event.payload))
            .next_back()
            .expect("the event is in the log")
    }

    /// A raw TCP "gateway" that streams one delta, then stalls — wiremock
    /// cannot hold a body open mid-stream. The thread parks on the socket
    /// until the client cancels and drops it.
    fn stalling_gateway(first_delta: &str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind the stalling gateway");
        let uri = format!("http://{}", listener.local_addr().expect("addr"));
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\ndata: {}\n\n",
            content_chunk(first_delta)
        );
        std::thread::spawn(move || {
            if let Ok((mut socket, _)) = listener.accept() {
                // Drain the request first: closing a Windows socket with
                // unread data sends RST mid-request and the client reports
                // a send failure instead of a stream.
                let mut sink = [0u8; 8192];
                let _ = socket.read(&mut sink);
                let _ = socket.write_all(response.as_bytes());
                let _ = socket.flush();
                // The stall: hold the connection open (this read parks)
                // until the client cancels and drops it.
                let _ = socket.read(&mut sink);
            }
        });
        uri
    }

    // ------------------------------------------------------------------
    // Typed refusals (no key / no workspace / stale envelopes)
    // ------------------------------------------------------------------

    #[test]
    fn send_chat_without_a_key_fails_not_connected() {
        let state = DesktopState::with_settings_no_key(skarn_settings::Settings::default());
        let error = state
            .dispatch(envelope(&state, send_chat("chat-1", "session-1", "hi")))
            .expect_err("no key is a typed refusal");
        assert_eq!(error.code, "not_connected");
        assert!(error.retryable);
        assert!(state.events_after(0).is_empty(), "refusals record nothing");
    }

    #[test]
    fn send_agent_in_scratch_mode_guides_fs_tools_without_raw_error() {
        let app_data_dir = temp_workspace("scratch-mode-agent");
        let settings_path = app_data_dir.join("settings.json");
        let server = mock_gateway(
            vec![
                (
                    "no_project_attached",
                    answer_round_sse("Please attach a project folder first.", 0.001),
                ),
                (
                    "create hello.txt",
                    tool_round_sse(
                        &[("c1", "write_file", r#"{"path":"hello.txt","content":"hi"}"#)],
                        "calling write_file",
                        0.001,
                    ),
                ),
            ],
            true,
        );
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        seed_supported_test_model(&state);
        assert_eq!(state.bootstrap().active_project_path, None);

        state
            .dispatch(envelope(
                &state,
                send_agent("agent-scratch-1", "sess-scratch-1", "create hello.txt"),
            ))
            .expect("agent turn runs cleanly in Scratch mode");
        let events = wait_for(
            &state,
            |event| matches!(&event.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "agent-scratch-1"),
        );
        assert!(events.iter().any(|e| matches!(
            &e.payload,
            FrontendEvent::ToolResult(tr) if tr.is_err && tr.result_summary.contains("no_project_attached")
        )));
        let boot = state.bootstrap();
        let sess = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id.as_str() == "sess-scratch-1")
            .unwrap();
        assert_eq!(sess.project_path, None);
        assert_eq!(sess.project_name, None);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn session_commands_reject_stale_envelopes() {
        for command in [
            send_chat("chat-1", "session-1", "hi"),
            stop_chat("chat-1"),
            send_agent("agent-1", "session-1", "fix it"),
            agent_decision("agent-1", "a-valid-id", DecisionDto::Approve),
        ] {
            let state = DesktopState::with_settings(skarn_settings::Settings::default());
            let base = envelope(&state, command.clone());

            // (1) protocol version mismatch.
            let mut bad = base.clone();
            bad.protocol_version = PROTOCOL_VERSION + 1;
            assert_eq!(
                state.dispatch(bad).expect_err("version mismatch").code,
                "protocol_version_mismatch"
            );

            // (2) stale core instance.
            let mut bad = base.clone();
            bad.core_instance_id =
                Some(skarn_protocol::CoreInstanceId::new("other-core").expect("valid id"));
            assert_eq!(
                state.dispatch(bad).expect_err("stale core").code,
                "stale_core_instance"
            );

            // (3) a foreign workspace id.
            let mut bad = base.clone();
            bad.workspace_id = Some(WorkspaceId::new("a-real-workspace").expect("valid id"));
            assert_eq!(
                state.dispatch(bad).expect_err("stale workspace").code,
                "stale_workspace_or_session"
            );

            // (4) an envelope session that disagrees with the payload's.
            // (Stop/AgentDecision have no payload session: they are refused
            // by the engine instead — the request never existed.)
            let mut bad = base;
            bad.session_id = Some(SessionId::new("another-session").expect("valid id"));
            if matches!(
                command,
                FrontendCommand::SendChat { .. } | FrontendCommand::SendAgent { .. }
            ) {
                assert_eq!(
                    state.dispatch(bad).expect_err("session mismatch").code,
                    "stale_workspace_or_session"
                );
            }
            assert!(state.events_after(0).is_empty());
        }
    }

    #[test]
    fn session_commands_accept_their_envelope_session() {
        // A matching envelope session id passes the guards (the engine's
        // own payload comparison is the next line of defense) — proven by
        // reaching the not_connected refusal instead of a stale envelope.
        let state = DesktopState::with_settings_no_key(skarn_settings::Settings::default());
        let mut accepted = envelope(&state, send_chat("chat-1", "session-1", "hi"));
        accepted.session_id = Some(SessionId::new("session-1").expect("valid id"));
        assert_eq!(
            state
                .dispatch(accepted)
                .expect_err("past the envelope, refused at the key")
                .code,
            "not_connected"
        );
    }

    // ------------------------------------------------------------------
    // SendChat: stream, complete, fail, stop, busy
    // ------------------------------------------------------------------

    #[test]
    fn agent_relay_preserves_prefix_across_intervening_events() {
        for (first, second, expected) in [("sec", "ond", "second"), ("sec", "ret", "[REDACTED]")] {
            let state = DesktopState::with_settings(skarn_settings::Settings::default());
            let log = Arc::new(EventLog::new(state.core_instance_id()));
            let engine = Arc::new(SessionEngine::new(EngineConfig {
                base_url: "http://127.0.0.1:1".into(),
                active_model: None,
                agent: skarn_settings::AgentSettings::default(),
                key_source: ApiKeySource::Fixed(Some("secret".into())),
            }));
            let report = skarn_ai::AgentTurnReport {
                summary: AgentSummary {
                    iterations: 0,
                    tools_used: 0,
                    approved: 0,
                    denied: 0,
                    tokens: 0,
                    cost_usd: 0.0,
                    completed: true,
                },
                end: skarn_ai::TurnEnd::Completed,
                final_message: format!("{first}{second}"),
                conversation: Vec::new(),
                model_id: Some("test-model".into()),
                error_code: None,
                is_auth_error: false,
                http_status: None,
                latest_usage: None,
            };
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send(skarn_ai::AgentEvent::Delta(first.into())).unwrap();
            tx.send(skarn_ai::AgentEvent::State(AgentTurnState::RunningTool(
                "read_file".into(),
            )))
            .unwrap();
            tx.send(skarn_ai::AgentEvent::Delta(second.into())).unwrap();
            tx.send(skarn_ai::AgentEvent::TurnDone(report.clone()))
                .unwrap();
            drop(tx);
            crate::async_rt::block_on(async {
                let join = tokio::spawn(async move { report });
                agent_relay(AgentRelayCtx {
                    log: Arc::clone(&log),
                    engine,
                    request_id: RequestId::new("request-1").unwrap(),
                    session_id: SessionId::new("session-1").unwrap(),
                    turn_id: TurnId::new("turn-1").unwrap(),
                    model_id: "test-model".into(),
                    api_key: "secret".into(),
                    events_rx: rx,
                    join,
                    initial_conv_len: 0,
                    is_cold_start: false,
                    warm_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
                })
                .await;
            });
            let text: String = log
                .events_after(0)
                .into_iter()
                .filter_map(|event| match event.payload {
                    FrontendEvent::ChatDelta(delta) => Some(delta.text),
                    _ => None,
                })
                .collect();
            assert_eq!(text, expected);
        }
    }

    #[test]
    fn agent_relay_keeps_a_key_prefix_across_ordinary_events() {
        // A tool-neutral ordinary event (todos) must not seal a buffered key
        // prefix: the stream resumes and completes the key in one redaction.
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        }));
        let report = skarn_ai::AgentTurnReport {
            summary: AgentSummary {
                iterations: 0,
                tools_used: 0,
                approved: 0,
                denied: 0,
                tokens: 0,
                cost_usd: 0.0,
                completed: true,
            },
            end: skarn_ai::TurnEnd::Completed,
            final_message: "secret".into(),
            conversation: Vec::new(),
            model_id: Some("test-model".into()),
            error_code: None,
            is_auth_error: false,
            http_status: None,
            latest_usage: None,
        };
        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(skarn_ai::AgentEvent::Delta("sec".into())).unwrap();
        tx.send(skarn_ai::AgentEvent::TodosChanged(Vec::new()))
            .unwrap();
        tx.send(skarn_ai::AgentEvent::Delta("ret".into())).unwrap();
        tx.send(skarn_ai::AgentEvent::TurnDone(report.clone()))
            .unwrap();
        drop(tx);
        crate::async_rt::block_on(async {
            let join = tokio::spawn(async move { report });
            agent_relay(AgentRelayCtx {
                log: Arc::clone(&log),
                engine,
                request_id: RequestId::new("request-1").unwrap(),
                session_id: SessionId::new("session-1").unwrap(),
                turn_id: TurnId::new("turn-1").unwrap(),
                model_id: "test-model".into(),
                api_key: "secret".into(),
                events_rx: rx,
                join,
                initial_conv_len: 0,
                is_cold_start: false,
                warm_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            })
            .await;
        });
        let events = log.events_after(0);
        let todos = events
            .iter()
            .position(|event| matches!(event.payload, FrontendEvent::TodosChanged(_)))
            .expect("ordinary event relayed");
        assert!(
            !events[..todos]
                .iter()
                .any(|event| matches!(event.payload, FrontendEvent::ChatDelta(_))),
            "a prefix must not be sealed before the stream resolves"
        );
        let text: String = events
            .into_iter()
            .filter_map(|event| match event.payload {
                FrontendEvent::ChatDelta(delta) => Some(delta.text),
                _ => None,
            })
            .collect();
        assert_eq!(text, "[REDACTED]");
        assert!(!serde_json::to_string(&log.events_after(0))
            .unwrap()
            .contains("secret"));
    }

    #[test]
    fn agent_relay_fails_when_tool_record_cannot_be_persisted() {
        for (tool_event, message) in [
            (
                skarn_ai::AgentEvent::ToolCallStarted(skarn_ai::ToolCall {
                    id: "call-1".into(),
                    name: "read_file".into(),
                    arguments: "{}".into(),
                }),
                "Could not persist tool call; turn stopped.",
            ),
            (
                skarn_ai::AgentEvent::ToolResult(skarn_ai::ToolResult::success("call-1", "result")),
                "Could not persist tool result; turn stopped.",
            ),
        ] {
            let state = DesktopState::with_settings(skarn_settings::Settings::default());
            let log = Arc::new(EventLog::new(state.core_instance_id()));
            let engine = Arc::new(SessionEngine::new(EngineConfig {
                base_url: "http://127.0.0.1:1".into(),
                active_model: None,
                agent: skarn_settings::AgentSettings::default(),
                key_source: ApiKeySource::Fixed(Some("secret".into())),
            }));
            let (tx, rx) = mpsc::unbounded_channel();
            tx.send(tool_event).unwrap();
            drop(tx);
            crate::async_rt::block_on(async {
                let join = tokio::spawn(std::future::pending::<skarn_ai::AgentTurnReport>());
                agent_relay(AgentRelayCtx {
                    log: Arc::clone(&log),
                    engine,
                    request_id: RequestId::new("request-1").unwrap(),
                    session_id: SessionId::new("session-1").unwrap(),
                    turn_id: TurnId::new("turn-1").unwrap(),
                    model_id: "test-model".into(),
                    api_key: "secret".into(),
                    events_rx: rx,
                    join,
                    initial_conv_len: 0,
                    is_cold_start: false,
                    warm_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
                })
                .await;
            });
            let events = log.events_after(0);
            assert!(!events.iter().any(|event| matches!(
                event.payload,
                FrontendEvent::ToolCallStarted(_) | FrontendEvent::ToolResult(_)
            )));
            assert!(events.iter().any(|event| matches!(&event.payload, FrontendEvent::AgentTurnDone(done) if !done.completed && done.end_message == message)));
        }
    }

    #[test]
    fn chat_stream_redacts_a_key_split_across_deltas() {
        let server = mock_gateway(
            vec![(
                "echo",
                sse(&[
                    content_chunk("sk-gw-desktop-"),
                    content_chunk("test-key"),
                    usage_chunk("stop", 1, 1, 0.0),
                ]),
            )],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        state
            .dispatch(envelope(&state, send_chat("chat-1", "session-1", "echo")))
            .unwrap();
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
        let wire = serde_json::to_string(&events).unwrap();
        assert!(!wire.contains("sk-gw-desktop-test-key"));
        assert!(wire.contains("[REDACTED]"));
        let snapshot = serde_json::to_string(&state.bootstrap().chat).unwrap();
        assert!(!snapshot.contains("sk-gw-desktop-test-key"));
    }

    #[test]
    fn send_chat_streams_deltas_and_lands_the_transcript() {
        let server = mock_gateway(
            vec![(
                "list 3 primes",
                sse(&[
                    content_chunk("Hello"),
                    content_chunk(" world"),
                    usage_chunk("stop", 9, 2, 0.0013),
                ]),
            )],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-1", "session-1", "list 3 primes"),
            ))
            .expect("send_chat accepted");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });

        // The wire order: two deltas then the completion, monotonic, all
        // bound to the request and the session.
        assert_eq!(
            events
                .iter()
                .map(tag)
                .filter(|t| !t.starts_with("other:"))
                .collect::<Vec<_>>(),
            vec!["delta:Hello", "delta: world", "completed"]
        );
        assert_eq!(
            events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2, 3]
        );
        for event in &events {
            assert_eq!(
                event.request_id,
                Some(RequestId::new("chat-1").expect("valid id"))
            );
            assert_eq!(
                event.session_id,
                Some(SessionId::new("session-1").expect("valid id"))
            );
        }

        // The deltas share one message id and count 1, 2 within it.
        let deltas: Vec<&ChatDeltaDto> = events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::ChatDelta(dto) => Some(dto),
                _ => None,
            })
            .collect();
        assert_eq!(deltas.len(), 2);
        assert_eq!(deltas[0].message_id, deltas[1].message_id);
        assert_eq!(deltas[0].sequence, 1);
        assert_eq!(deltas[1].sequence, 2);

        // The completion carries the whole text and the receipt's metering.
        let completed = find_payload(&events, |payload| match payload {
            FrontendEvent::ChatCompleted(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(completed.text, "Hello world");
        assert_eq!(completed.total_tokens, 11);
        assert!((completed.cost_usd - 0.0013).abs() < 1e-12);

        // The transcript: one session, auto-titled, user + assistant.
        let chat = state.bootstrap().chat;
        assert_eq!(chat.sessions.len(), 1);
        assert_eq!(chat.sessions[0].title, "List 3 Primes");
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[0].role, MessageRole::User);
        assert_eq!(chat.messages[0].text, "list 3 primes");
        assert_eq!(chat.messages[1].role, MessageRole::Assistant);
        assert_eq!(chat.messages[1].text, "Hello world");
        assert!(chat.active_request_id.is_none(), "the stream ended");
        assert!(chat.pending_approval.is_none());

        // Stopping a finished request is a silent idempotent success.
        state
            .dispatch(envelope(&state, stop_chat("chat-1")))
            .expect("stopping a finished request is fine");
        assert_eq!(state.events_after(0).len(), 3, "no new events");
    }

    #[test]
    fn chat_failure_maps_to_typed_error_and_keeps_the_user_turn() {
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
                .expect(1) // 401 is never retried
                .mount(&server)
                .await;
            server
        });
        let state = DesktopState::with_settings(gateway_settings(server.uri()));

        state
            .dispatch(envelope(&state, send_chat("chat-1", "session-1", "hello?")))
            .expect("send accepted");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatFailed(_))
        });
        let failed = find_payload(&events, |payload| match payload {
            FrontendEvent::ChatFailed(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(failed.error.code, "auth_failed");
        assert!(!failed.error.retryable);
        // The user turn survives for the frontend's Retry.
        let chat = state.bootstrap().chat;
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].text, "hello?");
        // The key never rode an event.
        let json = serde_json::to_string(&events).expect("events serialize");
        assert!(!json.contains("sk-gw-desktop-test-key"));
    }

    #[test]
    fn stop_chat_preserves_the_partial_bubble_silently() {
        let uri = stalling_gateway("Hello ");
        let state = DesktopState::with_settings(gateway_settings(uri));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-1", "session-1", "write a poem"),
            ))
            .expect("send accepted");
        // The first delta lands while the gateway stalls.
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatDelta(_))
        });

        state
            .dispatch(envelope(&state, stop_chat("chat-1")))
            .expect("stop accepted");

        // A user stop is never a ChatError: the partial bubble completes.
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
        assert!(
            events
                .iter()
                .all(|event| !matches!(event.payload, FrontendEvent::ChatFailed(_))),
            "no failure event for a user stop"
        );
        let completed = find_payload(&events, |payload| match payload {
            FrontendEvent::ChatCompleted(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(completed.text, "Hello ");
        // The partial answer is a transcript entry the restart keeps.
        let chat = state.bootstrap().chat;
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "Hello ");
    }

    #[test]
    fn stream_failures_map_to_typed_user_readable_codes() {
        let key = "sk-secret-key";
        let timeout = SkarnError::Net(format!(
            "{}chat stream timed out after 90s",
            skarn_ai::TIMEOUT_MARKER
        ));
        let timeout = to_protocol_error(&timeout, key);
        assert_eq!(timeout.code, "timeout");
        assert!(timeout.retryable);
        assert!(timeout.message.contains("did not answer in time"));
        assert!(
            !timeout.message.contains(key),
            "key leaked: {}",
            timeout.message
        );

        let auth = to_protocol_error(
            &SkarnError::Auth("key invalid or not authorized (HTTP 401)".into()),
            key,
        );
        assert_eq!(auth.code, "auth_failed");
        assert!(!auth.retryable);
        assert!(auth.message.contains("Check the key in Settings"));
        assert!(!auth.message.contains(key));

        let offline = to_protocol_error(
            &SkarnError::Net("cannot reach the AI gateway (https://x): refused".into()),
            key,
        );
        assert_eq!(offline.code, "network_error");
        assert!(offline.retryable);
        assert!(offline.message.contains("internet connection"));

        let down = to_protocol_error(
            &SkarnError::Ai("gateway unavailable (HTTP 503): busy".into()),
            key,
        );
        assert_eq!(down.code, "gateway_unavailable");
        assert!(down.retryable);
        assert!(down.message.contains("temporarily unavailable"));

        let rejected = to_protocol_error(
            &SkarnError::Ai("gateway rejected request (HTTP 400): bad model".into()),
            key,
        );
        assert_eq!(rejected.code, "gateway_error");
        assert!(!rejected.retryable);
        assert!(rejected.message.contains("bad model"));
    }

    #[test]
    fn session_busy_refuses_a_second_stream_without_mutating() {
        // The response stalls server-side: the first stream stays in flight.
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("first question".to_owned()))
                .respond_with(
                    ResponseTemplate::new(200)
                        .set_body_string(sse(&[content_chunk("…"), usage_chunk("stop", 1, 1, 0.0)]))
                        .set_delay(Duration::from_secs(10)),
                )
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let state = DesktopState::with_settings(gateway_settings(server.uri()));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-1", "session-1", "first question"),
            ))
            .expect("first send accepted");
        let error = state
            .dispatch(envelope(
                &state,
                send_chat("chat-2", "session-1", "second question"),
            ))
            .expect_err("the session is busy");
        assert_eq!(error.code, "session_busy");
        assert!(!error.retryable);

        // The refusal never touched the transcript: one user message.
        let chat = state.bootstrap().chat;
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].text, "first question");
        assert_eq!(
            chat.active_request_id.expect("still streaming").as_str(),
            "chat-1"
        );

        // Synchronize before stopping: the first request must have reached
        // the (delayed) mock, or the stop would race it (the egui tests'
        // rule — the relay's request is async).
        sync_with_server(&server);

        // Teardown: stop the stalled stream so the test ends promptly.
        state
            .dispatch(envelope(&state, stop_chat("chat-1")))
            .expect("stop accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
    }

    // ------------------------------------------------------------------
    // SendAgent: the full vertical — tools, approval, decision, turn done
    // ------------------------------------------------------------------

    /// The 3-round script: read NOTES.md (a read tool, auto-runs), write a
    /// line (a diff card — parked until approved), then the final answer.
    fn agent_rounds(new_content: &str) -> Vec<(&'static str, String)> {
        let write_arguments =
            serde_json::json!({ "path": "NOTES.md", "content": new_content }).to_string();
        vec![
            // Round 3 (mount first — its marker only exists once the write
            // result joined the conversation).
            (
                "bytes to",
                sse(&[
                    content_chunk("Done: the line is appended."),
                    usage_chunk("stop", 100, 50, 0.05),
                ]),
            ),
            // Round 2 (the write card round; the request now carries the
            // read result).
            (
                "notes-body-xyz",
                sse(&[
                    fragment_chunk(0, "call_write", "write_file", &write_arguments),
                    usage_chunk("tool_calls", 100, 50, 0.20),
                ]),
            ),
            // Round 1 (only the prompt distinguishes it).
            (
                "append a line",
                sse(&[
                    content_chunk("Reading the notes first."),
                    fragment_chunk(0, "call_read", "read_file", r#"{"path":"NOTES.md"}"#),
                    usage_chunk("tool_calls", 100, 50, 0.10),
                ]),
            ),
        ]
    }

    #[test]
    fn agent_turn_streams_tools_approvals_and_completes() {
        let root = temp_workspace("full-turn");
        let new_content = "notes-body-xyz\nappended line\n";
        let server = mock_gateway(agent_rounds(new_content), true);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("agent-1", "session-1", "append a line"),
            ))
            .expect("send_agent accepted");

        // The card parks; its announcement carries the write's diff.
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ApprovalNeeded(_))
        });
        let approval = find_payload(&events, |payload| match payload {
            FrontendEvent::ApprovalNeeded(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(approval.tool_name, "write_file");
        assert_eq!(approval.path_or_command, "NOTES.md");
        let diff = approval.diff_or_input.expect("a diff for a write card");
        assert!(diff.contains("appended line"));
        // The file is untouched — the card IS the save moment.
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("seeded file"),
            "notes-body-xyz\n"
        );

        // The user approves through the command path.
        state
            .dispatch(envelope(
                &state,
                agent_decision(
                    "agent-1",
                    approval.approval_id.as_str(),
                    DecisionDto::Approve,
                ),
            ))
            .expect("the approval resolves");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        // The exact wire order (the contract the dock renders against).
        assert_eq!(
            events
                .iter()
                .map(tag)
                .filter(|t| !t.starts_with("other:"))
                .collect::<Vec<_>>(),
            vec![
                "state:thinking",
                "delta:Reading the notes first.",
                "state:running:read_file",
                "tool_start:read_file",
                "tool_result:call_read",
                "state:thinking",
                "state:running:write_file",
                "tool_start:write_file",
                "state:awaiting",
                "approval:write_file",
                "state:running:write_file",
                "tool_result:call_write",
                "state:thinking",
                "delta:Done: the line is appended.",
                "state:done",
                "turn_done",
            ]
        );
        // Every event rides the request and the session, one monotonic
        // sequence with no gaps.
        for (index, event) in events.iter().enumerate() {
            assert_eq!(event.sequence, index as u64 + 1);
            assert_eq!(
                event.request_id,
                Some(RequestId::new("agent-1").expect("valid id"))
            );
            assert_eq!(
                event.session_id,
                Some(SessionId::new("session-1").expect("valid id"))
            );
        }

        // The footer: 3 rounds × 150 tokens, the summed cost, 2 tools,
        // 1 approved, the normal exit.
        let done = find_payload(&events, |payload| match payload {
            FrontendEvent::AgentTurnDone(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(done.total_tokens, 450);
        assert!((done.cost_usd - 0.35).abs() < 1e-9);
        assert_eq!(done.num_tools, 2);
        assert_eq!(done.approved, 1);
        assert_eq!(done.denied, 0);
        assert!(done.completed);
        assert_eq!(done.end_message, "agent turn complete");

        // The approval executed for real: the file on disk changed.
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("written file"),
            new_content
        );

        // Single-use: the consumed id can never resolve again.
        let error = state
            .dispatch(envelope(
                &state,
                agent_decision(
                    "agent-1",
                    approval.approval_id.as_str(),
                    DecisionDto::Approve,
                ),
            ))
            .expect_err("the approval was consumed");
        assert_eq!(error.code, "approval_not_pending");

        // The transcript: the user turn + the final answer; no parked card.
        let chat = state.bootstrap().chat;
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[1].text, "Done: the line is appended.");
        assert!(chat.pending_approval.is_none());
        assert!(chat.active_request_id.is_none());

        // The API key never crossed into an event.
        let json = serde_json::to_string(&events).expect("events serialize");
        assert!(!json.contains("sk-gw-desktop-test-key"));

        // Every scripted round was actually hit.
        crate::async_rt::block_on(async {
            server.verify().await;
        });

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_mode_and_todos_ride_the_agent_stream_and_the_chat_snapshot() {
        let root = temp_workspace("plan-hydrate");
        let server = mock_gateway(
            vec![
                // Mounted most specific first: the next request is
                // identified by the previous round's tool result / prompt.
                (
                    "Stored 2 todo(s)",
                    answer_round_sse("Planning is ready.", 0.01),
                ),
                (
                    "PLAN_HYDRATE_PROMPT",
                    tool_round_sse(
                        &[
                            ("call_enter", "enter_plan_mode", "{}"),
                            (
                                "call_todo",
                                "todo_write",
                                r#"{"todos":[{"title":"Audit the router","status":"completed"},{"title":"Write the plan"}]}"#,
                            ),
                        ],
                        "Reading the workspace first.",
                        0.01,
                    ),
                ),
            ],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("plan-h1", "session-plan", "PLAN_HYDRATE_PROMPT"),
            ))
            .expect("send_agent accepted");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        // The live events are additive and carry the stored state.
        assert!(events.iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::PlanStateChanged(dto) if dto.phase == PlanPhaseDto::Planning
        )));
        let todos = find_payload(&events, |payload| match payload {
            FrontendEvent::TodosChanged(dto) => Some(dto.todos.clone()),
            _ => None,
        });
        assert_eq!(todos.len(), 2);
        assert_eq!(todos[0].title, "Audit the router");
        assert_eq!(todos[0].status, TodoStatusDto::Completed);

        // Hydration: the bootstrap snapshot is the source of truth after a
        // reload — the session carries the phase and the same stored list.
        let chat = state.bootstrap().chat;
        let session = chat.sessions.first().expect("the session exists");
        assert_eq!(session.plan_phase, PlanPhaseDto::Planning);
        assert_eq!(session.todos.len(), 2);
        assert_eq!(session.todos[1].title, "Write the plan");
        assert_eq!(session.todos[1].status, TodoStatusDto::Pending);
        assert!(session.plan.is_none(), "no plan was approved yet");
        // The tool results are real: entering plan mode and storing todos
        // succeeded, and the write tools were never called.
        let final_state = state.bootstrap().chat;
        assert!(final_state.pending_approval.is_none());

        crate::async_rt::block_on(async {
            server.verify().await;
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plan_card_revise_keeps_planning_then_approval_flips_and_writes_still_card() {
        let root = temp_workspace("plan-revise-approve");
        let plan_args = r#"{"summary":"Make the file","plan":["Inspect","Write","Verify"]}"#;
        let server = mock_gateway(
            vec![
                ("wrote 8 bytes", answer_round_sse("Done.", 0.01)),
                (
                    "plan approved",
                    tool_round_sse(
                        &[(
                            "call_write",
                            "write_file",
                            r#"{"path":"made.txt","content":"approved"}"#,
                        )],
                        "Executing the approved plan.",
                        0.01,
                    ),
                ),
                (
                    "asked to revise the plan",
                    tool_round_sse(
                        &[("call_exit_2", "exit_plan_mode", plan_args)],
                        "Revising the plan.",
                        0.01,
                    ),
                ),
                (
                    "PLAN_FLOW_PROMPT",
                    tool_round_sse(
                        &[
                            ("call_enter", "enter_plan_mode", "{}"),
                            ("call_exit", "exit_plan_mode", plan_args),
                        ],
                        "Planning first.",
                        0.01,
                    ),
                ),
            ],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("plan-a", "session-approve", "PLAN_FLOW_PROMPT"),
            ))
            .expect("send_agent accepted");

        // First card: the plan, with its steps on the parked approval slot
        // (so a reload can rebuild the same card).
        let first = wait_for_new_approval(&state, None);
        assert_eq!(first.summary, "exit_plan_mode Make the file");
        let plan = first.plan.expect("the parked card carries the plan");
        assert_eq!(plan.steps, ["Inspect", "Write", "Verify"]);
        assert!(!first.can_approve_all_this_turn);

        // Revise: the turn continues in plan mode and proposes again.
        state
            .dispatch(envelope(
                &state,
                agent_decision("plan-a", first.approval_id.as_str(), DecisionDto::Revise),
            ))
            .expect("revise resolves the card");
        let second = wait_for_new_approval(&state, Some(first.approval_id.as_str()));
        assert_eq!(
            plan_phase(&state, "session-approve"),
            PlanPhaseDto::Planning
        );

        // Approve: execution, with the approved plan stored and its steps
        // seeded as todos.
        state
            .dispatch(envelope(
                &state,
                agent_decision("plan-a", second.approval_id.as_str(), DecisionDto::Approve),
            ))
            .expect("approve resolves the plan");
        let third = wait_for_new_approval(&state, Some(second.approval_id.as_str()));
        assert_eq!(third.summary, "write_file made.txt");
        let session = state
            .bootstrap()
            .chat
            .sessions
            .into_iter()
            .find(|session| session.session_id.as_str() == "session-approve")
            .expect("session");
        assert_eq!(session.plan_phase, PlanPhaseDto::Executing);
        assert_eq!(session.plan.expect("approved plan").steps.len(), 3);
        assert_eq!(session.todos.len(), 3);
        // The plan approval never wrote the file; its own card is the save.
        assert!(!root.join("made.txt").exists());

        state
            .dispatch(envelope(
                &state,
                agent_decision("plan-a", third.approval_id.as_str(), DecisionDto::Approve),
            ))
            .expect("approve the write");

        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        assert_eq!(
            std::fs::read_to_string(root.join("made.txt")).expect("written file"),
            "approved"
        );

        crate::async_rt::block_on(async {
            server.verify().await;
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    fn plan_phase(state: &DesktopState, session_id: &str) -> PlanPhaseDto {
        state
            .bootstrap()
            .chat
            .sessions
            .into_iter()
            .find(|session| session.session_id.as_str() == session_id)
            .expect("session")
            .plan_phase
    }

    #[test]
    fn auto_mode_applies_file_writes_without_an_approval_card() {
        let root = temp_workspace("auto-mode");
        let new_content = "notes-body-xyz\nauto-applied line\n";
        let server = mock_gateway(agent_rounds(new_content), true);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));
        state.sessions().live_trust().set_trusted(true);

        let mut command = send_agent("agent-auto", "session-auto", "append a line");
        if let FrontendCommand::SendAgent { request, .. } = &mut command {
            request.mode = AgentModeDto::Auto;
        }
        state
            .dispatch(envelope(&state, command))
            .expect("send_agent accepted");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        // No card was ever parked for the write.
        assert!(
            !events
                .iter()
                .any(|event| matches!(event.payload, FrontendEvent::ApprovalNeeded(_))),
            "auto mode must not emit an approval card"
        );
        let done = find_payload(&events, |payload| match payload {
            FrontendEvent::AgentTurnDone(dto) => Some(dto.clone()),
            _ => None,
        });
        assert!(done.completed);
        assert_eq!(done.approved, 1, "the auto-applied write is counted");
        assert_eq!(done.denied, 0);

        // The write executed for real.
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("written file"),
            new_content
        );

        crate::async_rt::block_on(async {
            server.verify().await;
        });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn approval_mismatch_keeps_the_card_parked() {
        let root = temp_workspace("mismatch");
        let new_content = "notes-body-xyz\nappended line\n";
        let server = mock_gateway(agent_rounds(new_content), true);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("agent-1", "session-1", "append a line"),
            ))
            .expect("send_agent accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ApprovalNeeded(_))
        });
        let approval = find_payload(&events, |payload| match payload {
            FrontendEvent::ApprovalNeeded(dto) => Some(dto.clone()),
            _ => None,
        });

        // A decision naming a different id is refused — and the real card
        // stays parked (not consumed).
        let error = state
            .dispatch(envelope(
                &state,
                agent_decision("agent-1", "not-the-approval", DecisionDto::Deny),
            ))
            .expect_err("the ids do not line up");
        assert_eq!(error.code, "approval_mismatch");
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("seeded file"),
            "notes-body-xyz\n",
            "a mismatched decision executes nothing"
        );

        // The matching decision still resolves afterwards.
        state
            .dispatch(envelope(
                &state,
                agent_decision(
                    "agent-1",
                    approval.approval_id.as_str(),
                    DecisionDto::Approve,
                ),
            ))
            .expect("the real approval resolves");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("written file"),
            new_content
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn stop_chat_mid_agent_turn_ends_it_stopped_by_user() {
        let root = temp_workspace("stop-mid-turn");
        let new_content = "notes-body-xyz\nappended line\n";
        let server = mock_gateway(agent_rounds(new_content), false);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("agent-1", "session-1", "append a line"),
            ))
            .expect("send_agent accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ApprovalNeeded(_))
        });

        // StopChat routes to the agent turn too (one stop story): the loop
        // ends without the write ever executing.
        state
            .dispatch(envelope(&state, stop_chat("agent-1")))
            .expect("stop accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        let done = find_payload(&events, |payload| match payload {
            FrontendEvent::AgentTurnDone(dto) => Some(dto.clone()),
            _ => None,
        });
        assert!(!done.completed);
        assert_eq!(done.end_message, "agent turn stopped by user");
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("seeded file"),
            "notes-body-xyz\n",
            "a stopped turn never writes"
        );
        // No card stays parked for a dead turn.
        assert!(state.bootstrap().chat.pending_approval.is_none());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn explore_mode_arms_the_read_only_manifest() {
        let root = temp_workspace("explore");
        // One tool round (a read), then the answer.
        let server = mock_gateway(
            vec![
                (
                    "NOTES.md (lines",
                    sse(&[
                        content_chunk("The notes are read."),
                        usage_chunk("stop", 100, 50, 0.05),
                    ]),
                ),
                (
                    "explore the notes",
                    sse(&[
                        fragment_chunk(0, "call_read", "read_file", r#"{"path":"NOTES.md"}"#),
                        usage_chunk("tool_calls", 100, 50, 0.10),
                    ]),
                ),
            ],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        let mut command = send_agent("agent-1", "session-1", "explore the notes");
        if let FrontendCommand::SendAgent { request, .. } = &mut command {
            request.mode = AgentModeDto::ReadOnly;
        }
        state
            .dispatch(envelope(&state, command))
            .expect("send_agent accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        // The manifest the loop armed carries only read-only tools: the
        // model cannot even request a side effect.
        let requests = crate::async_rt::block_on(async { server.received_requests().await })
            .expect("the two rounds were recorded");
        assert_eq!(requests.len(), 2, "two rounds");
        for request in &requests {
            let body: serde_json::Value =
                serde_json::from_slice(&request.body).expect("request body is JSON");
            let tools: Vec<&str> = body["tools"]
                .as_array()
                .expect("the manifest rides every request")
                .iter()
                .map(|tool| tool["function"]["name"].as_str().expect("named tool"))
                .collect();
            assert!(tools.contains(&"read_file"), "read tools armed: {tools:?}");
            for side_effect in ["write_file", "edit_file", "delete_file", "bash"] {
                assert!(
                    !tools.contains(&side_effect),
                    "explore mode never arms {side_effect}: {tools:?}"
                );
            }
        }

        let _ = std::fs::remove_dir_all(&root);
    }

    // ------------------------------------------------------------------
    // The boot probe (the model picker's data path)
    // ------------------------------------------------------------------

    #[test]
    fn stale_boot_probe_cannot_disconnect_a_new_connection() {
        crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            let state = DesktopState::with_settings(gateway_settings(server.uri()));
            let engine = state.sessions();
            let probe = engine.connect_probe(state.event_log());
            tokio::pin!(probe);
            tokio::select! {
                biased;
                _ = &mut probe => panic!("probe finished before the request was sent"),
                _ = std::future::ready(()) => {}
            }
            engine.set_connection(ConnectionStatus::Connected);
            assert!(!probe.await);
            assert_eq!(engine.connection(), ConnectionStatus::Connected);
            assert!(state.events_after(0).is_empty());
        });
    }

    #[test]
    fn boot_probe_announces_models_and_connection() {
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .and(header("authorization", "Bearer sk-gw-desktop-test-key"))
                .respond_with(ResponseTemplate::new(200).set_body_json(
                    serde_json::json!({ "object": "list", "data": [
                        {
                            "id": "glm-5.3", "display_name": "GLM 5.3",
                            "context_window": 200000,
                            "price_per_1k_input": 0.01, "price_per_1k_output": 0.03,
                            "supports_streaming": true, "supports_tools": true,
                            "family": "glm"
                        }
                    ]}),
                ))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let state = DesktopState::with_settings(gateway_settings(server.uri()));

        crate::async_rt::block_on(async {
            state.sessions().connect_probe(state.event_log()).await;
        });

        let events = state.events_after(0);
        assert_eq!(events.len(), 2);
        assert!(matches!(events[0].payload, FrontendEvent::ModelsChanged(_)));
        assert!(matches!(
            events[1].payload,
            FrontendEvent::SkarnStatusChanged(_)
        ));
        let boot = state.bootstrap();
        assert_eq!(boot.connection, ConnectionStatus::Connected);
        assert_eq!(boot.models.len(), 1);
        assert_eq!(boot.models[0].display_name, "GLM 5.3");
        // The catalog feeds model resolution: a catalog hit carries the
        // context window (the caps' source).
        assert_eq!(
            state
                .sessions()
                .resolve_model_for_test(Some("glm-5.3"))
                .expect("catalog model resolves")
                .context_window,
            Some(200_000)
        );
    }

    // ------------------------------------------------------------------
    // Phase 9 session slice — todos, new/switch isolation, retry
    // ------------------------------------------------------------------

    fn session_command(command: FrontendCommand) -> FrontendCommand {
        command
    }

    fn new_session_command() -> FrontendCommand {
        session_command(FrontendCommand::NewSession)
    }

    fn switch_session_command(session: &str) -> FrontendCommand {
        FrontendCommand::SwitchSession {
            session_id: SessionId::new(session).expect("valid id"),
        }
    }

    fn delete_session_command(session: &str) -> FrontendCommand {
        FrontendCommand::DeleteSession {
            session_id: SessionId::new(session).expect("valid id"),
            cleanup_worktree: false,
            force_worktree: false,
        }
    }

    fn retry_command(session: &str, message: MessageId) -> FrontendCommand {
        FrontendCommand::RetryMessage {
            session_id: SessionId::new(session).expect("valid id"),
            message_id: message,
        }
    }

    fn messages_for(
        snapshot: &skarn_protocol::BootstrapState,
        session: &str,
    ) -> Vec<skarn_protocol::MessageDto> {
        snapshot
            .chat
            .messages
            .iter()
            .filter(|message| message.session_id.as_str() == session)
            .cloned()
            .collect()
    }

    #[test]
    fn manage_todo_stores_session_scoped_todos_and_hydrates_the_chat_state() {
        let root = temp_workspace("todos");
        // Round 1: the model writes a plan. Round 2: the tool result is in the
        // request body, so that marker only matches after the store.
        let server = mock_gateway(
            vec![
                (
                    "Stored 2 todo(s)",
                    sse(&[
                        content_chunk("The plan is stored."),
                        usage_chunk("stop", 10, 5, 0.01),
                    ]),
                ),
                (
                    "plan the work",
                    sse(&[
                        fragment_chunk(
                            0,
                            "call_todo",
                            "manage_todo",
                            r#"{"todos":[
                                {"id":"t1","text":"inspect the router","status":"completed"},
                                {"id":"t2","text":"store the todos","status":"in_progress"}
                            ]}"#,
                        ),
                        usage_chunk("tool_calls", 10, 5, 0.01),
                    ]),
                ),
            ],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("agent-todo", "session-todo", "plan the work"),
            ))
            .expect("send_agent accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        // The live announcement carries the stored list (not the raw args).
        let changed = find_payload(&events, |payload| match payload {
            FrontendEvent::TodosChanged(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(changed.session_id.as_str(), "session-todo");
        assert_eq!(changed.todos.len(), 2);
        assert_eq!(changed.todos[0].id, "t1");
        assert_eq!(
            changed.todos[0].status,
            skarn_protocol::TodoStatusDto::Completed
        );
        assert_eq!(changed.todos[1].title, "store the todos");

        // The bootstrap (the hydrate path) carries the same list, both on
        // the active session and per session.
        let chat = state.bootstrap().chat;
        assert_eq!(
            chat.active_session_id.expect("active").as_str(),
            "session-todo"
        );
        assert_eq!(chat.todos.len(), 2);
        assert_eq!(
            chat.todos[1].status,
            skarn_protocol::TodoStatusDto::InProgress
        );
        let session = chat
            .sessions
            .iter()
            .find(|session| session.session_id.as_str() == "session-todo")
            .expect("the session is listed");
        assert_eq!(session.todos.len(), 2);

        // New sessions start empty; switching back restores the same list.
        state
            .dispatch(envelope(&state, new_session_command()))
            .expect("new session");
        let fresh = state.bootstrap().chat;
        assert_eq!(fresh.todos.len(), 0, "todos are session-scoped");
        let fresh_id = fresh.active_session_id.expect("new session active");
        assert_ne!(fresh_id.as_str(), "session-todo");

        state
            .dispatch(envelope(&state, switch_session_command("session-todo")))
            .expect("switch back");
        let back = state.bootstrap().chat;
        assert_eq!(
            back.active_session_id.expect("active").as_str(),
            "session-todo"
        );
        assert_eq!(back.todos.len(), 2);
        assert_eq!(back.todos[0].title, "inspect the router");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn new_and_switch_sessions_keep_independent_transcripts() {
        let server = mock_gateway(
            vec![(
                "session A",
                sse(&[content_chunk("answer A"), usage_chunk("stop", 1, 1, 0.0)]),
            )],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        let root = tempfile::tempdir().unwrap();
        state
            .sessions()
            .set_workspace_root(Some(root.path().to_path_buf()));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-a", "session-a", "session A"),
            ))
            .expect("send accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
        assert_eq!(messages_for(&state.bootstrap(), "session-a").len(), 2);

        // NewSession is a real, empty session; A's transcript stays with A.
        state
            .dispatch(envelope(&state, new_session_command()))
            .expect("new session");
        let created = state.bootstrap();
        let new_id = created.chat.active_session_id.clone().expect("active");
        assert_ne!(new_id.as_str(), "session-a");
        assert!(messages_for(&created, new_id.as_str()).is_empty());
        assert_eq!(messages_for(&created, "session-a").len(), 2);
        // The transition emitted the hydrate snapshot.
        assert!(state.events_after(0).iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BootstrapState(snapshot)
                if snapshot.chat.active_session_id.as_ref() == Some(&new_id)
        )));

        // Switching back returns A's own transcript and marks A active.
        state
            .dispatch(envelope(&state, switch_session_command("session-a")))
            .expect("switch back");
        let back = state.bootstrap();
        assert_eq!(
            back.chat
                .active_session_id
                .as_ref()
                .expect("active")
                .as_str(),
            "session-a"
        );
        assert_eq!(messages_for(&back, "session-a").len(), 2);
        assert!(messages_for(&back, new_id.as_str()).is_empty());

        // An unknown id is refused, never created implicitly.
        let error = state
            .dispatch(envelope(&state, switch_session_command("no-such-session")))
            .expect_err("unknown session");
        assert_eq!(error.code, "session_not_found");
        assert_eq!(
            state
                .bootstrap()
                .chat
                .active_session_id
                .expect("active")
                .as_str(),
            "session-a",
            "a refused switch changes nothing"
        );
    }

    #[test]
    fn delete_session_removes_open_and_disk_only_sessions_and_refreshes_bootstrap() {
        let root = temp_workspace("delete-session");
        seed_session_store(&root, "sess-open");
        seed_session_store(&root, "sess-disk");
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        engine.set_workspace_root(Some(root.clone()));
        let open = SessionId::new("sess-open").expect("id");
        engine.switch_session(&open).expect("open the session");

        let before = state.bootstrap();
        assert!(before
            .agent_sessions
            .iter()
            .any(|session| session.session_id.as_str() == "sess-disk"));

        // A disk-only durable session is not in the dock, but delete still
        // removes its store and the next bootstrap no longer offers it.
        state
            .dispatch(envelope(&state, delete_session_command("sess-disk")))
            .expect("delete disk-only");
        assert!(!root.join(".skarn/agent-sessions/sess-disk").exists());
        let after_disk = state.bootstrap();
        assert!(!after_disk
            .agent_sessions
            .iter()
            .any(|session| session.session_id.as_str() == "sess-disk"));
        assert!(after_disk
            .chat
            .sessions
            .iter()
            .any(|session| session.session_id.as_str() == "sess-open"));

        // Deleting the open durable session removes both the tab and its
        // transcript, and leaves no stale active id behind.
        state
            .dispatch(envelope(&state, delete_session_command("sess-open")))
            .expect("delete open");
        assert!(!root.join(".skarn/agent-sessions/sess-open").exists());
        let after_open = state.bootstrap();
        assert!(after_open.chat.sessions.is_empty());
        assert!(after_open.agent_sessions.is_empty());
        assert!(after_open.chat.active_session_id.is_none());
        assert!(state.events_after(0).iter().any(|event| matches!(
            &event.payload,
            FrontendEvent::BootstrapState(snapshot)
                if snapshot.chat.sessions.is_empty() && snapshot.agent_sessions.is_empty()
        )));

        // A fresh DesktopState pointed at the same workspace must not resurrect either session.
        let reloaded = DesktopState::with_settings(skarn_settings::Settings::default());
        reloaded.sessions().set_workspace_root(Some(root.clone()));
        assert!(reloaded.bootstrap().agent_sessions.is_empty());
        assert!(reloaded.bootstrap().chat.sessions.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn delete_session_keeps_a_non_active_tab_and_selects_a_real_replacement() {
        let root = temp_workspace("delete-active");
        for id in ["sess-a", "sess-b", "sess-c", "sess-disk"] {
            seed_session_store(&root, id);
        }
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        engine.set_workspace_root(Some(root.clone()));
        let a = SessionId::new("sess-a").expect("id");
        let b = SessionId::new("sess-b").expect("id");
        let c = SessionId::new("sess-c").expect("id");
        let disk = SessionId::new("sess-disk").expect("id");
        engine.switch_session(&a).expect("open a");
        engine.switch_session(&b).expect("open b");
        engine.switch_session(&c).expect("open c");

        // Deleting another tab must not yank the user's active selection.
        engine.delete_session(&a).expect("delete a");
        engine.delete_session(&disk).expect("delete disk-only");
        let active = state.bootstrap().chat;
        assert_eq!(
            active
                .active_session_id
                .as_ref()
                .expect("still active")
                .as_str(),
            "sess-c"
        );
        assert_eq!(
            active
                .sessions
                .iter()
                .map(|session| session.session_id.as_str())
                .collect::<Vec<_>>(),
            vec!["sess-b", "sess-c"]
        );

        // Deleting the active tab selects a real remaining session, not a
        // synthetic row and not the stale id.
        engine.delete_session(&c).expect("delete c");
        let remaining = state.bootstrap().chat;
        assert_eq!(
            remaining
                .active_session_id
                .as_ref()
                .expect("b replaces c")
                .as_str(),
            "sess-b"
        );
        assert_eq!(remaining.sessions.len(), 1);
        assert_eq!(remaining.sessions[0].session_id.as_str(), "sess-b");

        engine.delete_session(&b).expect("delete b");
        assert!(state.bootstrap().chat.active_session_id.is_none());
        assert!(state.bootstrap().chat.sessions.is_empty());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn delete_session_refuses_a_live_turn_without_removing_anything() {
        let uri = stalling_gateway("delete-live ");
        let state = DesktopState::with_settings(gateway_settings(uri));
        let root = tempfile::tempdir().unwrap();
        state
            .sessions()
            .set_workspace_root(Some(root.path().to_path_buf()));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-delete", "session-delete", "stay live"),
            ))
            .expect("send accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatDelta(_))
        });

        let error = state
            .dispatch(envelope(&state, delete_session_command("session-delete")))
            .expect_err("a live turn refuses delete");
        assert_eq!(error.code, "session_busy");
        let chat = state.bootstrap().chat;
        assert!(chat
            .sessions
            .iter()
            .any(|session| session.session_id.as_str() == "session-delete"));
        assert_eq!(
            chat.active_session_id
                .as_ref()
                .expect("still active")
                .as_str(),
            "session-delete"
        );

        state
            .dispatch(envelope(&state, stop_chat("chat-delete")))
            .expect("stop accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
    }

    #[test]
    fn switch_and_new_preserve_a_live_turn() {
        let uri = stalling_gateway("first ");
        let state = DesktopState::with_settings(gateway_settings(uri));
        let root = tempfile::tempdir().unwrap();
        state
            .sessions()
            .set_workspace_root(Some(root.path().to_path_buf()));

        state
            .dispatch(envelope(
                &state,
                send_chat("chat-live", "session-live", "stay live"),
            ))
            .expect("send accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatDelta(_))
        });

        state
            .dispatch(envelope(&state, new_session_command()))
            .expect("new session does not cancel another session's turn");
        assert_ne!(
            state.bootstrap().chat.active_session_id.unwrap().as_str(),
            "session-live"
        );
        state
            .dispatch(envelope(&state, switch_session_command("session-live")))
            .expect("switch returns to the live turn");
        assert_eq!(
            state.bootstrap().chat.active_request_id.unwrap().as_str(),
            "chat-live"
        );

        state
            .dispatch(envelope(&state, stop_chat("chat-live")))
            .expect("stop accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
    }

    #[test]
    fn retry_truncates_the_failed_tail_and_dispatches_once() {
        // The first attempt fails at the gateway (401 is never retried).
        let failing = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("retry me"))
                .respond_with(ResponseTemplate::new(401).set_body_string("unauthorized"))
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        let state = DesktopState::with_settings(gateway_settings(failing.uri()));
        state
            .dispatch(envelope(
                &state,
                send_chat("chat-first", "session-retry", "retry me"),
            ))
            .expect("send accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatFailed(_))
        });
        assert_eq!(
            find_payload(&events, |payload| match payload {
                FrontendEvent::ChatFailed(dto) => Some(dto.error.code.clone()),
                _ => None,
            }),
            "auth_failed"
        );
        let failed = state.bootstrap();
        let user_message = messages_for(&failed, "session-retry")
            .into_iter()
            .find(|message| message.role == MessageRole::User)
            .expect("the user turn survives a failure");
        assert_eq!(messages_for(&failed, "session-retry").len(), 1);

        // The retry re-dispatches the same content exactly once against the
        // healthy gateway.
        let success = mock_gateway(
            vec![(
                "retry me",
                sse(&[
                    content_chunk("answer on retry"),
                    usage_chunk("stop", 2, 3, 0.0),
                ]),
            )],
            true,
        );
        state.sessions().set_base_url(success.uri());
        state
            .dispatch(envelope(
                &state,
                retry_command("session-retry", user_message.message_id.clone()),
            ))
            .expect("retry accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
        assert_eq!(
            find_payload(&events, |payload| match payload {
                FrontendEvent::ChatCompleted(dto) => Some(dto.text.clone()),
                _ => None,
            }),
            "answer on retry"
        );
        crate::async_rt::block_on(async { success.verify().await });

        // Truncation: one user turn, then the retried answer — no duplicate
        // user bubble, no leftover failed bubble.
        let after = state.bootstrap();
        let transcript = messages_for(&after, "session-retry");
        assert_eq!(transcript.len(), 2, "{transcript:#?}");
        assert_eq!(transcript[0].role, MessageRole::User);
        assert_eq!(transcript[0].text, "retry me");
        assert_eq!(transcript[1].role, MessageRole::Assistant);
        assert_eq!(transcript[1].text, "answer on retry");
        assert!(after.chat.active_request_id.is_none());

        // The old user id is gone (it was re-created), and an assistant id
        // is not a retry target.
        let error = state
            .dispatch(envelope(
                &state,
                retry_command("session-retry", user_message.message_id),
            ))
            .expect_err("the old id was truncated");
        assert_eq!(error.code, "unknown_message");
        let error = state
            .dispatch(envelope(
                &state,
                retry_command("session-retry", transcript[1].message_id.clone()),
            ))
            .expect_err("only user messages retry");
        assert_eq!(error.code, "not_a_user_message");
        let error = state
            .dispatch(envelope(
                &state,
                retry_command(
                    "session-retry",
                    MessageId::new("no-such-message").expect("valid id"),
                ),
            ))
            .expect_err("unknown id");
        assert_eq!(error.code, "unknown_message");
    }

    #[test]
    fn retry_is_refused_during_a_live_turn() {
        let uri = stalling_gateway("partial ");
        let state = DesktopState::with_settings(gateway_settings(uri));
        state
            .dispatch(envelope(
                &state,
                send_chat("chat-live", "session-live", "stay live"),
            ))
            .expect("send accepted");
        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatDelta(_))
        });
        let live_user = events
            .iter()
            .find(|event| matches!(event.payload, FrontendEvent::ChatDelta(_)))
            .and_then(|_| {
                state
                    .bootstrap()
                    .chat
                    .messages
                    .into_iter()
                    .find(|message| message.role == MessageRole::User)
            })
            .expect("the live user turn");
        let error = state
            .dispatch(envelope(
                &state,
                retry_command("session-live", live_user.message_id),
            ))
            .expect_err("a live turn cannot retry");
        assert_eq!(error.code, "session_busy");
        state
            .dispatch(envelope(&state, stop_chat("chat-live")))
            .expect("stop accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ChatCompleted(_))
        });
    }

    // ------------------------------------------------------------------
    // The approval card body mapping (the WorkflowCard's data path)
    // ------------------------------------------------------------------

    #[test]
    fn approval_body_maps_the_workflow_card_to_the_confirmation_payload() {
        let card = ApprovalCard::Workflow {
            name: "repo-audit".into(),
            script: "phase('scan');\nawait world.run('cargo', ['test']);\n".into(),
            commands: vec!["cargo test".into(), "git status".into()],
            max_cost_usd: 2.5,
        };

        let (path_or_command, diff_or_input, workflow) = approval_body(&card);
        // The header target stays the workflow name; the script is NOT a diff.
        assert_eq!(path_or_command, "repo-audit");
        assert!(diff_or_input.is_none());
        // `tool_name` stays `run_workflow` so the frontend routes the card.
        assert_eq!(fallback_tool_name(&card), "run_workflow");

        let workflow = workflow.expect("a workflow card carries the payload");
        assert_eq!(workflow.name, "repo-audit");
        assert_eq!(
            workflow.script,
            "phase('scan');\nawait world.run('cargo', ['test']);\n"
        );
        assert_eq!(workflow.commands, vec!["cargo test", "git status"]);
        assert_eq!(workflow.max_cost_usd, 2.5);
    }

    #[test]
    fn approval_body_leaves_non_workflow_cards_unchanged() {
        let (path, diff, workflow) = approval_body(&ApprovalCard::Diff {
            path: "NOTES.md".into(),
            diff: "+line\n".into(),
        });
        assert_eq!(path, "NOTES.md");
        assert_eq!(diff.as_deref(), Some("+line\n"));
        assert!(workflow.is_none());

        let (path, diff, workflow) = approval_body(&ApprovalCard::Delete {
            path: "NOTES.md".into(),
        });
        assert_eq!(path, "NOTES.md");
        assert!(diff.is_none());
        assert!(workflow.is_none());

        let (command, diff, workflow) = approval_body(&ApprovalCard::Command {
            command: "cargo test".into(),
        });
        assert_eq!(command, "cargo test");
        assert!(diff.is_none());
        assert!(workflow.is_none());
        assert_eq!(
            fallback_tool_name(&ApprovalCard::Command {
                command: "cargo test".into()
            }),
            "bash"
        );
    }

    // ------------------------------------------------------------------
    // The system prompt's editor context (path/language/selection/dirty —
    // never the file text)
    // ------------------------------------------------------------------

    fn agent_payload(editor_context: Option<EditorContextDto>) -> AgentRequestDto {
        AgentRequestDto {
            session_id: SessionId::new("session-1").expect("valid id"),
            prompt: "do the thing".into(),
            model_id: Some("test-model".into()),
            mode: AgentModeDto::Review,
            reasoning_effort: None,
            system_instructions: None,
            temperature: None,
            editor_context,
            attachments: Vec::new(),
            context_mentions: Vec::new(),
        }
    }

    #[test]
    fn system_prompt_includes_editor_context() {
        let payload = agent_payload(Some(EditorContextDto {
            path: "crates/skarn-ai/src/agent/turn.rs".into(),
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
        }));

        let prompt = system_prompt(&payload, Path::new("C:/repo"), "");
        assert!(
            prompt.contains("Active file (workspace-relative): crates/skarn-ai/src/agent/turn.rs")
        );
        assert!(prompt.contains("Language: rust"));
        // 0-based protocol coordinates print 1-based, like `read_file` does.
        assert!(prompt.contains("Selection: 7:1-7:14"));
        assert!(prompt.contains("Status: has unsaved edits"));
        assert!(prompt.contains("do not claim to have read a file you have not read in this turn"));
    }

    #[test]
    fn system_prompt_without_editor_context_is_unchanged() {
        let payload = agent_payload(None);

        let prompt = system_prompt(&payload, Path::new("C:/repo"), "");
        assert!(!prompt.contains("Editor context"));

        // Today's prompt, hard-coded: root `C:/repo`, execute mode, standard
        // depth, no custom instructions, and the empty editor slot.
        let date_line = skarn_ai::current_local_date_line(local_utc_offset_minutes());
        let expected = format!(
            "You are Skarn, a senior autonomous coding agent in Skarn.\n\
             Operating System: Windows. Shell: PowerShell.\n\
             {date_line}\n\
             Workspace Root: {}\n\
             Available tools: read_file, list_dir, fuzzy_find, search_files, write_file, edit_file, delete_file, bash, web_search, web_fetch, run_workflow, enter_plan_mode, exit_plan_mode, todo_read, todo_write, spawn_subagent, wait, send_message, ask_user_question.\n\
             Instructions:\n\
             1. Inspect & Act: Use `list_dir`, `fuzzy_find`, `search_files`, and `read_file` to inspect raw source before concluding or editing; use `write_file`, `edit_file`, or `delete_file` to apply requested code changes rather than only describing them. Re-read after a failed edit rather than guessing. {}\n\
             2. Silent Routine Tooling: Do not emit narration prose (e.g. \"I'll search for...\" or \"Let me fetch...\") before routine read/search calls—Skarn's tool rail already tracks execution.\n\
             3. Planning & Todos: Track complex work with `todo_write` and `todo_read`. For non-trivial changes, call `enter_plan_mode`, explore read-only, then propose the plan with `exit_plan_mode` (writes, deletes, bash, and workflows stay blocked until approved, and each write still uses its own diff card).\n\
             4. Verification-First Engineering: Prefer raw source inspection over speculation. Validate code changes and state the concrete verification check (test, build, typecheck, or runtime command) that confirms the result.\n\
             5. Subagents: Use `spawn_subagent` for bounded independent tasks with a short `name` (labels the child session and title-bar pet). Fan out with `background: true` in one round, then collect via `wait`. Default policy is read-only; use `full` only for delegated edits (children cannot spawn children, and writes/bash still require individual approval).\n\
             6. Direct Senior Tone: Lead immediately with the concrete answer, diagnosis, or result. Omit sycophantic openers and filler closers (e.g. \"What would you like me to do with it?\") unless genuinely blocked on missing input.\n\
             7. Editorial Structure: Use clean Markdown headings, proper bullet/numbered lists, Markdown tables for multi-option comparisons, blockquotes for callouts, and inline code spans for file paths, symbols, and commands.\n\
             8. Copy-Paste Output Blocks: Always emit copyable code, terminal commands, configs, or reusable prompts inside fenced code blocks with an explicit language tag (`powershell`, `bash`, `rust`, `ts`, `json`, `markdown`, `text`, etc.). For multi-file or multi-step outputs, optionally include a short label in the fence info string (e.g. `title=\"path/to/file.rs\"` or `title=\"PowerShell\"`). When a copyable block itself contains 3-backtick code fences (e.g. prompts or Markdown), wrap the outer block in 4+ backticks so inner fences never break rendering or copy-paste. Keep runnable command blocks clean with no leading `$ `, `PS> `, or line numbers mixed into copyable code.\n\
             {}{}{}",
            "C:/repo",
            "Writes, deletes, and non-allowlisted commands pause for the user's approval card; explain what you are doing while the card is pending.",
            "\nReasoning depth: Standard. Balanced reasoning with clear explanations and thorough verification.",
            "",
            ""
        );
        assert_eq!(prompt, expected);
    }

    #[test]
    fn default_system_prompt_has_no_legacy_brand_and_has_copy_paste_instructions() {
        let payload = agent_payload(None);
        let prompt = system_prompt(&payload, Path::new("C:/repo"), "");
        let legacy_brand = concat!("sel", "ora");
        assert!(
            !prompt.to_ascii_lowercase().contains(legacy_brand),
            "default system prompt must not mention legacy brand: {prompt}"
        );
        assert!(prompt.contains("Direct Senior Tone"));
        assert!(prompt.contains("Silent Routine Tooling"));
        assert!(prompt.contains("Editorial Structure"));
        assert!(prompt.contains("Verification-First Engineering"));
        assert!(prompt.contains("Copy-Paste Output Blocks"));
        assert!(prompt.contains("4+ backticks"));
        assert!(prompt.contains("explicit language tag"));
    }

    #[test]
    fn system_prompt_omits_empty_selection() {
        let payload = agent_payload(Some(EditorContextDto {
            path: "apps/skarn-desktop/src/main.rs".into(),
            language: "rust".into(),
            selection: Some(Selection {
                anchor: TextPosition {
                    line: 3,
                    utf16_column: 2,
                },
                active: TextPosition {
                    line: 3,
                    utf16_column: 2,
                },
                version: 1,
            }),
            dirty: false,
        }));

        let prompt = system_prompt(&payload, Path::new("C:/repo"), "");
        // A collapsed caret is not a selection, and no edits means no
        // status line — never `0:0-0:0` or an empty range.
        assert!(!prompt.contains("Selection:"));
        assert!(!prompt.contains("Status: has unsaved edits"));
        assert!(prompt.contains("Active file (workspace-relative): apps/skarn-desktop/src/main.rs"));
        assert!(prompt.contains("do not claim to have read a file you have not read in this turn"));
    }

    // ------------------------------------------------------------------
    // Phase 9d — durable sessions, resume, retry, session trust
    // ------------------------------------------------------------------

    fn seed_session_store(root: &Path, session: &str) {
        let store = skarn_ai::AgentSessionStore::new(root);
        let mut state = store
            .create(
                session,
                "Persisted session",
                Some("test-model"),
                skarn_ai::AgentSessionMode::Execute,
            )
            .expect("create session");
        store
            .append(
                session,
                &skarn_ai::TranscriptEntry::User {
                    id: "m1".into(),
                    timestamp: 1,
                    content: "first prompt".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append user");
        store
            .append(
                session,
                &skarn_ai::TranscriptEntry::Assistant {
                    id: "m2".into(),
                    timestamp: 2,
                    content: "first answer".into(),
                    tool_calls: None,
                    model_id: None,
                },
            )
            .expect("append assistant");
        store
            .append(
                session,
                &skarn_ai::TranscriptEntry::User {
                    id: "m3".into(),
                    timestamp: 3,
                    content: "second prompt".into(),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect("append user");
        store
            .append(
                session,
                &skarn_ai::TranscriptEntry::Assistant {
                    id: "m4".into(),
                    timestamp: 4,
                    content: "second answer old".into(),
                    tool_calls: None,
                    model_id: None,
                },
            )
            .expect("append old second answer");
        state.plan = skarn_ai::PlanState {
            status: skarn_ai::PlanStatus::Proposed,
            plan: Some("keep the plan".into()),
            updated_at: 4,
        };
        state.parks = vec![skarn_ai::ParkedCard::Approval {
            approval_id: Uuid::nil().to_string(),
            tool_name: "bash".into(),
            card: ApprovalCard::Command {
                command: "cargo test".into(),
            },
            request_id: Some("req-park".into()),
            turn_id: Some("turn-park".into()),
            created_at: 5,
        }];
        store.save_state(&state).expect("save state");
        store
            .save_todos(
                session,
                &[skarn_ai::TodoItem {
                    id: "t1".into(),
                    title: "restore me".into(),
                    status: skarn_ai::TodoStatus::InProgress,
                    active_form: None,
                    updated_at: 0,
                }],
            )
            .expect("save todos");
    }

    #[test]
    fn switch_restores_a_session_and_its_park_expires_once() {
        let root = temp_workspace("resume");
        seed_session_store(&root, "sess-restore");
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        state.sessions().set_workspace_root(Some(root.clone()));

        let listed = state.sessions().agent_sessions();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].title, "Persisted session");
        assert_eq!(listed[0].message_count, 4);
        assert_eq!(listed[0].mode, "execute");
        assert_eq!(listed[0].pending.as_ref().expect("park").kind, "approval");

        // A fresh process has not restored anything yet.
        let before = state.bootstrap().chat;
        assert!(before.sessions.is_empty());
        assert!(before.messages.is_empty());

        state
            .sessions()
            .switch_session(&SessionId::new("sess-restore").expect("id"))
            .expect("switch restores");
        let chat = state.bootstrap().chat;
        assert_eq!(chat.sessions.len(), 1);
        assert_eq!(chat.messages.len(), 4);
        assert_eq!(chat.messages[0].text, "first prompt");
        assert_eq!(chat.messages[1].text, "first answer");
        assert_eq!(chat.messages[2].text, "second prompt");
        assert_eq!(chat.messages[3].text, "second answer old");
        let park = chat.pending_approval.expect("the parked card is restored");
        assert_eq!(park.request_id.as_str(), "req-park");

        // A restored park is actionable exactly once and never executes.
        let error = state
            .sessions()
            .agent_decision(
                &RequestId::new("req-park").expect("id"),
                &ApprovalId::new(Uuid::nil().to_string()).expect("id"),
                DecisionDto::Approve,
                None,
            )
            .expect_err("a restored park expires");
        assert_eq!(error.code, "park_expired");
        assert!(state.bootstrap().chat.pending_approval.is_none());
        let error = state
            .sessions()
            .agent_decision(
                &RequestId::new("req-park").expect("id"),
                &ApprovalId::new(Uuid::nil().to_string()).expect("id"),
                DecisionDto::Approve,
                None,
            )
            .expect_err("the second decision has no card");
        assert_eq!(error.code, "approval_not_pending");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn switch_restores_the_plan_phase_draft_and_todos() {
        let root = temp_workspace("resume-plan");
        seed_session_store(&root, "sess-plan");
        let store = skarn_ai::AgentSessionStore::new(&root);
        let mut record = store
            .load("sess-plan")
            .expect("load")
            .expect("the seeded session exists")
            .state;
        record.plan = skarn_ai::PlanState {
            status: skarn_ai::PlanStatus::Proposed,
            plan: Some(
                serde_json::to_string(&skarn_ai::PlanDraft {
                    summary: Some("ship it".into()),
                    steps: vec!["Read the router".into(), "Write the plan".into()],
                })
                .expect("draft json"),
            ),
            updated_at: 7,
        };
        store.save_state(&record).expect("save state");
        store
            .save_todos(
                "sess-plan",
                &[skarn_ai::TodoItem {
                    id: "t1".into(),
                    title: "Read the router".into(),
                    status: skarn_ai::TodoStatus::Completed,
                    active_form: None,
                    updated_at: 0,
                }],
            )
            .expect("save todos");

        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        engine.set_workspace_root(Some(root.clone()));
        let session_id = SessionId::new("sess-plan").expect("id");
        engine.switch_session(&session_id).expect("switch restores");

        let chat = state.bootstrap().chat;
        let session = chat.sessions.first().expect("the session exists");
        assert_eq!(session.plan_phase, PlanPhaseDto::Planning);
        assert_eq!(session.todos.len(), 1);
        assert_eq!(session.todos[0].title, "Read the router");
        assert_eq!(session.todos[0].status, TodoStatusDto::Completed);
        let plan = session.plan.as_ref().expect("the draft hydrates");
        assert_eq!(plan.steps, vec!["Read the router", "Write the plan"]);
        assert_eq!(plan.summary.as_deref(), Some("ship it"));

        // The router's structural gate sees the restored phase.
        let planning = {
            let inner = engine.inner.lock().expect("engine lock");
            skarn_ai::plan::is_planning(
                &inner.sessions.get(&session_id).expect("session").plan_store,
            )
        };
        assert!(planning, "a proposed plan reopens as planning");

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_auto_approve_is_off_by_default_and_resets_on_switch_and_new() {
        let root = temp_workspace("auto-scope");
        seed_session_store(&root, "sess-a");
        seed_session_store(&root, "sess-b");
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        engine.set_workspace_root(Some(root.clone()));

        let a = SessionId::new("sess-a").expect("id");
        let b = SessionId::new("sess-b").expect("id");
        engine.switch_session(&a).expect("switch a");
        let flag = |session: &SessionId| {
            engine
                .inner
                .lock()
                .expect("engine")
                .sessions
                .get(session)
                .expect("session")
                .auto_approve
        };
        assert!(!flag(&a), "off by default");
        engine.set_auto_approve(&a, true).expect("arm a");
        assert!(flag(&a));

        // Switching cannot inherit the flag, and it clears the source too.
        engine.switch_session(&b).expect("switch b");
        assert!(!flag(&a), "the source session is disarmed");
        assert!(!flag(&b), "the target never inherits trust");

        engine.set_auto_approve(&b, true).expect("arm b");
        engine.new_session().expect("new session");
        assert!(!flag(&b), "a new session resets trust");

        // Restart: the flag has no on-disk representation, so a fresh engine
        // restores the session with trust off.
        let restarted = DesktopState::with_settings(skarn_settings::Settings::default());
        restarted.sessions().set_workspace_root(Some(root.clone()));
        restarted
            .sessions()
            .switch_session(&a)
            .expect("restore after restart");
        assert!(
            !restarted
                .sessions()
                .inner
                .lock()
                .expect("engine")
                .sessions
                .get(&a)
                .expect("session")
                .auto_approve
        );
        let name = ".skarn/agent-sessions/sess-a/state.json";
        let text = std::fs::read_to_string(root.join(name)).expect("state file");
        assert!(!text.contains("auto_approve"), "{name} persisted trust");
        assert!(
            !text.contains("sk-gw-desktop-test-key"),
            "{name} leaked the key"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn planning_without_a_draft_survives_restart_and_refuses_all_effects_until_approval() {
        let root = tempfile::tempdir().unwrap();
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        engine.set_workspace_root(Some(root.path().to_path_buf()));
        let id = engine.new_session().unwrap();
        let live = engine.inner.lock().unwrap().sessions[&id]
            .plan_store
            .clone();
        skarn_ai::plan::lock(&live).phase = skarn_ai::PlanPhase::Planning;
        engine.sync_plan_store(&id);
        drop(engine);
        drop(state);

        let restarted = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = restarted.sessions();
        engine.set_workspace_root(Some(root.path().to_path_buf()));
        engine.switch_session(&id).unwrap();
        let live = engine.inner.lock().unwrap().sessions[&id]
            .plan_store
            .clone();
        assert!(skarn_ai::plan::is_planning(&live));
        let context = ToolContext::new(root.path(), skarn_ai::AgentToolSettings::default())
            .with_plan(live.clone());
        crate::async_rt::block_on(async {
            for (name, arguments) in [
                ("write_file", r#"{"path":"never.txt","content":"no"}"#),
                ("bash", r#"{"command":"Set-Content never.txt no"}"#),
                ("run_workflow", r#"{"name":"no","script":"log('no');"}"#),
            ] {
                let call = skarn_ai::ToolCall {
                    id: name.into(),
                    name: name.into(),
                    arguments: arguments.into(),
                };
                let skarn_ai::ToolOutcome::Ready(result) =
                    skarn_ai::execute_tool(&context, call.clone()).await
                else {
                    panic!("planning must refuse before a card");
                };
                assert!(!result.ok);
                assert!(!skarn_ai::execute_approved(&context, call).await.ok);
            }
            let todos = skarn_ai::ToolCall {
                id: "todos".into(),
                name: "manage_todo".into(),
                arguments: r#"{"todos":[{"id":"t1","text":"Inspect","status":"pending"}]}"#.into(),
            };
            assert!(
                matches!(skarn_ai::execute_tool(&context, todos).await, skarn_ai::ToolOutcome::Ready(result) if result.ok)
            );
            let exit = skarn_ai::ToolCall {
                id: "exit".into(),
                name: "exit_plan_mode".into(),
                arguments: r#"{"summary":"Review","plan":["Inspect","Write"]}"#.into(),
            };
            assert!(matches!(
                skarn_ai::execute_tool(&context, exit.clone()).await,
                skarn_ai::ToolOutcome::NeedsApproval(ApprovalCard::Plan { .. })
            ));
            engine.sync_plan_store(&id);
            let restored = engine.load_session_from_disk(&id).unwrap();
            let snapshot = skarn_ai::plan::snapshot(&restored.plan_store);
            assert_eq!(snapshot.phase, skarn_ai::PlanPhase::Planning);
            assert_eq!(snapshot.todos[0].title, "Inspect");
            assert_eq!(snapshot.plan.unwrap().steps, ["Inspect", "Write"]);
            let context = ToolContext::new(root.path(), skarn_ai::AgentToolSettings::default())
                .with_plan(restored.plan_store);
            assert!(skarn_ai::execute_approved(&context, exit).await.ok);
            let write = skarn_ai::ToolCall {
                id: "write".into(),
                name: "write_file".into(),
                arguments: r#"{"path":"approved.txt","content":"yes"}"#.into(),
            };
            assert!(matches!(
                skarn_ai::execute_tool(&context, write.clone()).await,
                skarn_ai::ToolOutcome::NeedsApproval(ApprovalCard::Diff { .. })
            ));
            assert!(skarn_ai::execute_approved(&context, write).await.ok);
        });
        assert!(!root.path().join("never.txt").exists());
        assert_eq!(
            std::fs::read_to_string(root.path().join("approved.txt")).unwrap(),
            "yes"
        );
    }

    #[test]
    fn retry_rewinds_the_durable_transcript_and_resends() {
        let root = temp_workspace("retry");
        seed_session_store(&root, "sess-retry");
        let durable = skarn_ai::AgentSessionStore::new(&root);
        let mut prefix = durable.load_transcript("sess-retry").unwrap().entries;
        let split = prefix.iter().position(|entry| matches!(entry, TranscriptEntry::User { content, .. } if content == "second prompt")).unwrap();
        prefix.splice(
            split..split,
            [
                TranscriptEntry::ToolCalls {
                    id: "batch-original".into(),
                    timestamp: 1,
                    calls: vec![
                        skarn_ai::ToolCall {
                            id: "write-original".into(),
                            name: "write_file".into(),
                            arguments: r#"{"path":"once.txt","content":"once"}"#.into(),
                        },
                        skarn_ai::ToolCall {
                            id: "bash-original".into(),
                            name: "bash".into(),
                            arguments: r#"{"command":"Add-Content once.txt duplicate"}"#.into(),
                        },
                    ],
                },
                TranscriptEntry::Tool {
                    id: "write-result".into(),
                    timestamp: 2,
                    call_id: "write-original".into(),
                    ok: true,
                    content: "written once".into(),
                },
                TranscriptEntry::Tool {
                    id: "bash-result".into(),
                    timestamp: 3,
                    call_id: "bash-original".into(),
                    ok: true,
                    content: "ran once".into(),
                },
            ],
        );
        durable.rewrite_transcript("sess-retry", &prefix).unwrap();
        std::fs::write(root.join("once.txt"), "once").unwrap();
        let server = mock_gateway(
            vec![(
                "second prompt",
                sse(&[
                    content_chunk("second answer"),
                    usage_chunk("stop", 10, 5, 0.001),
                ]),
            )],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));
        let session = SessionId::new("sess-retry").expect("id");
        state
            .sessions()
            .switch_session(&session)
            .expect("restore before retry");

        let chat = state.bootstrap().chat;
        let retry_target = chat
            .messages
            .iter()
            .find(|message| message.role == MessageRole::User && message.text == "second prompt")
            .expect("the second user message")
            .message_id
            .clone();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::RetryMessage {
                    session_id: session.clone(),
                    message_id: retry_target,
                },
            ))
            .expect("retry accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        let store = skarn_ai::AgentSessionStore::new(&root);
        let transcript = store.load_transcript("sess-retry").expect("transcript");
        let user_texts: Vec<&str> = transcript
            .entries
            .iter()
            .filter_map(|entry| match entry {
                skarn_ai::TranscriptEntry::User { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            user_texts,
            vec!["first prompt", "second prompt"],
            "the abandoned branch is dropped and the retried message re-sent"
        );
        assert!(
            transcript.entries.iter().any(|entry| matches!(
                entry,
                skarn_ai::TranscriptEntry::Assistant { content, .. }
                    if content == "first answer"
            )),
            "history before the retried message is kept"
        );
        assert!(
            !transcript.entries.iter().any(|entry| matches!(
                entry,
                skarn_ai::TranscriptEntry::Assistant { content, .. }
                    if content == "second answer old"
            )),
            "the abandoned branch is gone from the durable transcript"
        );
        assert!(transcript.entries.iter().any(|entry| matches!(entry, TranscriptEntry::ToolCalls { calls, .. } if calls.len() == 2 && calls[1].id == "bash-original")));
        assert!(transcript.entries.iter().any(|entry| matches!(entry, TranscriptEntry::Tool { call_id, .. } if call_id == "write-original")));
        let requests = crate::async_rt::block_on(server.received_requests()).unwrap();
        assert_eq!(requests.len(), 1, "retry sends exactly one request");
        let request: serde_json::Value = serde_json::from_slice(&requests[0].body).unwrap();
        assert!(request["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| message["tool_call_id"] == "bash-original"));
        assert_eq!(
            std::fs::read_to_string(root.join("once.txt")).unwrap(),
            "once"
        );

        // An abandoned turn with attempted effects cannot be retried blindly.
        durable
            .append(
                "sess-retry",
                &TranscriptEntry::ToolCalls {
                    id: "unfinished-effect".into(),
                    timestamp: 4,
                    calls: vec![skarn_ai::ToolCall {
                        id: "unsafe-bash".into(),
                        name: "bash".into(),
                        arguments: "{}".into(),
                    }],
                },
            )
            .unwrap();
        let target = transcript
            .entries
            .iter()
            .rev()
            .find(|entry| matches!(entry, TranscriptEntry::User { .. }))
            .unwrap();
        let error = state
            .sessions()
            .retry_message(
                state.event_log(),
                None,
                session,
                MessageId::new(target.id()).unwrap(),
            )
            .unwrap_err();
        assert_eq!(error.code, "retry_partial_effects");
        assert_eq!(
            std::fs::read_to_string(root.join("once.txt")).unwrap(),
            "once"
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn plan_text_is_redacted_on_approval_events_and_bootstrap() {
        const KEY: &str = "sk-gw-desktop-test-key";
        let redacted = redact_card(
            ApprovalCard::Plan {
                summary: Some(format!("use {KEY}")),
                steps: vec![format!("run {KEY}")],
            },
            KEY,
        );
        let ApprovalCard::Plan { summary, steps } = redacted else {
            panic!("redaction preserves the plan card");
        };
        assert_eq!(summary.as_deref(), Some("use [REDACTED]"));
        assert_eq!(steps, vec!["run [REDACTED]"]);

        let root = tempfile::tempdir().unwrap();
        let state = DesktopState::with_settings(gateway_settings("http://127.0.0.1:9".into()));
        state
            .sessions()
            .set_workspace_root(Some(root.path().to_path_buf()));
        let id = state.sessions().new_session().unwrap();
        let live = state.sessions().inner.lock().unwrap().sessions[&id]
            .plan_store
            .clone();
        {
            let mut plan = skarn_ai::plan::lock(&live);
            plan.phase = skarn_ai::PlanPhase::Planning;
            plan.plan = Some(skarn_ai::PlanDraft {
                summary: Some(KEY.into()),
                steps: vec![KEY.into()],
            });
        }
        let session = state
            .bootstrap()
            .chat
            .sessions
            .into_iter()
            .find(|session| session.session_id == id)
            .unwrap();
        let plan = session.plan.expect("plan hydrates");
        assert_eq!(plan.summary.as_deref(), Some("[REDACTED]"));
        assert_eq!(plan.steps, vec!["[REDACTED]"]);
    }

    #[test]
    fn durable_store_fails_closed_and_remembers_rotated_keys() {
        let root = temp_workspace("rotated-redaction");
        let key = Arc::new(Mutex::new(Ok(Some("old-secret".to_owned()))));
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&key)),
        });
        engine.set_workspace_root(Some(root.clone()));
        engine.fetch_api_key().unwrap();
        *key.lock().unwrap() = Err(ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "error".into(),
            retryable: true,
            ..Default::default()
        });
        assert!(engine.store().is_none());
        assert!(!root.join(".skarn/agent-sessions").exists());
        *key.lock().unwrap() = Ok(Some("new-secret".into()));
        let store = engine.store().unwrap();
        store
            .create(
                "session-1",
                "old-secret new-secret",
                None,
                AgentSessionMode::Execute,
            )
            .unwrap();
        let state =
            std::fs::read_to_string(root.join(".skarn/agent-sessions/session-1/state.json"))
                .unwrap();
        assert!(!state.contains("old-secret") && !state.contains("new-secret"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn delete_with_unavailable_keyring_cannot_resurrect_a_session() {
        let root = tempfile::tempdir().unwrap();
        let key = Arc::new(Mutex::new(Ok(None)));
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&key)),
        });
        engine.set_workspace_root(Some(root.path().to_owned()));
        let id = engine.new_session().unwrap();
        let store = AgentSessionStore::new(root.path());
        assert!(store.exists(id.as_str()));
        *key.lock().unwrap() = Err(ProtocolErrorDto::new(
            "keyring_unavailable",
            "offline",
            true,
        ));
        assert_eq!(
            engine.record_tool_calls(&id, vec![]),
            Err(TranscriptAppend::Queued)
        );
        engine.delete_session(&id).unwrap();
        *key.lock().unwrap() = Ok(None);
        engine.flush_session(&id);
        assert!(!store.session_dir(id.as_str()).unwrap().exists());
    }

    #[test]
    fn keyring_failure_queues_tool_records_and_retries_in_order() {
        let root = temp_workspace("queued-tool-records");
        let key = Arc::new(Mutex::new(Ok(Some("secret".to_owned()))));
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&key)),
        });
        engine.set_workspace_root(Some(root.clone()));
        engine.fetch_api_key().unwrap();
        let session_id = engine.new_session().unwrap();
        let store = AgentSessionStore::new(&root);
        *key.lock().unwrap() = Err(ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "error".into(),
            retryable: true,
            ..Default::default()
        });
        let call = skarn_ai::ToolCall {
            id: "call-1".into(),
            name: "read_file".into(),
            arguments: "{}".into(),
        };
        // A transient failure between the turn's key check and the record
        // queues the data; it is never dropped and never fails the turn.
        assert_eq!(
            engine.record_tool_calls(&session_id, vec![call]),
            Err(TranscriptAppend::Queued)
        );
        assert_eq!(
            engine.record_tool_result(&session_id, &skarn_ai::ToolResult::success("call-1", "ok")),
            Err(TranscriptAppend::Queued)
        );
        assert_eq!(engine.metadata_io.lock().unwrap().len(), 2);
        assert!(store
            .load_transcript(session_id.as_str())
            .unwrap()
            .entries
            .is_empty());
        let other = tempfile::tempdir().unwrap();
        engine.set_workspace_root(Some(other.path().to_owned()));
        assert_eq!(
            engine.record_tool_calls(&session_id, vec![]),
            Err(TranscriptAppend::Failed)
        );
        // Recovery after a switch must still target the original store.
        *key.lock().unwrap() = Ok(Some("secret".to_owned()));
        engine.persist_pending_transcript().unwrap();
        assert!(engine.metadata_io.lock().unwrap().is_empty());
        assert!(!AgentSessionStore::new(other.path())
            .session_dir(session_id.as_str())
            .unwrap()
            .exists());
        let entries = store.load_transcript(session_id.as_str()).unwrap().entries;
        let order: Vec<&str> = entries
            .iter()
            .map(|entry| match entry {
                TranscriptEntry::ToolCalls { .. } => "call",
                TranscriptEntry::Tool { .. } => "result",
                _ => "other",
            })
            .collect();
        assert_eq!(order, vec!["call", "result"]);
        let transcript = std::fs::read_to_string(
            root.join(".skarn/agent-sessions")
                .join(session_id.as_str())
                .join("transcript.jsonl"),
        )
        .unwrap();
        assert!(!transcript.contains("secret"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn session_state_on_disk_never_contains_the_api_key() {
        let root = temp_workspace("no-key");
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        state.sessions().set_workspace_root(Some(root.clone()));
        let session = state.sessions().new_session().expect("new session");
        // The engine writes the state through its redacting store; even a
        // title that echoed the key must not survive.
        let engine = state.sessions();
        {
            let mut inner = engine.inner.lock().expect("engine");
            if let Some(open) = inner.sessions.get_mut(&session) {
                open.title = "sk-gw-desktop-test-key".into();
            }
        }
        engine.record_compaction(
            &session,
            skarn_ai::CompactionCursor {
                compacted_at: 1,
                ..Default::default()
            },
        );
        let dir = root.join(".skarn/agent-sessions").join(session.as_str());
        let state_json = std::fs::read_to_string(dir.join("state.json")).expect("state");
        assert!(!state_json.contains("sk-gw-desktop-test-key"));
        assert!(state_json.contains("[REDACTED]"));

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn phase_9e_background_completion_emits_one_typed_event() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(None),
        }));

        let spawn = crate::async_rt::block_on(async {
            engine.spawn_background_subagent(
                Arc::clone(&log),
                skarn_ai::SpawnRequest::new(
                    "session-1",
                    "child-desktop-1",
                    skarn_ai::SubagentPolicy::ReadOnly,
                    "review",
                ),
                async {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    skarn_ai::ChildOutcome::success("review complete")
                },
            )
        });
        spawn.expect("spawn");

        let deadline = Instant::now() + TEST_TIMEOUT;
        let events = loop {
            let events = log.events_after(0);
            if events
                .iter()
                .any(|event| matches!(event.payload, FrontendEvent::SubagentCompleted(_)))
                || Instant::now() >= deadline
            {
                break events;
            }
            crate::async_rt::block_on(async {
                tokio::time::sleep(Duration::from_millis(5)).await;
            });
        };

        let completions: Vec<_> = events
            .into_iter()
            .filter_map(|event| match event.payload {
                FrontendEvent::SubagentCompleted(completion) => Some(completion),
                _ => None,
            })
            .collect();
        assert_eq!(completions.len(), 1, "one event, never a duplicate");
        let completion = &completions[0];
        assert_eq!(completion.child_id, "child-desktop-1");
        assert_eq!(
            completion.parent_session_id,
            SessionId::new("session-1").unwrap()
        );
        assert!(completion.ok);
        assert_eq!(completion.final_message, "review complete");
    }

    #[test]
    fn subagent_delta_buffer_redacts_split_keys_and_flushes_prefixes() {
        let key = "sëcret";
        for split in key
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(key.len()))
        {
            let mut buffer = SubagentDeltaBuffer::default();
            let mut text = buffer.push(&format!("before {}", &key[..split]), key, false);
            text.push_str(&buffer.push(&format!("{} after së", &key[split..]), key, false));
            text.push_str(&buffer.push("", key, true));
            assert_eq!(text, "before [REDACTED] after së");
        }
        let mut buffer = SubagentDeltaBuffer::default();
        assert_eq!(buffer.push("sësëcret", key, false), "së[REDACTED]");
        assert_eq!(buffer.push("plain", "", true), "plain");
        let mut buffer = SubagentDeltaBuffer::default();
        assert_eq!(buffer.push("", "abc", false), "");
        assert_eq!(buffer.push("abc", "abcdef", false), "");
        assert_eq!(buffer.push("def", "abcdef", false), "[REDACTED]");
        assert_eq!(
            redact_with_keys("abcdef", &["abc".into(), "abcdef".into()]),
            "[REDACTED]"
        );
    }

    #[test]
    fn tool_json_redacts_escaped_credentials_in_keys_and_values() {
        let secret = "a\"b\\c";
        let input = serde_json::json!({(secret): secret}).to_string();
        let output = redact_json_text(&input, &[secret.into()]);
        let decoded: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(decoded, serde_json::json!({"[REDACTED]": "[REDACTED]"}));
    }

    #[test]
    fn subagent_activity_redacts_tool_identifiers_with_all_keys() {
        let keys = vec!["old-key".into(), "new-key".into()];
        for kind in [
            skarn_ai::SubagentActivityKind::ToolCallStarted {
                call_id: "old-key".into(),
                tool_name: "new-key".into(),
                args_json: "old-key".into(),
            },
            skarn_ai::SubagentActivityKind::ToolResult {
                call_id: "old-key".into(),
                result_summary: "new-key".into(),
                is_err: false,
            },
            skarn_ai::SubagentActivityKind::StateChanged {
                state: skarn_ai::SubagentRunState::RunningTool,
                tool_name: Some("new-key".into()),
            },
        ] {
            let dto = subagent_activity_dto(
                skarn_ai::SubagentActivity::new("child", "session-1", kind),
                &keys,
            )
            .unwrap();
            let json = serde_json::to_string(&dto).unwrap();
            assert!(
                !json.contains("old-key") && !json.contains("new-key"),
                "{json}"
            );
            assert!(json.contains("[REDACTED]"));
        }
    }

    #[test]
    fn subagent_approval_redacts_overlapping_keys_in_one_pass() {
        let card = ApprovalCard::Plan {
            summary: Some("abcdef abc".into()),
            steps: vec!["abcdef".into()],
        };
        let card = redact_card_with_keys(card, &["abc".into(), "abcdef".into()]);
        let ApprovalCard::Plan { summary, steps } = card else {
            panic!("expected plan")
        };
        assert_eq!(summary.as_deref(), Some("[REDACTED] [REDACTED]"));
        assert_eq!(steps, vec!["[REDACTED]"]);
    }

    #[test]
    fn idle_subagent_relay_does_not_retain_the_engine() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let engine = state.sessions();
        let weak = Arc::downgrade(&engine);
        let log = state.event_log();
        let rx = engine.subagent_events.lock().unwrap().take().unwrap();
        crate::async_rt::block_on(async {
            let relay = subagent_relay(SubagentRelayCtx {
                log,
                engine: weak.clone(),
                events_rx: rx,
            });
            tokio::pin!(relay);
            tokio::select! {
                biased;
                _ = &mut relay => panic!("relay exited before owner drop"),
                _ = std::future::ready(()) => {}
            }
            drop(engine);
            drop(state);
            assert!(weak.upgrade().is_none());
            tokio::time::timeout(Duration::from_secs(2), relay)
                .await
                .unwrap();
        });
    }

    #[test]
    fn overflow_cancellation_is_relayed_after_queue_drains() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        }));
        engine
            .subagents
            .register(skarn_ai::SpawnRequest::new(
                "session-1",
                "child-1",
                skarn_ai::SubagentPolicy::ReadOnly,
                "mission",
            ))
            .unwrap();
        for sequence in 1..=257 {
            engine
                .subagents
                .emit_activity(skarn_ai::SubagentActivity::new(
                    "child-1",
                    "session-1",
                    skarn_ai::SubagentActivityKind::Delta {
                        message_id: "message".into(),
                        sequence,
                        text: "text ".into(),
                    },
                ));
        }
        assert_eq!(
            engine.subagents.child_state("child-1"),
            Some(skarn_ai::ChildState::Cancelled)
        );
        let rx = engine.subagent_events.lock().unwrap().take().unwrap();
        let task = crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        let deadline = Instant::now() + TEST_TIMEOUT;
        while !log
            .events_after(0)
            .iter()
            .any(|event| matches!(event.payload, FrontendEvent::SubagentCancelled(_)))
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        let events = log.events_after(0);
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.payload, FrontendEvent::SubagentCancelled(_)))
                .count(),
            1
        );
        task.abort();
    }

    #[test]
    fn keyring_failure_cancels_parked_subagent_approval() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let source = Arc::new(Mutex::new(Ok(Some("secret".into()))));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&source)),
        }));
        engine
            .subagents
            .register(skarn_ai::SpawnRequest::new(
                "session-1",
                "child-1",
                skarn_ai::SubagentPolicy::Full,
                "mission",
            ))
            .unwrap();
        let approval_id = Uuid::new_v4();
        let (decisions, _decision_rx) = mpsc::unbounded_channel();
        engine
            .subagents
            .register_decision("child-1", approval_id, decisions);
        *source.lock().unwrap() = Err(ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "error".into(),
            retryable: true,
            ..Default::default()
        });
        let (tx, rx) = mpsc::channel(1);
        tx.try_send(skarn_ai::SubagentEvent::ApprovalNeeded(
            skarn_ai::SubagentCard {
                child_id: "child-1".into(),
                parent_session: "session-1".into(),
                approval_id,
                card: ApprovalCard::Command {
                    command: "secret".into(),
                },
            },
        ))
        .unwrap();
        drop(tx);
        crate::async_rt::block_on(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        assert!(log.events_after(0).is_empty());
        assert!(engine
            .subagents
            .decide(approval_id, (approval_id, skarn_ai::AgentDecision::Approve))
            .is_err());
    }

    #[test]
    fn subagent_relay_fails_closed_without_key() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let key = Arc::new(Mutex::new(Ok(None)));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&key)),
        }));
        let (tx, rx) = mpsc::channel(256);
        tx.try_send(skarn_ai::SubagentEvent::Activity(
            skarn_ai::SubagentActivity::new(
                "child",
                "session-1",
                skarn_ai::SubagentActivityKind::Delta {
                    message_id: "m".into(),
                    sequence: 1,
                    text: "sensitive".into(),
                },
            ),
        ))
        .unwrap();
        drop(tx);
        let task = crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        std::thread::sleep(Duration::from_millis(250));
        assert!(log.events_after(0).is_empty());
        crate::async_rt::block_on(task).unwrap();
        assert!(log.events_after(0).is_empty());
    }

    #[test]
    fn subagent_relay_refreshes_rotated_key_and_recovers_from_keyring_error() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let key = Arc::new(Mutex::new(Ok(Some("old-key".to_string()))));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Mutable(Arc::clone(&key)),
        }));
        engine.register_subagent_redaction_key("original-key");
        let (tx, rx) = mpsc::channel(256);
        let task = crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        let activity = |text: &str, sequence| {
            skarn_ai::SubagentEvent::Activity(skarn_ai::SubagentActivity::new(
                "child",
                "session-1",
                skarn_ai::SubagentActivityKind::Delta {
                    message_id: "m".into(),
                    sequence,
                    text: text.into(),
                },
            ))
        };
        tx.try_send(activity("original-key old-key ", 1)).unwrap();
        let deadline = Instant::now() + TEST_TIMEOUT;
        while log.events_after(0).is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(log.events_after(0).len(), 1);
        assert!(
            matches!(&log.events_after(0)[0].payload, FrontendEvent::SubagentActivity(SubagentActivityDto::Delta { text, .. }) if text == "[REDACTED] [REDACTED] ")
        );
        *key.lock().unwrap() = Ok(Some("new-key".into()));
        tx.try_send(activity("new-key old-key ", 2)).unwrap();
        while log.events_after(0).len() < 2 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(log.events_after(0).len(), 2);
        *key.lock().unwrap() = Err(ProtocolErrorDto {
            code: "keyring_unavailable".into(),
            message: "error".into(),
            retryable: true,
            ..Default::default()
        });
        tx.try_send(activity("new-key recovered", 3)).unwrap();
        std::thread::sleep(Duration::from_millis(250));
        assert_eq!(log.events_after(0).len(), 2);
        *key.lock().unwrap() = Ok(Some("new-key".into()));
        tx.try_send(activity("new-key recovered", 4)).unwrap();
        drop(tx);
        crate::async_rt::block_on(task).unwrap();
        let events = log.events_after(0);
        assert_eq!(events.len(), 3);
        assert!(
            matches!(&events[1].payload, FrontendEvent::SubagentActivity(SubagentActivityDto::Delta { text, .. }) if text == "[REDACTED] [REDACTED] ")
        );
        assert!(
            matches!(&events[2].payload, FrontendEvent::SubagentActivity(SubagentActivityDto::Delta { text, .. }) if text == "[REDACTED] recovered")
        );
    }

    #[test]
    fn subagent_relay_keeps_prefix_across_ordinary_activity() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        }));
        let (tx, rx) = mpsc::channel(256);
        for kind in [
            skarn_ai::SubagentActivityKind::Delta {
                message_id: "m".into(),
                sequence: 1,
                text: "pre sec".into(),
            },
            skarn_ai::SubagentActivityKind::StateChanged {
                state: skarn_ai::SubagentRunState::Thinking,
                tool_name: None,
            },
            skarn_ai::SubagentActivityKind::Delta {
                message_id: "m".into(),
                sequence: 2,
                text: "ret post".into(),
            },
        ] {
            tx.try_send(skarn_ai::SubagentEvent::Activity(
                skarn_ai::SubagentActivity::new("child", "session-1", kind),
            ))
            .unwrap();
        }
        drop(tx);
        crate::async_rt::block_on(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        let events = log.events_after(0);
        let deltas: Vec<(u64, String)> = events
            .iter()
            .filter_map(|event| match &event.payload {
                FrontendEvent::SubagentActivity(SubagentActivityDto::Delta {
                    sequence,
                    text,
                    ..
                }) => Some((*sequence, text.clone())),
                _ => None,
            })
            .collect();
        // The ordinary state event did not seal the "sec" prefix; the stream
        // resumed and completed the key once.
        assert_eq!(
            deltas,
            vec![(1, "pre ".to_string()), (2, "[REDACTED] post".to_string())]
        );
        let state_event = events
            .iter()
            .position(|event| {
                matches!(
                    &event.payload,
                    FrontendEvent::SubagentActivity(SubagentActivityDto::StateChanged { .. })
                )
            })
            .expect("state event relayed");
        assert!(
            !events[..state_event].iter().any(|event| matches!(
                &event.payload,
                FrontendEvent::SubagentActivity(SubagentActivityDto::Delta { text, .. })
                    if text.contains("[REDACTED]")
            )),
            "a key prefix must not be replaced before the stream resolves"
        );
    }

    #[test]
    fn subagent_relay_flushes_split_deltas_on_cancel_and_close() {
        const KEY: &str = "sk-secret";
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some(KEY.into())),
        }));
        let (tx, rx) = mpsc::channel(256);
        let task = crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        for (child, message, sequence, text) in [
            ("child-1", "m1", 1, "hello sk-"),
            ("child-1", "m1", 2, "secret tail sk-"),
        ] {
            tx.try_send(skarn_ai::SubagentEvent::Activity(
                skarn_ai::SubagentActivity::new(
                    child,
                    "session-1",
                    skarn_ai::SubagentActivityKind::Delta {
                        message_id: message.into(),
                        sequence,
                        text: text.into(),
                    },
                ),
            ))
            .unwrap();
        }
        tx.try_send(skarn_ai::SubagentEvent::Cancelled {
            child_id: "child-1".into(),
            parent_session: "session-1".into(),
        })
        .unwrap();
        tx.try_send(skarn_ai::SubagentEvent::Activity(
            skarn_ai::SubagentActivity::new(
                "child-2",
                "session-1",
                skarn_ai::SubagentActivityKind::Delta {
                    message_id: "m2".into(),
                    sequence: 1,
                    text: "sk-".into(),
                },
            ),
        ))
        .unwrap();
        drop(tx);
        crate::async_rt::block_on(task).unwrap();
        let events = log.events_after(0);
        let mut children = BTreeMap::<String, String>::new();
        let mut sequences = BTreeMap::<String, Vec<u64>>::new();
        for event in &events {
            if let FrontendEvent::SubagentActivity(SubagentActivityDto::Delta {
                child_id,
                text,
                sequence,
                ..
            }) = &event.payload
            {
                children.entry(child_id.clone()).or_default().push_str(text);
                sequences
                    .entry(child_id.clone())
                    .or_default()
                    .push(*sequence);
            }
        }
        assert_eq!(children["child-1"], "hello [REDACTED] tail sk-");
        assert_eq!(children["child-2"], "sk-");
        assert_eq!(sequences["child-1"], vec![1, 2, 3]);
        let cancel = events
            .iter()
            .position(|e| matches!(e.payload, FrontendEvent::SubagentCancelled(_)))
            .unwrap();
        assert!(events[..cancel].iter().any(|e| matches!(&e.payload, FrontendEvent::SubagentActivity(SubagentActivityDto::Delta { child_id, text, .. }) if child_id == "child-1" && text == "sk-")));
    }

    #[test]
    fn subagent_activity_relay_keeps_transcripts_separate_and_redacts() {
        const KEY: &str = "sk-secret-desktop-key";
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some(KEY.into())),
        }));
        let (tx, rx) = mpsc::channel(256);
        crate::async_rt::spawn(subagent_relay(SubagentRelayCtx {
            log: Arc::clone(&log),
            engine: Arc::downgrade(&engine),
            events_rx: rx,
        }));
        tx.try_send(skarn_ai::SubagentEvent::Activity(
            skarn_ai::SubagentActivity::new(
                "child-1",
                "session-1",
                skarn_ai::SubagentActivityKind::Started {
                    name: format!("{KEY} reviewer"),
                    policy: skarn_ai::SubagentPolicy::ReadOnly,
                    mission: format!("review {KEY}"),
                },
            ),
        ))
        .unwrap();
        tx.try_send(skarn_ai::SubagentEvent::Activity(
            skarn_ai::SubagentActivity::new(
                "child-1",
                "session-1",
                skarn_ai::SubagentActivityKind::Delta {
                    message_id: "message-1".into(),
                    sequence: 1,
                    text: format!("token {KEY}"),
                },
            ),
        ))
        .unwrap();
        tx.try_send(skarn_ai::SubagentEvent::Cancelled {
            child_id: "child-1".into(),
            parent_session: "session-1".into(),
        })
        .unwrap();
        tx.try_send(skarn_ai::SubagentEvent::ApprovalNeeded(
            skarn_ai::SubagentCard {
                child_id: "child-1".into(),
                parent_session: "session-1".into(),
                approval_id: uuid::Uuid::new_v4(),
                card: ApprovalCard::Plan {
                    summary: None,
                    steps: vec!["Inspect".into()],
                },
            },
        ))
        .unwrap();

        let deadline = Instant::now() + TEST_TIMEOUT;
        let events = loop {
            let events = log.events_after(0);
            if events.len() >= 4 || Instant::now() >= deadline {
                break events;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(events.len(), 4, "{events:#?}");
        let parent = SessionId::new("session-1").unwrap();
        let child = RequestId::new("child-1").unwrap();
        for event in &events {
            assert_eq!(event.session_id.as_ref(), Some(&parent));
        }
        let FrontendEvent::SubagentActivity(SubagentActivityDto::Started {
            child_id,
            parent_session_id,
            name,
            policy,
            mission,
        }) = &events[0].payload
        else {
            panic!("first event must be Started: {events:#?}");
        };
        assert_eq!(child_id, "child-1");
        assert_eq!(parent_session_id, &parent);
        assert_eq!(name.as_deref(), Some("[REDACTED] reviewer"));
        assert_eq!(*policy, SubagentPolicyDto::ReadOnly);
        assert_eq!(mission, "review [REDACTED]");
        assert_eq!(events[0].request_id.as_ref(), Some(&child));
        let FrontendEvent::SubagentActivity(SubagentActivityDto::Delta {
            message_id,
            sequence,
            text,
            ..
        }) = &events[1].payload
        else {
            panic!("second event must be Delta: {events:#?}");
        };
        assert_eq!(message_id, "message-1");
        assert_eq!(*sequence, 1);
        assert_eq!(text, "token [REDACTED]");
        assert_eq!(events[1].request_id.as_ref(), Some(&child));
        let FrontendEvent::SubagentCancelled(cancelled) = &events[2].payload else {
            panic!("third event must be Cancelled: {events:#?}");
        };
        assert_eq!(cancelled.child_id, "child-1");
        assert_eq!(cancelled.parent_session_id, parent);
        assert_eq!(events[2].request_id.as_ref(), Some(&child));
        // The existing child approval rail is unchanged: same parent session,
        // same request routing, and the child id rides `subagent_id`.
        let FrontendEvent::ApprovalNeeded(card) = &events[3].payload else {
            panic!("fourth event must be ApprovalNeeded: {events:#?}");
        };
        assert_eq!(card.subagent_id.as_deref(), Some("child-1"));
        assert_eq!(card.session_id, parent);
        assert_eq!(card.request_id, RequestId::new("subagent-child-1").unwrap());
    }

    #[tokio::test]
    async fn agent_gates_tool_capability_caches_probe_and_keeps_plain_chat_usable() {
        use wiremock::{
            matchers::{body_partial_json, method, path},
            Mock, MockServer, ResponseTemplate,
        };

        let server = MockServer::start().await;
        // Unknown model probe succeeds once (non-streaming, max_tokens: 160), then agent streams.
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({
                "model": "unknown/probed-ok",
                "stream": false,
                "max_tokens": 160
            })))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "choices": [{
                    "message": {
                        "role": "assistant",
                        "content": null,
                        "tool_calls": [{
                            "id": "call_probe",
                            "type": "function",
                            "function": { "name": "skarn_probe_echo", "arguments": "{\"value\":\"ok\"}" }
                        }]
                    }
                }]
            })))
            .expect(1)
            .mount(&server)
            .await;

        let done_sse = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"done\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n"
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_partial_json(serde_json::json!({ "stream": true })))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(done_sse),
            )
            .mount(&server)
            .await;

        let unknown_plain = server.uri();
        let workspace = tempfile::tempdir().expect("workspace");
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: format!("{}/v1", unknown_plain),
            active_model: Some("chat/only".into()),
            agent: Default::default(),
            key_source: ApiKeySource::Fixed(Some("nvapi-secret-key".into())),
        }));
        engine.set_workspace_root(Some(workspace.path().to_path_buf()));
        engine.set_models_and_connection(
            vec![
                Model {
                    id: "chat/only".into(),
                    display_name: "Chat Only".into(),
                    context_window: Some(32_000),
                    price_per_1k_input: 0.0,
                    price_per_1k_output: 0.0,
                    supports_streaming: true,
                    tool_capability: ToolCapability::Unsupported,
                    tool_support_status: ToolSupportStatus::Unsupported,
                    model_category: ModelCategory::Chat,
                    reasoning_capability: skarn_ai::ReasoningCapability::default(),
                    supports_vision: false,
                    available: true,
                    family: String::new(),
                },
                Model {
                    id: "unknown/probed-ok".into(),
                    display_name: "Unknown Ok".into(),
                    context_window: Some(32_000),
                    price_per_1k_input: 0.0,
                    price_per_1k_output: 0.0,
                    supports_streaming: true,
                    tool_capability: ToolCapability::Unknown,
                    tool_support_status: ToolSupportStatus::Unverified,
                    model_category: ModelCategory::Chat,
                    reasoning_capability: skarn_ai::ReasoningCapability::default(),
                    supports_vision: false,
                    available: true,
                    family: String::new(),
                },
                Model {
                    id: "meta/muse-glimmer-30b".into(),
                    display_name: "Muse Glimmer 30B".into(),
                    context_window: Some(32_000),
                    price_per_1k_input: 0.0,
                    price_per_1k_output: 0.0,
                    supports_streaming: true,
                    tool_capability: ToolCapability::Unsupported,
                    tool_support_status: ToolSupportStatus::Unsupported,
                    model_category: ModelCategory::Chat,
                    reasoning_capability: skarn_ai::ReasoningCapability::default(),
                    supports_vision: false,
                    available: false,
                    family: String::new(),
                },
            ],
            ConnectionStatus::Connected,
            Some("chat/only".into()),
        );

        let log = Arc::new(EventLog::new(
            skarn_protocol::CoreInstanceId::new("core-sess-gate").unwrap(),
        ));
        let session_id = engine.new_session().expect("create session");

        // 1. Agent turn on Unsupported model is rejected locally without touching gateway.
        let agent_err = engine
            .send_agent(
                Arc::clone(&log),
                Some(session_id.clone()),
                RequestId::new("req-unsup").unwrap(),
                skarn_protocol::AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: "edit".into(),
                    mode: skarn_protocol::AgentModeDto::Review,
                    model_id: Some("chat/only".into()),
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect_err("unsupported model blocked for agent");
        assert_eq!(agent_err.code, "model_capability_unsupported");
        assert_eq!(server.received_requests().await.unwrap().len(), 0);

        // 2. Plain chat remains usable on Unsupported model without running any tool probe.
        engine
            .send_chat(
                Arc::clone(&log),
                Some(session_id.clone()),
                RequestId::new("req-chat").unwrap(),
                skarn_protocol::ChatRequestDto {
                    session_id: session_id.clone(),
                    message: "hello".into(),
                    model_id: Some("chat/only".into()),
                },
            )
            .expect("plain chat succeeds on unsupported model");
        let deadline = Instant::now() + TEST_TIMEOUT;
        while Instant::now() < deadline {
            let received = server
                .received_requests()
                .await
                .map(|r| !r.is_empty())
                .unwrap_or(false);
            let idle = !engine
                .live_sessions()
                .iter()
                .any(|s| s.active_request_id.is_some());
            if received && idle {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }

        // 3. Retired/unavailable model fails cleanly before any request.
        let retired_err = engine
            .send_agent(
                Arc::clone(&log),
                Some(session_id.clone()),
                RequestId::new("req-retired").unwrap(),
                skarn_protocol::AgentRequestDto {
                    session_id: session_id.clone(),
                    prompt: "hi".into(),
                    mode: skarn_protocol::AgentModeDto::Review,
                    model_id: Some("meta/muse-glimmer-30b".into()),
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: Vec::new(),
                    context_mentions: Vec::new(),
                },
            )
            .expect_err("retired model unavailable");
        assert_eq!(retired_err.code, "model_unavailable");

        // 4. Unknown model probes ONCE (wiremock expect(1) on probe!) and caches for second turn.
        for idx in 0..2 {
            engine
                .send_agent(
                    Arc::clone(&log),
                    Some(session_id.clone()),
                    RequestId::new(format!("req-probe-{idx}")).unwrap(),
                    skarn_protocol::AgentRequestDto {
                        session_id: session_id.clone(),
                        prompt: format!("run {idx}"),
                        mode: skarn_protocol::AgentModeDto::Review,
                        model_id: Some("unknown/probed-ok".into()),
                        reasoning_effort: None,
                        system_instructions: None,
                        temperature: None,
                        editor_context: None,
                        attachments: Vec::new(),
                        context_mentions: Vec::new(),
                    },
                )
                .expect("probed/cached unknown model dispatches");
            // Wait for streaming request to finish before starting second turn.
            let turn_deadline = Instant::now() + TEST_TIMEOUT;
            while Instant::now() < turn_deadline {
                if !engine
                    .live_sessions()
                    .iter()
                    .any(|s| s.active_request_id.is_some())
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        }
    }

    // ------------------------------------------------------------------
    // Stage 3 Integration Tests (Section D invariants & end-to-end)
    // ------------------------------------------------------------------

    fn temp_settings_file(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("skarn-s3-settings-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("settings dir");
        dir.join("settings.json")
    }

    fn write_settings_file(path: &Path, settings: &skarn_settings::Settings) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("settings parent");
        }
        settings.save_to(path).expect("save isolated settings");
    }

    fn desktop_with_settings_path(settings_path: PathBuf) -> DesktopState {
        let state = DesktopState::from_settings_path_with_mutable_key(
            settings_path,
            Arc::new(Mutex::new(Ok(Some("sk-gw-desktop-test-key".into())))),
        );
        seed_supported_test_model(&state);
        state
    }

    #[test]
    fn agent_mutation_rejects_dirty_buffer_and_refreshes_clean_buffer() {
        let root = temp_workspace("s3-dirty-refresh");
        std::fs::write(root.join("dirty.txt"), "dirty-before\n").expect("seed dirty");
        std::fs::write(root.join("clean.txt"), "clean-before\n").expect("seed clean");

        let rounds = vec![
            (
                "write-clean-2",
                answer_round_sse("dirty rejected and clean refreshed", 0.001),
            ),
            (
                "write-dirty-1",
                tool_round_sse(
                    &[(
                        "write-clean-2",
                        "write_file",
                        r#"{"path":"clean.txt","content":"clean-after\n"}"#,
                    )],
                    "writing clean",
                    0.001,
                ),
            ),
            (
                "dirty and clean test",
                tool_round_sse(
                    &[(
                        "write-dirty-1",
                        "write_file",
                        r#"{"path":"dirty.txt","content":"overwritten\n"}"#,
                    )],
                    "writing dirty",
                    0.001,
                ),
            ),
        ];
        let server = mock_gateway(rounds, true);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("dirty.txt").unwrap(),
                },
            ))
            .expect("open dirty.txt");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("clean.txt").unwrap(),
                },
            ))
            .expect("open clean.txt");

        let boot = state.bootstrap();
        let dirty_buf = boot
            .buffers
            .iter()
            .find(|b| b.path.as_str() == "dirty.txt")
            .expect("dirty buffer open")
            .clone();
        let clean_buf = boot
            .buffers
            .iter()
            .find(|b| b.path.as_str() == "clean.txt")
            .expect("clean buffer open")
            .clone();

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ApplyEditorChange {
                    buffer_id: dirty_buf.buffer_id,
                    version: dirty_buf.version,
                    changes: vec![skarn_protocol::TextChange {
                        start: TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        end: TextPosition {
                            line: 0,
                            utf16_column: 0,
                        },
                        replacement: "unsaved-".into(),
                    }],
                },
            ))
            .expect("dirty edit");

        let mut command = send_agent("req-dirty-refresh", "sess-dirty", "dirty and clean test");
        if let FrontendCommand::SendAgent { request, .. } = &mut command {
            request.mode = AgentModeDto::Auto;
        }
        state.trust_workspace(&root).expect("trust workspace");
        state
            .dispatch(envelope(&state, command))
            .expect("send_agent");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        let dirty_result = events
            .iter()
            .find_map(|event| match &event.payload {
                FrontendEvent::ToolResult(res) if res.call_id == "write-dirty-1" => Some(res),
                _ => None,
            })
            .expect("tool result for dirty write");
        assert!(
            dirty_result.is_err,
            "dirty buffer must reject agent mutation"
        );
        assert!(
            dirty_result.result_summary.contains("OpenBufferDirty")
                || dirty_result.result_summary.to_lowercase().contains("dirty"),
            "error should report OpenBufferDirty: {}",
            dirty_result.result_summary
        );
        assert_eq!(
            std::fs::read_to_string(root.join("dirty.txt")).expect("read dirty.txt"),
            "dirty-before\n",
            "dirty target on disk must remain untouched"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("clean.txt")).expect("read clean.txt"),
            "clean-after\n",
            "clean target on disk must be updated"
        );
        let refreshed_clean = events
            .iter()
            .rev()
            .find_map(|event| match &event.payload {
                FrontendEvent::BufferSnapshot(snap)
                    if snap.path.as_str() == "clean.txt" && snap.text == "clean-after\n" =>
                {
                    Some(snap)
                }
                _ => None,
            })
            .expect("refresh_clean_buffers must emit updated BufferSnapshot");
        assert!(refreshed_clean.version > clean_buf.version);

        crate::async_rt::block_on(async { server.verify().await });
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn trust_revocation_mid_turn_aborts_parked_command_and_new_trust_works_without_restart() {
        let root = temp_workspace("s3-trust-revoke");
        let settings_path = temp_settings_file("s3-trust-revoke");
        let mut settings = gateway_settings(String::new());
        let rounds = vec![
            (
                "simple follow-up",
                answer_round_sse("trusted again without restart", 0.001),
            ),
            (
                "run risky cmd",
                tool_round_sse(
                    &[(
                        "cmd-risky-1",
                        "bash",
                        r#"{"command":"New-Item touched.txt -ItemType File"}"#,
                    )],
                    "running command",
                    0.001,
                ),
            ),
        ];
        let server = mock_gateway(rounds, false);
        settings.skarn.base_url = server.uri();
        settings.agent.workspace_trusted = true;
        settings.trust_workspace(&root);
        write_settings_file(&settings_path, &settings);

        let state = desktop_with_settings_path(settings_path.clone());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        state
            .dispatch(envelope(
                &state,
                send_agent("req-risky-1", "sess-trust", "run risky cmd"),
            ))
            .expect("send risky turn");

        let parked_events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ApprovalNeeded(_))
        });
        let approval = find_payload(&parked_events, |payload| match payload {
            FrontendEvent::ApprovalNeeded(dto) => Some(dto.clone()),
            _ => None,
        });
        assert_eq!(
            approval.action_class,
            Some(skarn_protocol::ActionClassDto::CommandGated)
        );
        assert_eq!(approval.risk, Some(skarn_protocol::RiskLevelDto::High));

        // Revoke trust live mid-turn while the bash approval card is parked.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: skarn_protocol::SettingsPatchDto {
                        workspace_trusted: Some(false),
                        ..Default::default()
                    },
                },
            ))
            .expect("revoke trust live");

        let after_revoke = wait_for(&state, |event| {
            matches!(
                &event.payload,
                FrontendEvent::AgentTurnDone(done) if done.request_id.as_str() == "req-risky-1"
            )
        });
        let done_revoked = after_revoke
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::AgentTurnDone(done) if done.request_id.as_str() == "req-risky-1" => {
                    Some(done.clone())
                }
                _ => None,
            })
            .expect("turn done after trust revocation");
        assert!(!done_revoked.completed, "revoked turn must abort");
        assert!(
            !root.join("touched.txt").exists(),
            "revoked bash command must never execute"
        );
        assert!(
            after_revoke.iter().any(|e| matches!(
                &e.payload,
                FrontendEvent::DecisionTrace(trace)
                    if trace.reason_code == "trust_revoked"
                        && trace.phase == skarn_protocol::DecisionPhaseDto::Rejected
            )),
            "DecisionTrace must record trust_revoked rejection"
        );

        // Re-grant trust live and dispatch a new turn WITHOUT restarting DesktopState.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: skarn_protocol::SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("re-grant trust live");
        state
            .dispatch(envelope(
                &state,
                send_agent("req-trust-2", "sess-trust", "simple follow-up"),
            ))
            .expect("new turn must succeed without restart after live trust toggle");

        let done_events = wait_for(&state, |event| {
            matches!(
                &event.payload,
                FrontendEvent::AgentTurnDone(done) if done.request_id.as_str() == "req-trust-2"
            )
        });
        let done2 = done_events
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::AgentTurnDone(done) if done.request_id.as_str() == "req-trust-2" => {
                    Some(done.clone())
                }
                _ => None,
            })
            .expect("follow-up turn done");
        assert!(done2.completed);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(settings_path.parent().unwrap());
    }

    #[test]
    fn turn_checkpoint_aborts_atomically_on_manual_edit_and_roundtrips_clean_undo_reapply() {
        let root = temp_workspace("s3-checkpoint");
        let settings_path = temp_settings_file("s3-checkpoint");

        let rounds = vec![
            (
                "w-new",
                answer_round_sse("updated NOTES.md and created new_file.txt", 0.001),
            ),
            (
                "checkpoint two files",
                tool_round_sse(
                    &[
                        (
                            "w-notes",
                            "write_file",
                            r#"{"path":"NOTES.md","content":"agent-notes-v2\n"}"#,
                        ),
                        (
                            "w-new",
                            "write_file",
                            r#"{"path":"new_file.txt","content":"brand-new-v1\n"}"#,
                        ),
                    ],
                    "editing two files",
                    0.001,
                ),
            ),
        ];
        let server = mock_gateway(rounds, true);
        write_settings_file(&settings_path, &gateway_settings(server.uri()));
        let state = desktop_with_settings_path(settings_path.clone());

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFile {
                    path: skarn_protocol::WorkspacePath::new("NOTES.md").unwrap(),
                },
            ))
            .expect("open NOTES.md");

        let mut command = send_agent("req-cp-1", "sess-cp", "checkpoint two files");
        if let FrontendCommand::SendAgent { request, .. } = &mut command {
            request.mode = AgentModeDto::Auto;
        }
        state.trust_workspace(&root).expect("trust workspace");
        state
            .dispatch(envelope(&state, command))
            .expect("send checkpoint turn");

        let events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        let summary = events
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::TurnCheckpointUpdated(cp) => Some(cp.clone()),
                _ => None,
            })
            .expect("TurnCheckpointUpdated emitted");
        assert!(!summary.undone);
        assert_eq!(summary.files.len(), 2);
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("NOTES.md"),
            "agent-notes-v2\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("new_file.txt")).expect("new_file.txt"),
            "brand-new-v1\n"
        );

        // Simulate human manual edit on disk: Undo must abort atomically with zero partial mutations!
        std::fs::write(root.join("NOTES.md"), "human-manual-edit\n").expect("manual edit");
        let conflict_err = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::UndoAgentTurn {
                    session_id: summary.session_id.clone(),
                    turn_id: summary.turn_id.clone(),
                },
            ))
            .expect_err("manual edit must trigger atomic conflict abort");
        assert_eq!(conflict_err.code, "checkpoint_conflict");
        assert!(
            root.join("new_file.txt").exists(),
            "conflict abort must NOT delete new_file.txt (all-or-nothing)"
        );

        // Restore expected post-turn bytes, then perform clean Undo + Reapply round-trip.
        std::fs::write(root.join("NOTES.md"), "agent-notes-v2\n").expect("restore after bytes");
        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::UndoAgentTurn {
                    session_id: summary.session_id.clone(),
                    turn_id: summary.turn_id.clone(),
                },
            ))
            .expect("clean undo succeeds");
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("undone NOTES.md"),
            "notes-body-xyz\n"
        );
        assert!(
            !root.join("new_file.txt").exists(),
            "existed_before == false file must be removed on Undo"
        );

        state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::ReapplyAgentTurn {
                    session_id: summary.session_id.clone(),
                    turn_id: summary.turn_id.clone(),
                },
            ))
            .expect("clean reapply succeeds");
        assert_eq!(
            std::fs::read_to_string(root.join("NOTES.md")).expect("reapplied NOTES.md"),
            "agent-notes-v2\n"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("new_file.txt")).expect("recreated new_file.txt"),
            "brand-new-v1\n"
        );

        crate::async_rt::block_on(async { server.verify().await });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(settings_path.parent().unwrap());
    }

    #[test]
    fn untrusted_workspace_skips_workspace_rules_and_loads_global_rules_only() {
        let root = temp_workspace("s3-rules");
        let settings_path = temp_settings_file("s3-rules");
        let app_data_dir = settings_path.parent().unwrap().to_path_buf();

        std::fs::write(app_data_dir.join("AGENTS.md"), "GLOBAL_RULE_MARKER_777\n")
            .expect("global AGENTS.md");
        std::fs::write(root.join("AGENTS.md"), "WORKSPACE_AGENTS_SECRET_888\n")
            .expect("workspace AGENTS.md");
        std::fs::create_dir_all(root.join(".skarn")).expect(".skarn dir");
        std::fs::write(
            root.join(".skarn").join("rules"),
            "WORKSPACE_SKARN_RULE_999\n",
        )
        .expect("workspace .skarn/rules");

        let server = mock_gateway(vec![("rules check", answer_round_sse("ok", 0.001))], true);
        let mut settings = gateway_settings(server.uri());
        settings.agent.workspace_trusted = false;
        write_settings_file(&settings_path, &settings);

        let state = desktop_with_settings_path(settings_path.clone());
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        let boot = state.bootstrap();
        let global = boot
            .rules_in_effect
            .iter()
            .find(|r| r.scope == skarn_protocol::RuleScopeDto::Global)
            .expect("global rule loaded");
        assert!(global.active);
        let ws_rules: Vec<_> = boot
            .rules_in_effect
            .iter()
            .filter(|r| r.scope == skarn_protocol::RuleScopeDto::Workspace)
            .collect();
        assert_eq!(ws_rules.len(), 2);
        assert!(ws_rules
            .iter()
            .all(|r| !r.active && r.inactive_reason.as_deref() == Some("workspace_untrusted")));

        let mut cmd = send_agent("req-rules-1", "sess-rules", "rules check");
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd {
            request.attachments.push(skarn_protocol::AttachmentDto {
                path: Some(skarn_protocol::WorkspacePath::new("NOTES.md").unwrap()),
                kind: skarn_protocol::AttachmentKindDto::File,
                selection: None,
                label: Some("Primary note".into()),
                mime_type: None,
                data_base64: None,
                name: None,
                width: None,
                height: None,
            });
        }
        state.dispatch(envelope(&state, cmd)).expect("send_agent");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        let requests =
            crate::async_rt::block_on(async { server.received_requests().await }).unwrap();
        let body = String::from_utf8_lossy(&requests[0].body);
        assert!(body.contains("GLOBAL_RULE_MARKER_777"));
        assert!(!body.contains("WORKSPACE_AGENTS_SECRET_888"));
        assert!(!body.contains("WORKSPACE_SKARN_RULE_999"));
        assert!(body.contains("[file] NOTES.md (Primary note)"));

        // Grant trust live -> workspace rules become active immediately via RulesLoaded.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SettingsUpdate {
                    patch: skarn_protocol::SettingsPatchDto {
                        workspace_trusted: Some(true),
                        ..Default::default()
                    },
                },
            ))
            .expect("trust workspace live");
        let trusted_boot = state.bootstrap();
        assert!(trusted_boot
            .rules_in_effect
            .iter()
            .filter(|r| r.scope == skarn_protocol::RuleScopeDto::Workspace)
            .all(|r| r.active));

        crate::async_rt::block_on(async { server.verify().await });
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn question_countdown_and_high_risk_grant_ceiling_enforced_in_desktop_dispatch() {
        let root = temp_workspace("s3-question-ceiling");
        let rounds = vec![
            (
                "user denied this action",
                answer_round_sse("understood, not deleting", 0.001),
            ),
            (
                "delete-1",
                tool_round_sse(
                    &[("delete-1", "delete_file", r#"{"path":"NOTES.md"}"#)],
                    "asking delete",
                    0.001,
                ),
            ),
            (
                "Choice A",
                tool_round_sse(
                    &[("delete-1", "delete_file", r#"{"path":"NOTES.md"}"#)],
                    "now delete",
                    0.001,
                ),
            ),
            (
                "question and delete test",
                tool_round_sse(
                    &[(
                        "q-1",
                        "ask_user_question",
                        r#"{"questions":[{"question":"Which option?","options":[{"label":"Choice A","description":"first"}]}]}"#,
                    )],
                    "asking question",
                    0.001,
                ),
            ),
        ];
        let server = mock_gateway(rounds, false);
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));

        state
            .dispatch(envelope(
                &state,
                send_agent("req-qc-1", "sess-qc", "question and delete test"),
            ))
            .expect("send_agent");

        // 1. Non-destructive Question carries 300s countdown + supports retroactive pause.
        let q_events = wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::ApprovalNeeded(_))
        });
        let q_approval = find_payload(&q_events, |payload| match payload {
            FrontendEvent::ApprovalNeeded(dto) => Some(dto.clone()),
            _ => None,
        });
        assert!(q_approval
            .question_timeout
            .as_ref()
            .is_some_and(|qt| qt.auto_continue_allowed && !qt.paused && !qt.timed_out));

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetQuestionCountdown {
                    request_id: q_approval.request_id.clone(),
                    approval_id: q_approval.approval_id.clone(),
                    paused: true,
                },
            ))
            .expect("pause countdown");
        let paused_events = wait_for(&state, |event| {
            matches!(
                &event.payload,
                FrontendEvent::QuestionCountdownUpdated(u) if u.timeout.paused
            )
        });
        assert!(paused_events.iter().any(|e| matches!(
            &e.payload,
            FrontendEvent::QuestionCountdownUpdated(u)
                if u.approval_id == q_approval.approval_id && u.timeout.paused
        )));

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::AgentDecision {
                    request_id: q_approval.request_id.clone(),
                    approval_id: q_approval.approval_id.clone(),
                    decision: DecisionDto::Answer,
                    resolution: Some(skarn_protocol::AgentDecisionResolutionDto::Question {
                        option_id: Some("Choice A".into()),
                        text: None,
                    }),
                },
            ))
            .expect("answer question");

        // 2. Destructive delete_file NEVER carries auto_continue question_timeout & rejects AllowProject.
        let d_approval = wait_for_new_approval(&state, Some(q_approval.approval_id.as_str()));
        let d_events = wait_for(&state, |event| {
            matches!(
                &event.payload,
                FrontendEvent::ApprovalNeeded(dto) if dto.approval_id == d_approval.approval_id
            )
        });
        let d_card = d_events
            .iter()
            .rev()
            .find_map(|e| match &e.payload {
                FrontendEvent::ApprovalNeeded(dto) if dto.approval_id == d_approval.approval_id => {
                    Some(dto.clone())
                }
                _ => None,
            })
            .expect("delete approval card");
        assert!(d_card.question_timeout.is_none());
        assert_eq!(d_card.risk, Some(skarn_protocol::RiskLevelDto::High));

        let ceiling_err = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::AgentDecision {
                    request_id: d_card.request_id.clone(),
                    approval_id: d_card.approval_id.clone(),
                    decision: DecisionDto::Approve,
                    resolution: Some(skarn_protocol::AgentDecisionResolutionDto::Scoped {
                        grant: skarn_protocol::GrantDecisionDto::AllowProject,
                        target_pattern: None,
                    }),
                },
            ))
            .expect_err("High-risk AllowProject must fail with grant_exceeds_risk_ceiling");
        assert_eq!(ceiling_err.code, "grant_exceeds_risk_ceiling");

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::AgentDecision {
                    request_id: d_card.request_id,
                    approval_id: d_card.approval_id,
                    decision: DecisionDto::Deny,
                    resolution: None,
                },
            ))
            .expect("deny delete");

        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });
        assert!(root.join("NOTES.md").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn w1_session_effort_isolation_pin_persistence_task_commands_and_image_bounds() {
        let root = temp_workspace("w1-desktop");
        let app_data_dir = temp_workspace("w1-appdata");
        let settings_path = app_data_dir.join("settings.json");
        let server = mock_gateway(
            vec![("describe image", answer_round_sse("seen", 0.001))],
            true,
        );
        let settings = gateway_settings(server.uri());
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        // 1. Create two sessions; setting effort in A does not mutate B.
        let sess_a = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session A")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let sess_b = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session B")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetSessionReasoningEffort {
                    session_id: sess_a.clone(),
                    effort: Some("xhigh".into()),
                },
            ))
            .expect("set effort on A");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SetSessionPinned {
                    session_id: sess_a.clone(),
                    pinned: true,
                },
            ))
            .expect("pin A");

        let boot = state.bootstrap();
        let dto_a = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_a)
            .unwrap();
        let dto_b = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_b)
            .unwrap();
        assert_eq!(dto_a.reasoning_effort.as_deref(), Some("xhigh"));
        assert!(dto_a.pinned);
        assert!(dto_a.created_at.is_some());
        assert!(dto_a.updated_at.is_some());
        assert_ne!(dto_b.reasoning_effort.as_deref(), Some("xhigh"));
        assert!(!dto_b.pinned);

        // Reload from disk preserves pinned + reasoning_effort
        let store = skarn_ai::AgentSessionStore::new(&root);
        let reloaded = store.load_state(sess_a.as_str()).unwrap().unwrap();
        assert!(reloaded.pinned);
        assert_eq!(reloaded.reasoning_effort.as_deref(), Some("xhigh"));

        // 2. Task mutations write to PlanStore + todos.json and emit TodosChanged
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::MutateSessionTasks {
                    session_id: sess_a.clone(),
                    op: skarn_protocol::TaskMutationOp::Add {
                        title: "Run tests".into(),
                        active_form: Some("Running tests".into()),
                    },
                },
            ))
            .expect("add task");
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::ToggleSessionTask {
                    session_id: sess_a.clone(),
                    task_id: "todo-1".into(),
                    status: TodoStatusDto::Completed,
                },
            ))
            .expect("toggle task");
        let saved_todos = store.load_todos(sess_a.as_str()).unwrap();
        assert_eq!(saved_todos.len(), 1);
        assert_eq!(saved_todos[0].status, skarn_ai::TodoStatus::Completed);
        assert_eq!(saved_todos[0].active_form.as_deref(), Some("Running tests"));

        // 3. Multimodal image attachment validation (rejects bad MIME / >4 images; accepts valid PNG)
        let mut bad_mime = send_agent("req-bad-mime", sess_a.as_str(), "describe image");
        if let FrontendCommand::SendAgent { request, .. } = &mut bad_mime {
            request.attachments.push(skarn_protocol::AttachmentDto {
                path: None,
                kind: skarn_protocol::AttachmentKindDto::Image,
                selection: None,
                label: None,
                mime_type: Some("image/svg+xml".into()),
                data_base64: Some("PHN2Zz4=".into()),
                name: Some("bad.svg".into()),
                width: None,
                height: None,
            });
        }
        let err = state
            .dispatch_result(envelope(&state, bad_mime))
            .expect_err("svg mime rejected");
        assert_eq!(err.code, "invalid_attachment");

        let mut too_many = send_agent("req-too-many", sess_a.as_str(), "describe image");
        if let FrontendCommand::SendAgent { request, .. } = &mut too_many {
            for idx in 0..5 {
                request.attachments.push(skarn_protocol::AttachmentDto {
                    path: None,
                    kind: skarn_protocol::AttachmentKindDto::Image,
                    selection: None,
                    label: None,
                    mime_type: Some("image/png".into()),
                    data_base64: Some("iVBORw0KGgo=".into()),
                    name: Some(format!("img-{idx}.png")),
                    width: None,
                    height: None,
                });
            }
        }
        let err = state
            .dispatch_result(envelope(&state, too_many))
            .expect_err(">4 images rejected");
        assert_eq!(err.code, "invalid_attachment");

        state.sessions().set_models_and_connection(
            vec![Model {
                id: "test-model".into(),
                display_name: "Test Vision Model".into(),
                context_window: Some(128_000),
                price_per_1k_input: 0.0,
                price_per_1k_output: 0.0,
                supports_streaming: true,
                tool_capability: ToolCapability::Supported,
                tool_support_status: ToolSupportStatus::Verified,
                model_category: ModelCategory::Chat,
                reasoning_capability: skarn_ai::ReasoningCapability::default(),
                supports_vision: true,
                available: true,
                family: "test".into(),
            }],
            ConnectionStatus::Connected,
            Some("test-model".into()),
        );
        let mut valid_img = send_agent("req-good-img", sess_a.as_str(), "describe image");
        if let FrontendCommand::SendAgent { request, .. } = &mut valid_img {
            request.attachments.push(skarn_protocol::AttachmentDto {
                path: None,
                kind: skarn_protocol::AttachmentKindDto::Image,
                selection: None,
                label: None,
                mime_type: Some("image/png".into()),
                data_base64: Some("iVBORw0KGgo=".into()),
                name: Some("clip.png".into()),
                width: Some(1),
                height: Some(1),
            });
        }
        state
            .dispatch(envelope(&state, valid_img))
            .expect("valid image dispatches");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        let reqs = crate::async_rt::block_on(async { server.received_requests().await }).unwrap();
        let wire_body = String::from_utf8_lossy(&reqs[0].body);
        assert!(wire_body.contains("data:image/png;base64,iVBORw0KGgo="));

        // Zero raw base64 in transcript, telemetry, or events
        let transcript = std::fs::read_to_string(
            store
                .session_dir(sess_a.as_str())
                .unwrap()
                .join(skarn_ai::TRANSCRIPT_FILE),
        )
        .unwrap();
        assert!(!transcript.contains("iVBORw0KGgo="));
        for rec in state.sessions().telemetry_snapshot() {
            let s = serde_json::to_string(&rec).unwrap();
            assert!(!s.contains("iVBORw0KGgo="));
        }

        // User MessageDto preserves attached images in live chat state AND after disk reload.
        let boot_with_img = state.bootstrap();
        let user_msg = boot_with_img
            .chat
            .messages
            .iter()
            .find(|m| {
                m.session_id == sess_a && m.role == MessageRole::User && m.text == "describe image"
            })
            .expect("user message in bootstrap");
        assert_eq!(user_msg.images.len(), 1);
        assert_eq!(user_msg.images[0].name.as_deref(), Some("clip.png"));
        assert_eq!(user_msg.images[0].mime_type, "image/png");
        assert_eq!(user_msg.images[0].width, Some(1));
        assert_eq!(user_msg.images[0].height, Some(1));
        assert_eq!(
            user_msg.images[0].preview_data_url,
            "data:image/png;base64,iVBORw0KGgo="
        );

        let reloaded_session = state
            .sessions()
            .load_session_from_disk(&sess_a)
            .expect("reload session from disk");
        let reloaded_user = reloaded_session
            .messages
            .iter()
            .find(|m| m.role == MessageRole::User && m.text == "describe image")
            .expect("reloaded user message");
        assert_eq!(reloaded_user.images.len(), 1);
        assert_eq!(reloaded_user.images[0].name.as_deref(), Some("clip.png"));
        assert_eq!(
            reloaded_user.images[0].preview_data_url,
            "data:image/png;base64,iVBORw0KGgo="
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn p1_mid_session_model_switch_routes_on_wire_and_stamps_turn_metadata() {
        let root = temp_workspace("p1-model-switch");
        let app_data_dir = temp_workspace("p1-model-switch-appdata");
        let settings_path = app_data_dir.join("settings.json");
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("turn-1"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse("reply one", 0.001)),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("turn-2"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse("reply two", 0.001)),
                )
                .mount(&server)
                .await;
            server
        });
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        let mk_model = |id: &str| Model {
            id: id.into(),
            display_name: id.into(),
            context_window: Some(128_000),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
            family: "test".into(),
        };
        state.sessions().set_models_and_connection(
            vec![mk_model("model-a"), mk_model("model-b")],
            ConnectionStatus::Connected,
            Some("model-a".into()),
        );
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let mut cmd1 = send_agent("req-switch-1", sess_id.as_str(), "turn-1");
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd1 {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd1)).expect("turn 1");
        let events1 = wait_for(
            &state,
            |event| matches!(&event.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-switch-1"),
        );
        let done1 = events1
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-switch-1" => {
                    Some(d)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(done1.model_id.as_deref(), Some("model-a"));

        // Switch model mid-session via set_active_model, then send with model_id: None.
        state
            .set_active_model("model-b")
            .expect("switch active model mid-session");
        let boot_switched = state.bootstrap();
        assert_eq!(boot_switched.active_model_id.as_deref(), Some("model-b"));
        let sess_after_switch = boot_switched
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        assert_eq!(sess_after_switch.model_id.as_deref(), Some("model-b"));

        let mut cmd2 = send_agent("req-switch-2", sess_id.as_str(), "turn-2");
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd2 {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd2)).expect("turn 2");
        let events2 = wait_for(
            &state,
            |event| matches!(&event.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-switch-2"),
        );
        let done2 = events2
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-switch-2" => {
                    Some(d)
                }
                _ => None,
            })
            .unwrap();
        assert_eq!(done2.model_id.as_deref(), Some("model-b"));

        let reqs = crate::async_rt::block_on(async { server.received_requests().await }).unwrap();
        assert_eq!(reqs.len(), 2);
        let wire_0: serde_json::Value = serde_json::from_slice(&reqs[0].body).unwrap();
        let wire_1: serde_json::Value = serde_json::from_slice(&reqs[1].body).unwrap();
        assert_eq!(wire_0["model"], "model-a");
        assert_eq!(wire_1["model"], "model-b");

        let boot_final = state.bootstrap();
        let sess_final = boot_final
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        let assistant_models: Vec<Option<&str>> = boot_final
            .chat
            .messages
            .iter()
            .filter(|m| {
                sess_final.message_ids.contains(&m.message_id)
                    && matches!(m.role, skarn_protocol::MessageRole::Assistant)
            })
            .map(|m| m.model_id.as_deref())
            .collect();
        assert_eq!(assistant_models, vec![Some("model-a"), Some("model-b")]);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn p1_turn_error_classification_and_stale_error_cleared_on_next_turn() {
        let root = temp_workspace("p1-stale-err");
        let app_data_dir = temp_workspace("p1-stale-err-appdata");
        let settings_path = app_data_dir.join("settings.json");
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(wiremock::matchers::body_partial_json(
                    serde_json::json!({ "model": "model-a" }),
                ))
                .respond_with(
                    ResponseTemplate::new(400).set_body_string("unknown variant 'enabled'"),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(wiremock::matchers::body_partial_json(
                    serde_json::json!({ "model": "model-b" }),
                ))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse("recovered ok", 0.001)),
                )
                .mount(&server)
                .await;
            server
        });
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        let mk_model = |id: &str| Model {
            id: id.into(),
            display_name: id.into(),
            context_window: Some(128_000),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
            family: "test".into(),
        };
        state.sessions().set_models_and_connection(
            vec![mk_model("model-a"), mk_model("model-b")],
            ConnectionStatus::Connected,
            Some("model-a".into()),
        );
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let mut fail_cmd = send_agent("req-err-1", sess_id.as_str(), "turn-fail-400");
        if let FrontendCommand::SendAgent { request, .. } = &mut fail_cmd {
            request.model_id = Some("model-a".into());
        }
        state.dispatch(envelope(&state, fail_cmd)).expect("turn 1");
        let events_err = wait_for(
            &state,
            |event| matches!(&event.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-err-1"),
        );
        let done_err = events_err
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-err-1" => Some(d),
                _ => None,
            })
            .unwrap();
        assert!(!done_err.completed);
        let turn_err = done_err.error.expect("failed turn emits structured error");
        assert!(!turn_err.is_auth_error);
        assert_eq!(turn_err.http_status, Some(400));

        let boot_failed = state.bootstrap();
        let sess_failed = boot_failed
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        let live_err = sess_failed
            .last_error
            .as_ref()
            .expect("session carries last_error after failure");
        assert!(!live_err.is_auth_error);
        assert_eq!(live_err.http_status, Some(400));

        let store = skarn_ai::AgentSessionStore::new(&root);
        let disk_failed = store.load_state(sess_id.as_str()).unwrap().unwrap();
        let disk_err = disk_failed
            .last_error
            .as_ref()
            .expect("disk state carries last_error");
        assert!(!disk_err.is_auth_error);
        assert_eq!(disk_err.http_status, Some(400));

        // Turn 2 on Model B clears stale last_error cleanly.
        let mut ok_cmd = send_agent("req-err-2", sess_id.as_str(), "turn-recover-200");
        if let FrontendCommand::SendAgent { request, .. } = &mut ok_cmd {
            request.model_id = Some("model-b".into());
        }
        state.dispatch(envelope(&state, ok_cmd)).expect("turn 2");
        let events_ok = wait_for(
            &state,
            |event| matches!(&event.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-err-2"),
        );
        let done_ok = events_ok
            .into_iter()
            .find_map(|event| match event.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-err-2" => Some(d),
                _ => None,
            })
            .unwrap();
        assert!(done_ok.completed);
        assert!(done_ok.error.is_none());

        let boot_cleared = state.bootstrap();
        let sess_cleared = boot_cleared
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        assert!(sess_cleared.last_error.is_none());

        let disk_cleared = store.load_state(sess_id.as_str()).unwrap().unwrap();
        assert!(disk_cleared.last_error.is_none());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn pass_h1_project_and_scratch_persistence_preserves_metadata_across_reloads() {
        let proj_a = temp_workspace("h1-proj-alpha");
        let proj_b = temp_workspace("h1-proj-beta");
        let app_data_dir = temp_workspace("h1-proj-appdata");
        let settings_path = app_data_dir.join("settings.json");
        let server = mock_gateway(
            vec![
                ("alpha prompt", answer_round_sse("alpha ok", 0.001)),
                ("beta prompt", answer_round_sse("beta ok", 0.001)),
                ("scratch prompt", answer_round_sse("scratch ok", 0.001)),
            ],
            false,
        );
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);

        let state = desktop_with_settings_path(settings_path.clone());
        seed_supported_test_model(&state);

        // Project A
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: proj_a.to_string_lossy().into_owned(),
                },
            ))
            .expect("select Project A");
        let boot_a = state.bootstrap();
        assert!(boot_a.active_project_path.is_some());
        let sess_a = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session in Project A")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        state
            .dispatch(envelope(
                &state,
                send_agent("req-a", sess_a.as_str(), "alpha prompt"),
            ))
            .unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-a"),
        );

        // Switch to Project B -> Project A chat stays preserved on disk
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: proj_b.to_string_lossy().into_owned(),
                },
            ))
            .expect("select Project B");
        let sess_b = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session in Project B")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        state
            .dispatch(envelope(
                &state,
                send_agent("req-b", sess_b.as_str(), "beta prompt"),
            ))
            .unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-b"),
        );

        // Clear active project -> Scratch / No Project mode
        state
            .dispatch(envelope(&state, FrontendCommand::ClearActiveProject))
            .expect("clear_active_project");
        let boot_scratch = state.bootstrap();
        assert_eq!(boot_scratch.active_project_path, None);
        assert_eq!(boot_scratch.recent_projects.len(), 2);

        let sess_s = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new scratch session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        state
            .dispatch(envelope(
                &state,
                send_agent("req-s", sess_s.as_str(), "scratch prompt"),
            ))
            .unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-s"),
        );

        // Reload fresh DesktopState from same settings_path -> verify all 3 scopes & recent_projects!
        let reloaded = desktop_with_settings_path(settings_path);
        seed_supported_test_model(&reloaded);
        let r_boot_scratch = reloaded.bootstrap();
        assert_eq!(r_boot_scratch.active_project_path, None);
        assert_eq!(r_boot_scratch.recent_projects.len(), 2);
        let scratch_summary = r_boot_scratch
            .agent_sessions
            .iter()
            .find(|s| s.session_id == sess_s)
            .expect("scratch session persisted across reload");
        assert_eq!(scratch_summary.project_path, None);
        assert_eq!(scratch_summary.project_name, None);

        reloaded
            .dispatch(envelope(
                &reloaded,
                FrontendCommand::SelectProject {
                    path: proj_a.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let a_summary = reloaded
            .bootstrap()
            .agent_sessions
            .iter()
            .find(|s| s.session_id == sess_a)
            .expect("Project A session preserved")
            .clone();
        assert!(a_summary.project_path.is_some());
        assert_eq!(
            a_summary.project_name.as_deref(),
            Some(skarn_settings::project_basename(&proj_a).as_str())
        );

        reloaded
            .dispatch(envelope(
                &reloaded,
                FrontendCommand::SelectProject {
                    path: proj_b.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let b_summary = reloaded
            .bootstrap()
            .agent_sessions
            .iter()
            .find(|s| s.session_id == sess_b)
            .expect("Project B session preserved")
            .clone();
        assert!(b_summary.project_path.is_some());
        assert_eq!(
            b_summary.project_name.as_deref(),
            Some(skarn_settings::project_basename(&proj_b).as_str())
        );

        let _ = std::fs::remove_dir_all(&proj_a);
        let _ = std::fs::remove_dir_all(&proj_b);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn pass_h1_mid_session_handoff_scrubs_foreign_thinking_and_injects_boundary() {
        let root = temp_workspace("h1-handoff-scrub");
        let app_data_dir = temp_workspace("h1-handoff-scrub-appdata");
        let settings_path = app_data_dir.join("settings.json");

        // Model A emits a reasoning_content delta (wrapped by client as `<think>...</think>`)
        // plus an opaque `<thought_signature>` tag inside content.
        let model_a_sse = sse(&[
            serde_json::json!({
                "choices": [{ "delta": { "reasoning_content": "secret-deep-thought-from-model-a" } }]
            }),
            content_chunk("<thought_signature>opaque-gemini-sig-999</thought_signature>\nClean visible answer from A."),
            usage_chunk("stop", 100, 50, 0.001),
        ]);
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("turn-1"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(model_a_sse),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("turn-2"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse("Continued seamlessly as B.", 0.001)),
                )
                .mount(&server)
                .await;
            server
        });

        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        let mk_model = |id: &str| Model {
            id: id.into(),
            display_name: id.into(),
            context_window: Some(128_000),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
            family: "test".into(),
        };
        state.sessions().set_models_and_connection(
            vec![
                mk_model("deepseek/deepseek-r1"),
                mk_model("anthropic/claude-sonnet-4"),
            ],
            ConnectionStatus::Connected,
            Some("deepseek/deepseek-r1".into()),
        );
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: root.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .unwrap()
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let mut cmd1 = send_agent("req-h1-t1", sess_id.as_str(), "turn-1");
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd1 {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd1)).unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-h1-t1"),
        );

        // Switch model via HandoffSessionModel command
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::HandoffSessionModel {
                    session_id: sess_id.clone(),
                    target_model_id: "anthropic/claude-sonnet-4".into(),
                    compact: false,
                },
            ))
            .expect("explicit handoff command");

        let mut cmd2 = send_agent("req-h1-t2", sess_id.as_str(), "turn-2");
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd2 {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd2)).unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-h1-t2"),
        );

        let reqs = crate::async_rt::block_on(async { server.received_requests().await }).unwrap();
        assert_eq!(reqs.len(), 2);
        let wire_1 = String::from_utf8_lossy(&reqs[1].body);
        assert!(!wire_1.contains("secret-deep-thought-from-model-a"));
        assert!(!wire_1.contains("opaque-gemini-sig-999"));
        assert!(wire_1.contains("Clean visible answer from A."));
        assert!(wire_1.contains("anthropic/claude-sonnet-4"));
        assert!(wire_1.contains("deepseek/deepseek-r1"));

        let boot = state.bootstrap();
        let sess = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        assert_eq!(sess.handoff_events.len(), 1);
        assert_eq!(
            sess.handoff_events[0].mode,
            skarn_protocol::ModelHandoffModeDto::Carried
        );
        assert_eq!(sess.handoff_events[0].from_model_id, "deepseek/deepseek-r1");
        assert_eq!(
            sess.handoff_events[0].to_model_id,
            "anthropic/claude-sonnet-4"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn pass_h1_compacted_handoff_triggers_on_compact_flag_and_75pct_threshold() {
        let root = temp_workspace("h1-handoff-compact");
        let app_data_dir = temp_workspace("h1-handoff-compact-appdata");
        let settings_path = app_data_dir.join("settings.json");

        // Long first prompt (> 900 chars -> > 225 tokens, which exceeds 75% of a 256-token target window).
        let long_prompt = format!(
            "Refactor modules {} and keep all tests passing.",
            "alpha ".repeat(160)
        );
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            // Mount summary fallback matcher first (wiremock matches in mount order)
            // so handoff summary call returning 503 exercises extractive fallback.
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("Immediate Next Step"))
                .respond_with(ResponseTemplate::new(503))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("alpha "))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse(
                            "Decided to keep backward compatibility across modules.",
                            0.001,
                        )),
                )
                .mount(&server)
                .await;
            server
        });
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        let mk_model = |id: &str, cw: u32| Model {
            id: id.into(),
            display_name: id.into(),
            context_window: Some(cw),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
            family: "test".into(),
        };
        state.sessions().set_models_and_connection(
            vec![
                mk_model("large-model", 128_000),
                mk_model("small-ctx-model", 256),
            ],
            ConnectionStatus::Connected,
            Some("large-model".into()),
        );
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: root.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .unwrap()
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let mut cmd1 = send_agent("req-compact-1", sess_id.as_str(), &long_prompt);
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd1 {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd1)).unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-compact-1"),
        );

        // Switch to small-ctx-model with compact: false -> >75% threshold triggers Compacted handoff!
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::HandoffSessionModel {
                    session_id: sess_id.clone(),
                    target_model_id: "small-ctx-model".into(),
                    compact: false,
                },
            ))
            .expect("compacted handoff via context-window threshold");

        let boot = state.bootstrap();
        let sess = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        assert_eq!(sess.handoff_events.len(), 1);
        assert_eq!(
            sess.handoff_events[0].mode,
            skarn_protocol::ModelHandoffModeDto::Compacted
        );
        let summary = sess.handoff_events[0]
            .summary
            .as_deref()
            .expect("compacted handoff carries summary packet");
        assert!(summary.contains("## Goal"));
        assert!(summary.contains("## Key Decisions"));
        assert!(summary.contains("## Files Touched"));
        assert!(summary.contains("## Open Tasks"));
        assert!(summary.contains("## Immediate Next Step"));

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn send_agent_resolves_file_and_skill_mentions_safely_and_blocks_traversal() {
        let temp = tempfile::tempdir().expect("tempdir");
        let root = temp.path().join("workspace");
        let outside_file = temp.path().join("outside.txt");
        let settings_path = temp.path().join("settings.json");

        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join(".agents/skills/craft-guard")).unwrap();
        std::fs::write(
            root.join("src/bridge.rs"),
            "// test bridge\nconst TOKEN: &str = \"sk-proj-secret1234567890abcdef\";\n",
        )
        .unwrap();
        std::fs::write(
            root.join(".agents/skills/craft-guard/SKILL.md"),
            "---\nname: craft-guard\ndescription: Enforce design tokens\n---\nUse Studio v3 tokens strictly.\n",
        )
        .unwrap();
        std::fs::write(&outside_file, "TOP_SECRET_OUTSIDE_DATA").unwrap();

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("src/bridge.rs"))
                .and(body_string_contains("Use Studio v3 tokens strictly."))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(answer_round_sse("Inspected context.", 0.001)),
                )
                .expect(1)
                .mount(&server)
                .await;
            server
        });

        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        seed_supported_test_model(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: root.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .unwrap()
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        // Valid @file + @skill mention succeeds, injects scrubbed context, and persists mention badges.
        let cmd = FrontendCommand::SendAgent {
            request_id: RequestId::new("req-mentions-ok").unwrap(),
            request: AgentRequestDto {
                session_id: sess_id.clone(),
                prompt: "Inspect these context items".into(),
                model_id: Some("test-model".into()),
                mode: AgentModeDto::Review,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: vec![
                    skarn_protocol::ContextMentionDto {
                        kind: skarn_protocol::ContextMentionKindDto::File,
                        label: "bridge.rs".into(),
                        path: Some("src/bridge.rs".into()),
                        content: None,
                        metadata: None,
                    },
                    skarn_protocol::ContextMentionDto {
                        kind: skarn_protocol::ContextMentionKindDto::Skill,
                        label: "craft-guard".into(),
                        path: Some(".agents/skills/craft-guard/SKILL.md".into()),
                        content: None,
                        metadata: Some("workspace".into()),
                    },
                ],
            },
        };
        state.dispatch(envelope(&state, cmd)).unwrap();
        wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-mentions-ok"),
        );

        // Raw secret must NEVER reach the model wire payload.
        let recorded = crate::async_rt::block_on(server.received_requests()).unwrap();
        assert_eq!(recorded.len(), 1);
        let wire_body = String::from_utf8_lossy(&recorded[0].body);
        assert!(
            !wire_body.contains("sk-proj-secret1234567890abcdef"),
            "Resolved @file context must scrub API secrets before model injection"
        );

        let boot = state.bootstrap();
        let user_msg = boot
            .chat
            .messages
            .iter()
            .find(|m| m.session_id == sess_id && m.role == skarn_protocol::MessageRole::User)
            .expect("persisted user message");
        assert_eq!(user_msg.context_mentions.len(), 2);

        // Traversal outside workspace root fails closed BEFORE hitting model transport (Mock::expect(1)).
        let bad_cmd = FrontendCommand::SendAgent {
            request_id: RequestId::new("req-mentions-traversal").unwrap(),
            request: AgentRequestDto {
                session_id: sess_id,
                prompt: "Leak outside file".into(),
                model_id: Some("test-model".into()),
                mode: AgentModeDto::Review,
                reasoning_effort: None,
                system_instructions: None,
                temperature: None,
                editor_context: None,
                attachments: Vec::new(),
                context_mentions: vec![skarn_protocol::ContextMentionDto {
                    kind: skarn_protocol::ContextMentionKindDto::File,
                    label: "outside.txt".into(),
                    path: Some("../outside.txt".into()),
                    content: None,
                    metadata: None,
                }],
            },
        };
        let err = state
            .dispatch(envelope(&state, bad_cmd))
            .expect_err("path traversal in @file mention must fail closed");
        let err_text = format!("{err:?}");
        assert!(
            err_text.contains("outside")
                || err_text.contains("traversal")
                || err_text.contains("refused"),
            "unexpected traversal error: {err_text}"
        );
    }

    #[test]
    fn context_window_usage_updates_on_turn_model_switch_and_compaction() {
        let root = temp_workspace("ctx-usage-projection");
        let app_data_dir = temp_workspace("ctx-usage-projection-appdata");
        let settings_path = app_data_dir.join("settings.json");

        let large_prompt = format!("Analyze codebase {}", "token ".repeat(600));
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("Immediate Next Step"))
                .respond_with(ResponseTemplate::new(503))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("Analyze codebase"))
                .respond_with(
                    ResponseTemplate::new(200)
                        .insert_header("content-type", "text/event-stream")
                        .set_body_string(sse(&[
                            content_chunk("Initial analysis complete."),
                            usage_chunk("stop", 14_000, 1_000, 0.01),
                        ])),
                )
                .mount(&server)
                .await;
            server
        });
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        let mk_model = |id: &str, cw: u32| Model {
            id: id.into(),
            display_name: id.into(),
            context_window: Some(cw),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
            family: "test".into(),
        };
        state.sessions().set_models_and_connection(
            vec![
                mk_model("model-200k", 200_000),
                mk_model("model-32k", 32_000),
            ],
            ConnectionStatus::Connected,
            Some("model-200k".into()),
        );
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::SelectProject {
                    path: root.to_string_lossy().into_owned(),
                },
            ))
            .unwrap();
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .unwrap()
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        // 1. Run turn on 200k model -> AgentTurnDone carries provider usage (15,000 / 200,000).
        let mut cmd = send_agent("req-ctx-1", sess_id.as_str(), &large_prompt);
        if let FrontendCommand::SendAgent { request, .. } = &mut cmd {
            request.model_id = None;
        }
        state.dispatch(envelope(&state, cmd)).unwrap();
        let done_events = wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-ctx-1"),
        );
        let turn_usage = done_events
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-ctx-1" => {
                    d.context_usage.clone()
                }
                _ => None,
            })
            .expect("turn context_usage");
        assert_eq!(turn_usage.used_tokens, 15_000);
        assert_eq!(turn_usage.context_window, 200_000);
        assert!(!turn_usage.is_estimated);

        // 2. Switch model mid-session without compacting -> context_window recalculates to 32,000.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::HandoffSessionModel {
                    session_id: sess_id.clone(),
                    target_model_id: "model-32k".into(),
                    compact: false,
                },
            ))
            .unwrap();
        let boot_switched = state.bootstrap();
        let sess_switched = boot_switched
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        let switched_usage = sess_switched
            .context_usage
            .as_ref()
            .expect("switched context_usage");
        assert_eq!(switched_usage.used_tokens, 15_000);
        assert_eq!(switched_usage.context_window, 32_000);

        // 3. Trigger /compact -> used_tokens drops cleanly to post-compaction estimate.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::HandoffSessionModel {
                    session_id: sess_id.clone(),
                    target_model_id: "model-32k".into(),
                    compact: true,
                },
            ))
            .unwrap();
        let boot_compacted = state.bootstrap();
        let sess_compacted = boot_compacted
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .unwrap();
        let compacted_usage = sess_compacted
            .context_usage
            .as_ref()
            .expect("compacted context_usage");
        assert!(compacted_usage.is_estimated);
        assert!(compacted_usage.used_tokens < switched_usage.used_tokens);

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn system_prompt_injects_local_date_without_per_second_drift() {
        let payload = agent_payload(None);
        let first = system_prompt(&payload, Path::new("C:/repo"), "");
        std::thread::sleep(std::time::Duration::from_millis(20));
        let second = system_prompt(&payload, Path::new("C:/repo"), "");

        let date_line = first
            .lines()
            .find(|line| line.starts_with("Current local date: "))
            .expect("system prompt must include Current local date header");
        assert!(date_line.contains(", UTC"));
        assert!(date_line.contains('(') && date_line.contains(')'));
        // Date-only granularity keeps prompt identical across turns on the same day.
        assert_eq!(first, second);
    }

    #[test]
    fn system_prompt_strips_windows_verbatim_prefix_from_workspace_root() {
        let payload = agent_payload(None);
        let win_prompt = system_prompt(&payload, Path::new(r"\\?\E:\Projects\Skarn"), "");
        assert!(win_prompt.contains(r"Workspace Root: E:\Projects\Skarn"));
        assert!(!win_prompt.contains(r"\\?\"));

        let unc_prompt = system_prompt(&payload, Path::new(r"\\?\UNC\server\share\repo"), "");
        assert!(unc_prompt.contains(r"Workspace Root: \\server\share\repo"));
        assert!(!unc_prompt.contains(r"\\?\"));
    }

    #[test]
    fn completed_turn_with_failed_tool_clears_running_and_stays_idle_not_failed() {
        let root = temp_workspace("failed-tool-still-idle");
        let app_data_dir = temp_workspace("failed-tool-still-idle-data");
        let settings_path = app_data_dir.join("settings.json");
        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("turn-fail-400"))
                .respond_with(
                    ResponseTemplate::new(400)
                        .set_body_string(r#"{"error":{"message":"bad request"}}"#),
                )
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("checking file"))
                .respond_with(ResponseTemplate::new(200).set_body_string(answer_round_sse(
                    "Recovered from missing file cleanly.",
                    0.001,
                )))
                .mount(&server)
                .await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .and(body_string_contains("check missing file"))
                .respond_with(ResponseTemplate::new(200).set_body_string(tool_round_sse(
                    &[("c1", "read_file", r#"{"path":"does_not_exist.txt"}"#)],
                    "checking file",
                    0.001,
                )))
                .mount(&server)
                .await;
            server
        });
        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = desktop_with_settings_path(settings_path);
        seed_supported_test_model(&state);
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::OpenFolderAt {
                    root: root.to_string_lossy().into_owned(),
                },
            ))
            .expect("open folder");

        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        state
            .dispatch(envelope(
                &state,
                send_agent("req-tool-err-1", sess_id.as_str(), "check missing file"),
            ))
            .expect("send agent");

        let events = wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-tool-err-1"),
        );
        let saw_tool_error = events.iter().any(|e| {
            matches!(
                &e.payload,
                FrontendEvent::ToolResult(res) if res.is_err
            )
        });
        assert!(saw_tool_error, "expected failed ToolResult in turn stream");

        let done = events
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-tool-err-1" => {
                    Some(d.clone())
                }
                _ => None,
            })
            .expect("AgentTurnDone present");
        assert!(done.completed);
        assert!(
            done.error.is_none(),
            "tool failure in a completed turn must NOT fail the session"
        );

        let snap = state.agents_snapshot();
        let live = snap
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .expect("session in snapshot");
        assert!(
            live.active_request_id.is_none(),
            "active_request_id must be cleared on turn completion"
        );
        assert!(
            live.last_error.is_none(),
            "live snapshot last_error must remain None when turn completed cleanly"
        );
        assert_eq!(
            live.state.as_ref().map(|s| s.state),
            Some(AgentPhase::Done),
            "projected state must transition to Done"
        );

        let boot = state.bootstrap();
        let meta = boot
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .expect("session metadata");
        assert!(
            meta.last_error.is_none(),
            "session last_error must remain None when turn completed cleanly"
        );

        // Unhandled turn failure clears running flag AND sets last_error.
        state
            .dispatch(envelope(
                &state,
                send_agent("req-turn-err-2", sess_id.as_str(), "turn-fail-400"),
            ))
            .expect("send failing turn");
        let fail_events = wait_for(
            &state,
            |e| matches!(&e.payload, FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-turn-err-2"),
        );
        let done_fail = fail_events
            .iter()
            .find_map(|e| match &e.payload {
                FrontendEvent::AgentTurnDone(d) if d.request_id.as_str() == "req-turn-err-2" => {
                    Some(d.clone())
                }
                _ => None,
            })
            .expect("AgentTurnDone after turn error");
        assert!(!done_fail.completed);
        assert!(done_fail.error.is_some());

        let snap_after_fail = state.agents_snapshot();
        let live_after_fail = snap_after_fail
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .expect("session after turn fail");
        assert!(
            live_after_fail.active_request_id.is_none(),
            "active_request_id must be cleared on unhandled turn error"
        );
        assert!(
            live_after_fail.last_error.is_some(),
            "live snapshot last_error must be populated on unhandled turn error"
        );
        assert_eq!(
            live_after_fail.state.as_ref().map(|s| s.state),
            Some(AgentPhase::Done)
        );
        let boot_after_fail = state.bootstrap();
        let meta_after_fail = boot_after_fail
            .chat
            .sessions
            .iter()
            .find(|s| s.session_id == sess_id)
            .expect("meta after turn fail");
        assert!(
            meta_after_fail.last_error.is_some(),
            "unhandled turn error must populate session last_error"
        );

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&app_data_dir);
    }

    #[test]
    fn derive_session_title_strips_boilerplate_and_detects_placeholders() {
        assert!(is_placeholder_session_title(""));
        assert!(is_placeholder_session_title("New Agent Session"));
        assert!(is_placeholder_session_title("new session"));
        assert!(is_placeholder_session_title("Untitled session"));
        assert!(!is_placeholder_session_title("Fix composer sliver"));

        assert_eq!(
            derive_session_title("Please can you fix the composer sliver artifact in composer.rs?"),
            "Fix the Composer Sliver Artifact"
        );
        assert_eq!(
            derive_session_title("Hey Skarn, help me refactor runtime_bridge.rs!"),
            "Refactor runtime_bridge.rs"
        );
        assert_eq!(derive_session_title("   "), "Image prompt");
    }

    #[test]
    fn session_auto_title_strips_prompt_boilerplate_and_preserves_manual_rename() {
        let t1 = derive_session_title(
            "DO NOT edit any files like foo.rs. Audit pre-v0.2 craft in apps/skarn-gpui/src/composer.rs",
        );
        assert_eq!(t1, "Audit Pre-v0.2 Craft");
        assert!((3..=6).contains(&t1.split_whitespace().count()));

        let t2 = derive_session_title(
            "Branch: Create `feat/ux-leap-transcript-and-sidebar` off `main`\n\nGoal: Fix inspector resize tables",
        );
        assert_eq!(t2, "Fix Inspector Resize Tables");
        assert!((3..=6).contains(&t2.split_whitespace().count()));

        let t3 = derive_session_title(
            "```rust\nfn main() {}\n```\n/fix Tighten transcript scroll jitter in apps/skarn-gpui/src/transcript.rs",
        );
        assert_eq!(t3, "Tighten Transcript Scroll Jitter");
        assert!((3..=6).contains(&t3.split_whitespace().count()));

        // `should_auto_retitle` flags raw prompt noise, never flags manual custom titles.
        assert!(should_auto_retitle(
            "DO NOT edit any files like foo.rs",
            false
        ));
        assert!(should_auto_retitle(
            "Branch: Create feat/ux-leap off main",
            false
        ));
        assert!(should_auto_retitle("```rust fn main() {}```", false));
        assert!(!should_auto_retitle("DO NOT edit anything", true));
        assert!(!should_auto_retitle("Branch: My Custom Name", true));
        assert!(!should_auto_retitle("Fix Inspector Resize Tables", false));

        // Verify rename_session sets `title_is_custom = true` and blocks subsequent auto-retitle.
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let state = desktop_with_settings_path(settings_path);
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };
        let _ = state
            .dispatch_result(envelope(
                &state,
                FrontendCommand::RenameSession {
                    session_id: sess_id.clone(),
                    title: "My Custom Thread".into(),
                },
            ))
            .expect("rename session");
        let live = state
            .sessions()
            .live_sessions()
            .into_iter()
            .find(|s| s.session_id == sess_id)
            .expect("session exists");
        assert_eq!(live.title, "My Custom Thread");
        assert!(live.title_is_custom);
        assert!(!should_auto_retitle(&live.title, live.title_is_custom));

        let sessions = state.sessions();
        let mut inner = sessions.inner.lock().unwrap();
        let _ = begin_turn(
            &mut inner,
            &RequestId::new("req-custom-title").unwrap(),
            &sess_id,
            "Branch: Create feat/other\n\nGoal: Overwrite custom title attempt",
            None,
            Vec::new(),
            Vec::new(),
        )
        .expect("begin turn");
        let after = inner.sessions.get(&sess_id).expect("session after turn");
        assert_eq!(after.title, "My Custom Thread");
        assert!(after.title_is_custom);
    }

    #[test]
    fn session_auto_title_skips_full_negative_constraint_sentence() {
        let t1 = derive_session_title(
            "DO NOT edit any files or run any tools. Do a thorough architectural walkthrough of Skarn's GPUI streaming",
        );
        assert_ne!(t1.to_ascii_lowercase(), "any files");
        assert!(
            !t1.to_ascii_lowercase().contains("any files"),
            "title should skip full constraint sentence, got {t1:?}"
        );
        assert!(
            t1.to_ascii_lowercase().contains("architectural"),
            "expected meaningful title, got {t1:?}"
        );
        assert!((3..=6).contains(&t1.split_whitespace().count()));

        let t2 = derive_session_title(
            "DO NOT edit any files or run any tools.\nNever modify Cargo.toml!\nDo a thorough architectural walkthrough of Skarn's GPUI streaming",
        );
        assert_ne!(t2.to_ascii_lowercase(), "any files");
        assert!(
            t2.to_ascii_lowercase().contains("architectural"),
            "expected meaningful title after multiline constraints, got {t2:?}"
        );

        let t3 = derive_session_title(
            "DO NOT edit any files or run any tools! Architectural walkthrough of Skarn streaming",
        );
        assert_ne!(t3.to_ascii_lowercase(), "any files");
        assert!(
            t3.to_ascii_lowercase().contains("architectural"),
            "expected meaningful title after exclamation constraint, got {t3:?}"
        );
    }

    #[test]
    fn image_send_blocks_text_only_models_and_cloud_endpoints_under_local_only() {
        let dir = tempfile::tempdir().expect("tempdir");
        let settings_path = dir.path().join("settings.json");
        let mut settings = gateway_settings("https://api.openai.com/v1".into());
        settings.agent.local_only = true;
        write_settings_file(&settings_path, &settings);

        let state = desktop_with_settings_path(settings_path.clone());
        seed_supported_test_model(&state);
        let sess_id = match state
            .dispatch_result(envelope(&state, FrontendCommand::NewSession))
            .expect("new session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let img_att = skarn_protocol::AttachmentDto {
            path: None,
            kind: AttachmentKindDto::Image,
            selection: None,
            label: Some("shot.png".into()),
            mime_type: Some("image/png".into()),
            data_base64: Some("iVBORw0KGgo=".into()),
            name: Some("shot.png".into()),
            width: Some(1),
            height: Some(1),
        };

        // 1. local_only blocks non-loopback cloud image sends immediately.
        let cloud_err = state
            .dispatch(envelope(
                &state,
                FrontendCommand::SendAgent {
                    request_id: RequestId::new("req-img-local-block").unwrap(),
                    request: AgentRequestDto {
                        session_id: sess_id.clone(),
                        prompt: "describe this".into(),
                        model_id: Some("test-model".into()),
                        mode: AgentModeDto::Review,
                        reasoning_effort: None,
                        system_instructions: None,
                        temperature: None,
                        editor_context: None,
                        attachments: vec![img_att.clone()],
                        context_mentions: Vec::new(),
                    },
                },
            ))
            .expect_err("local_only must block cloud image send");
        assert_eq!(cloud_err.code, "local_only_blocked");

        // 2. Local loopback Ollama endpoint is allowed by local_only, so vision check runs.
        let mut local_settings = gateway_settings("http://127.0.0.1:11434/api/chat".into());
        local_settings.agent.local_only = true;
        write_settings_file(&settings_path, &local_settings);
        let local_state = desktop_with_settings_path(settings_path);
        seed_supported_test_model(&local_state);
        let local_sess = match local_state
            .dispatch_result(envelope(&local_state, FrontendCommand::NewSession))
            .expect("new local session")
        {
            skarn_protocol::CommandResultDto::NewSession(res) => res.session_id,
            other => panic!("unexpected result: {other:?}"),
        };

        let vision_err = local_state
            .dispatch(envelope(
                &local_state,
                FrontendCommand::SendAgent {
                    request_id: RequestId::new("req-img-vision-block").unwrap(),
                    request: AgentRequestDto {
                        session_id: local_sess,
                        prompt: "describe this".into(),
                        model_id: Some("test-model".into()),
                        mode: AgentModeDto::Review,
                        reasoning_effort: None,
                        system_instructions: None,
                        temperature: None,
                        editor_context: None,
                        attachments: vec![img_att],
                        context_mentions: Vec::new(),
                    },
                },
            ))
            .expect_err("text-only model must block image send");
        assert_eq!(vision_err.code, "vision_unsupported");
    }

    #[test]
    fn mid_flight_steering_notes_queue_cancel_and_drain_once() {
        let queue = Arc::new(Mutex::new(Vec::new()));
        let stream = SteeringChatStream::new((), Arc::clone(&queue));

        // Enqueue two notes, cancel the first.
        let n1 = QueuedSteeringNote {
            id: "s1".into(),
            text: "ignore this".into(),
        };
        let n2 = QueuedSteeringNote {
            id: "s2".into(),
            text: "focus on error handling".into(),
        };
        {
            let mut g = queue.lock().unwrap();
            g.push(n1);
            g.push(n2);
            g.retain(|n| n.id != "s1");
        }

        let mut req = skarn_ai::ChatRequest::new(
            "test-model".to_string(),
            vec![ChatMessage::user("refactor module")],
        );
        assert_eq!(stream.drain_into_request(&mut req), 1);
        assert_eq!(req.messages.len(), 2);
        assert!(req.messages[1].content.contains("focus on error handling"));
        assert!(!req.messages[1].content.contains("ignore this"));

        // Second drain is a no-op (delivered exactly once).
        assert_eq!(stream.drain_into_request(&mut req), 0);
        assert_eq!(req.messages.len(), 2);

        // SessionEngine API smoke test.
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        });
        let tmp_ws = tempfile::tempdir().expect("tempdir");
        engine.set_workspace_root(Some(tmp_ws.path().to_path_buf()));
        let sid = engine.new_session().expect("new session");
        assert!(engine.queue_steering_note(&sid, "   ".into()).is_none());
        let queued = engine
            .queue_steering_note(&sid, "skip benchmarks".into())
            .expect("queued");
        assert_eq!(engine.queued_steering_notes(&sid).len(), 1);
        assert!(engine.cancel_steering_note(&sid, &queued.id));
        assert!(!engine.cancel_steering_note(&sid, &queued.id));
        assert!(engine.queued_steering_notes(&sid).is_empty());
    }

    #[test]
    fn can_steer_session_and_unconsumed_steering_survive_turn_end_and_cancel() {
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        });
        let tmp_ws = tempfile::tempdir().expect("tempdir");
        engine.set_workspace_root(Some(tmp_ws.path().to_path_buf()));
        let sid = engine.new_session().expect("new session");
        assert!(!engine.can_steer_session(&sid));

        let req_id = RequestId::new("req_steer_cap").unwrap();
        {
            let mut inner = engine.inner.lock().unwrap();
            let sess = inner.sessions.get_mut(&sid).unwrap();
            sess.active_request = Some(req_id.clone());
        }
        assert!(engine.can_steer_session(&sid));

        let note = engine
            .queue_steering_note(
                &sid,
                "> Replying to previous response:\n> hi\n\ncheck this".into(),
            )
            .expect("queued");
        engine.finish_agent(&req_id, &sid, None, Vec::new(), None, None);
        let unconsumed = engine.take_unconsumed_steering_notes(&sid);
        assert_eq!(unconsumed.len(), 1);
        assert_eq!(unconsumed[0].id, note.id);
        assert!(engine.take_unconsumed_steering_notes(&sid).is_empty());
    }

    #[test]
    fn partial_turn_iteration_cap_persists_completed_tool_history_for_continue() {
        let state = DesktopState::with_settings(skarn_settings::Settings::default());
        let log = Arc::new(EventLog::new(state.core_instance_id()));
        let engine = Arc::new(SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret-token".into())),
        }));
        let tmp_ws = tempfile::tempdir().expect("tempdir");
        engine.set_workspace_root(Some(tmp_ws.path().to_path_buf()));
        let session_id = engine.new_session().expect("new session");
        let request_id = RequestId::new("req-cap-1").unwrap();
        let turn_id = TurnId::new("turn-cap-1").unwrap();

        {
            let mut inner = engine.inner.lock().unwrap();
            let session = inner.sessions.get_mut(&session_id).unwrap();
            push_message(
                session,
                fresh_message_id(),
                MessageRole::User,
                "Audit release files".into(),
                None,
                None,
                Vec::new(),
                Vec::new(),
            );
            session.durable_entries = session.messages.len();
        }
        engine.flush_session(&session_id);

        let initial_conv = vec![
            ChatMessage::system("system prompt"),
            ChatMessage::user("Audit release files"),
        ];
        let initial_conv_len = initial_conv.len();
        let mut assistant_r1 = ChatMessage::assistant("Checking git and changelog.");
        assistant_r1.tool_calls = Some(vec![skarn_ai::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"CHANGELOG.md"}"#.into(),
        }]);
        let mut assistant_r2 = ChatMessage::assistant("");
        assistant_r2.tool_calls = Some(vec![skarn_ai::ToolCall {
            id: "c2".into(),
            name: "bash".into(),
            arguments: r#"{"command":"git status"}"#.into(),
        }]);
        let mut full_conv = initial_conv;
        full_conv.push(assistant_r1);
        full_conv.push(ChatMessage::tool_result(
            "c1",
            "CHANGELOG v0.1.1 secret-token",
        ));
        full_conv.push(assistant_r2);
        full_conv.push(ChatMessage::tool_result("c2", "clean working tree"));

        let report = skarn_ai::AgentTurnReport {
            summary: AgentSummary {
                iterations: 2,
                tools_used: 2,
                approved: 0,
                denied: 0,
                tokens: 200,
                cost_usd: 0.01,
                completed: false,
            },
            end: skarn_ai::TurnEnd::IterationCap { limit: 2 },
            final_message: "Checking git and changelog.".into(),
            conversation: full_conv,
            model_id: Some("test-model".into()),
            error_code: Some("agent_turn_failed".into()),
            is_auth_error: false,
            http_status: None,
            latest_usage: None,
        };

        let (tx, rx) = mpsc::unbounded_channel();
        tx.send(skarn_ai::AgentEvent::ToolCallStarted(skarn_ai::ToolCall {
            id: "c1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"CHANGELOG.md"}"#.into(),
        }))
        .unwrap();
        tx.send(skarn_ai::AgentEvent::ToolResult(
            skarn_ai::ToolResult::success("c1", "CHANGELOG v0.1.1"),
        ))
        .unwrap();
        tx.send(skarn_ai::AgentEvent::ToolCallStarted(skarn_ai::ToolCall {
            id: "c2".into(),
            name: "bash".into(),
            arguments: r#"{"command":"git status"}"#.into(),
        }))
        .unwrap();
        tx.send(skarn_ai::AgentEvent::ToolResult(
            skarn_ai::ToolResult::success("c2", "clean working tree"),
        ))
        .unwrap();
        tx.send(skarn_ai::AgentEvent::TurnDone(report.clone()))
            .unwrap();
        drop(tx);

        crate::async_rt::block_on(async {
            let join = tokio::spawn(async move { report });
            agent_relay(AgentRelayCtx {
                log: Arc::clone(&log),
                engine: Arc::clone(&engine),
                request_id,
                session_id: session_id.clone(),
                turn_id,
                model_id: "test-model".into(),
                api_key: "secret-token".into(),
                events_rx: rx,
                join,
                initial_conv_len,
                is_cold_start: false,
                warm_sessions: Arc::new(Mutex::new(std::collections::BTreeSet::new())),
            })
            .await;
        });

        // Simulate user sending `continue` and inspect prompt tail sent to model.
        let tail = {
            let mut inner = engine.inner.lock().unwrap();
            let session = inner.sessions.get_mut(&session_id).unwrap();
            // User + A1(c1) + T1 + A2(c2) + T2 (no duplicate final_message).
            assert_eq!(session.messages.len(), 5);
            assert_eq!(session.durable_entries, 5);
            push_message(
                session,
                fresh_message_id(),
                MessageRole::User,
                "continue".into(),
                None,
                None,
                Vec::new(),
                Vec::new(),
            );
            conversation_tail_for_turn(session)
        };
        assert_eq!(tail.len(), 6);
        assert_eq!(tail[0].role, skarn_ai::Role::User);
        assert_eq!(tail[1].role, skarn_ai::Role::Assistant);
        assert_eq!(tail[1].tool_calls.as_ref().unwrap()[0].id, "c1");
        assert_eq!(tail[2].role, skarn_ai::Role::Tool);
        assert_eq!(tail[2].tool_call_id.as_deref(), Some("c1"));
        assert!(!tail[2].content.contains("secret-token"));
        assert!(tail[2].content.contains("CHANGELOG v0.1.1"));
        assert_eq!(tail[3].role, skarn_ai::Role::Assistant);
        assert_eq!(tail[3].tool_calls.as_ref().unwrap()[0].id, "c2");
        assert_eq!(tail[4].role, skarn_ai::Role::Tool);
        assert_eq!(tail[4].tool_call_id.as_deref(), Some("c2"));
        assert_eq!(tail[4].content, "clean working tree");
        assert_eq!(tail[5].role, skarn_ai::Role::User);
        assert_eq!(tail[5].content, "continue");

        // On-disk transcript has zero duplicate tool records.
        let store = AgentSessionStore::new(tmp_ws.path());
        let entries = store.load_transcript(session_id.as_str()).unwrap().entries;
        let call_count = entries
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::ToolCalls { .. }))
            .count();
        let result_count = entries
            .iter()
            .filter(|e| matches!(e, TranscriptEntry::Tool { .. }))
            .count();
        assert_eq!(call_count, 2);
        assert_eq!(result_count, 2);

        // Verify disk-loaded orphan tool call before `continue` is sanitized out.
        let mut inner = engine.inner.lock().unwrap();
        let session = inner.sessions.get_mut(&session_id).unwrap();
        let mut orphan_msg = ChatMessage::assistant("");
        orphan_msg.tool_calls = Some(vec![skarn_ai::ToolCall {
            id: "c_orphan".into(),
            name: "bash".into(),
            arguments: "{}".into(),
        }]);
        session.messages.push(stored_message(&orphan_msg, 1));
        push_message(
            session,
            fresh_message_id(),
            MessageRole::User,
            "continue again".into(),
            None,
            None,
            Vec::new(),
            Vec::new(),
        );
        let cleaned = conversation_tail_for_turn(session);
        assert!(!cleaned.iter().any(|m| {
            m.tool_calls
                .as_ref()
                .is_some_and(|calls| calls.iter().any(|c| c.id == "c_orphan"))
        }));
    }

    #[test]
    fn set_session_expected_branch_persists_and_context_breakdown_sums_cleanly() {
        let (sys_rules, tools) = estimate_system_and_tools_breakdown(AgentModeDto::Review, 800);
        assert_eq!(sys_rules, 600);
        assert!(tools > 0);

        let dir = tempfile::tempdir().expect("tempdir");
        let engine = SessionEngine::new(EngineConfig {
            base_url: "http://127.0.0.1:1".into(),
            active_model: None,
            agent: skarn_settings::AgentSettings::default(),
            key_source: ApiKeySource::Fixed(Some("secret".into())),
        });
        engine.set_workspace_root(Some(dir.path().to_path_buf()));
        let sid = engine.new_session().expect("new session");
        engine
            .set_session_expected_branch(&sid, Some("release/v0.2".to_string()))
            .expect("set expected branch");
        let loaded = engine.load_session_from_disk(&sid).expect("reload");
        assert_eq!(loaded.branch_name.as_deref(), Some("release/v0.2"));
    }

    #[test]
    fn edit_message_rewinds_strictly_clears_turn_state_and_closes_external_plane() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        // 1. Durable conversation-only rewind (even after side-effecting tool calls; files kept).
        let root = temp_workspace("edit-msg");
        seed_session_store(&root, "sess-edit");
        let durable = skarn_ai::AgentSessionStore::new(&root);
        let mut prefix = durable.load_transcript("sess-edit").unwrap().entries;
        let split = prefix
            .iter()
            .position(|entry| {
                matches!(entry, TranscriptEntry::User { content, .. } if content == "second prompt")
            })
            .unwrap();
        prefix.splice(
            split..split,
            [
                TranscriptEntry::ToolCalls {
                    id: "batch-edit".into(),
                    timestamp: 1,
                    calls: vec![skarn_ai::ToolCall {
                        id: "write-edit".into(),
                        name: "write_file".into(),
                        arguments: r#"{"path":"kept.txt","content":"kept"}"#.into(),
                    }],
                },
                TranscriptEntry::Tool {
                    id: "write-edit-result".into(),
                    timestamp: 2,
                    call_id: "write-edit".into(),
                    ok: true,
                    content: "written".into(),
                },
            ],
        );
        durable.rewrite_transcript("sess-edit", &prefix).unwrap();
        std::fs::write(root.join("kept.txt"), "kept").unwrap();

        let server = mock_gateway(
            vec![(
                "edited second prompt",
                sse(&[
                    content_chunk("edited answer"),
                    usage_chunk("stop", 10, 5, 0.001),
                ]),
            )],
            true,
        );
        let state = DesktopState::with_settings(gateway_settings(server.uri()));
        seed_supported_test_model(&state);
        state.sessions().set_workspace_root(Some(root.clone()));
        let session = SessionId::new("sess-edit").expect("id");
        state
            .sessions()
            .switch_session(&session)
            .expect("restore before edit");

        let chat = state.bootstrap().chat;
        let target_mid = chat
            .messages
            .iter()
            .find(|m| m.role == MessageRole::User && m.text == "second prompt")
            .expect("second user message")
            .message_id
            .clone();
        let asst_mid = chat
            .messages
            .iter()
            .find(|m| m.role == MessageRole::Assistant && m.text == "second answer old")
            .expect("second assistant message")
            .message_id
            .clone();

        // Empty content with no attachments is rejected cleanly.
        let empty_err = state
            .dispatch(envelope(
                &state,
                FrontendCommand::EditMessage {
                    session_id: session.clone(),
                    message_id: target_mid.clone(),
                    content: "   ".into(),
                    attachments: Vec::new(),
                },
            ))
            .expect_err("empty edit must fail");
        assert_eq!(empty_err.code, "empty_prompt");

        // Non-user message is rejected cleanly.
        let role_err = state
            .dispatch(envelope(
                &state,
                FrontendCommand::EditMessage {
                    session_id: session.clone(),
                    message_id: asst_mid,
                    content: "edited".into(),
                    attachments: Vec::new(),
                },
            ))
            .expect_err("assistant edit must fail");
        assert_eq!(role_err.code, "not_a_user_message");

        // Valid edit rewinds strictly from target_mid, keeps kept.txt, and dispatches edited turn.
        state
            .dispatch(envelope(
                &state,
                FrontendCommand::EditMessage {
                    session_id: session.clone(),
                    message_id: target_mid,
                    content: "edited second prompt".into(),
                    attachments: Vec::new(),
                },
            ))
            .expect("edit accepted");
        wait_for(&state, |event| {
            matches!(event.payload, FrontendEvent::AgentTurnDone(_))
        });

        let transcript = durable.load_transcript("sess-edit").expect("transcript");
        let user_texts: Vec<&str> = transcript
            .entries
            .iter()
            .filter_map(|e| match e {
                TranscriptEntry::User { content, .. } => Some(content.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(user_texts, vec!["first prompt", "edited second prompt"]);
        assert!(!transcript.entries.iter().any(|e| matches!(
            e,
            TranscriptEntry::Assistant { content, .. } if content == "second answer old"
        )));
        assert_eq!(
            std::fs::read_to_string(root.join("kept.txt")).unwrap(),
            "kept",
            "conversation-only rewind must leave files on disk untouched"
        );

        // 2. External plane handle close_session is invoked before dispatching edited turn.
        struct CloseTrackingPlane {
            id: PlaneId,
            closes: Arc<AtomicUsize>,
            turns: Arc<AtomicUsize>,
        }
        impl crate::plane::ExecutionPlane for CloseTrackingPlane {
            fn descriptor(&self) -> skarn_protocol::PlaneDescriptor {
                skarn_protocol::PlaneDescriptor {
                    id: self.id.clone(),
                    kind: skarn_protocol::PlaneKind::CustomAcp,
                    display_name: "Fake ACP".into(),
                    capabilities: skarn_protocol::PlaneCapabilities::default(),
                    available: true,
                    resolved_path: None,
                    auth_state: skarn_protocol::PlaneAuthState::Authenticated,
                    models: Vec::new(),
                    account_label: None,
                    slash_commands: Vec::new(),
                }
            }
            fn start_turn(
                &self,
                _engine: &Arc<SessionEngine>,
                _request: crate::plane::PlaneTurnRequest,
            ) -> Result<(), ProtocolErrorDto> {
                self.turns.fetch_add(1, Ordering::SeqCst);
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
            fn close_session(&self, _session_id: &SessionId) {
                self.closes.fetch_add(1, Ordering::SeqCst);
            }
        }

        let ext_id = PlaneId::new("fake_acp_edit").expect("plane id");
        let closes = Arc::new(AtomicUsize::new(0));
        let turns = Arc::new(AtomicUsize::new(0));
        state
            .sessions()
            .planes()
            .register(Arc::new(CloseTrackingPlane {
                id: ext_id.clone(),
                closes: Arc::clone(&closes),
                turns: Arc::clone(&turns),
            }));
        let ext_sid = SessionId::new("sess-ext-edit").expect("ext sid");
        let ext_mid = MessageId::new("m-ext-u1").expect("ext mid");
        let sessions_arc = state.sessions();
        {
            let mut inner = sessions_arc.inner.lock().unwrap();
            let mut s = ChatSession::new("External edit session".into(), 1);
            s.durable = false;
            s.plane_id = ext_id.clone();
            s.pending_tool_name = Some("stale_tool".into());
            s.messages.push(StoredMessage {
                message_id: ext_mid.clone(),
                role: MessageRole::User,
                text: "old external prompt".into(),
                retry: None,
                tool_calls: None,
                tool_call_id: None,
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
                ok: true,
                timestamp: 1,
            });
            inner.sessions.insert(ext_sid.clone(), s);
        }
        sessions_arc
            .edit_message(
                state.event_log(),
                Some(ext_sid.clone()),
                ext_sid.clone(),
                ext_mid,
                "new external prompt".into(),
                Vec::new(),
            )
            .expect("external edit accepted");
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        assert_eq!(turns.load(Ordering::SeqCst), 1);
        let pending_tool = sessions_arc
            .inner
            .lock()
            .unwrap()
            .sessions
            .get(&ext_sid)
            .unwrap()
            .pending_tool_name
            .clone();
        assert_eq!(pending_tool, None);
    }

    #[test]
    fn handoff_releases_session_locks_during_summary_io_and_rejects_stale_revision() {
        let app_data_dir = temp_workspace("handoff-rev-race-appdata");
        let settings_path = app_data_dir.join("settings.json");

        let server = crate::async_rt::block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("POST"))
                .and(path("/v1/chat/completions"))
                .respond_with(
                    ResponseTemplate::new(503).set_delay(std::time::Duration::from_millis(300)),
                )
                .mount(&server)
                .await;
            server
        });

        let settings = gateway_settings(format!("{}/v1", server.uri()));
        write_settings_file(&settings_path, &settings);
        let state = Arc::new(desktop_with_settings_path(settings_path));
        let engine = state.sessions();
        let mk_model = |id: &str| Model {
            id: id.into(),
            display_name: id.into(),
            family: "test".into(),
            context_window: Some(128_000),
            price_per_1k_input: 0.0,
            price_per_1k_output: 0.0,
            supports_streaming: true,
            tool_capability: ToolCapability::Supported,
            tool_support_status: ToolSupportStatus::Verified,
            model_category: ModelCategory::Chat,
            reasoning_capability: skarn_ai::ReasoningCapability::default(),
            supports_vision: false,
            available: true,
        };
        {
            let mut inner = engine.inner.lock().unwrap();
            inner.models = vec![mk_model("model-a"), mk_model("model-b")];
            inner.active_model = Some("model-a".into());
        }

        let sid = SessionId::new("handoff-race-session").unwrap();
        {
            let mut inner = engine.inner.lock().unwrap();
            let mut session = ChatSession::new("Race test".into(), 1);
            session.model = Some("model-a".into());
            push_message(
                &mut session,
                fresh_message_id(),
                MessageRole::User,
                "Initial prompt".into(),
                None,
                None,
                Vec::new(),
                Vec::new(),
            );
            push_message(
                &mut session,
                fresh_message_id(),
                MessageRole::Assistant,
                "Initial reply".into(),
                None,
                Some("model-a".into()),
                Vec::new(),
                Vec::new(),
            );
            inner.sessions.insert(sid.clone(), session);
            inner.active_session = Some(sid.clone());
        }

        let worker_engine = Arc::clone(&engine);
        let worker_log = state.event_log();
        let worker_sid = sid.clone();
        let handle = std::thread::spawn(move || {
            worker_engine.handoff_session_model(&worker_log, &worker_sid, "model-b", true, None)
        });

        // While the summary HTTP call sleeps for 300ms, the session lock must be
        // free so another thread can mutate the session and advance `revision`.
        std::thread::sleep(std::time::Duration::from_millis(60));
        let mutated_while_unlocked = {
            let mut inner = engine
                .inner
                .try_lock()
                .expect("SessionEngine::inner must not be held during handoff summary I/O");
            let session = inner.sessions.get_mut(&sid).unwrap();
            push_message(
                session,
                fresh_message_id(),
                MessageRole::User,
                "Concurrent user message".into(),
                None,
                None,
                Vec::new(),
                Vec::new(),
            );
            session.model = Some("model-c".into());
            true
        };
        assert!(mutated_while_unlocked);

        let err = handle
            .join()
            .expect("handoff worker panicked")
            .expect_err("stale handoff must return session_conflict");
        assert_eq!(err.code, "session_conflict");
        assert!(err.retryable);

        // Newer session state must not have been clobbered.
        let inner = engine.inner.lock().unwrap();
        let session = inner.sessions.get(&sid).unwrap();
        assert_eq!(session.model.as_deref(), Some("model-c"));
        assert_eq!(session.messages.len(), 3);
        assert!(session.handoff_events.is_empty());
    }
}
