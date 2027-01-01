#[cfg(test)]
mod cases {
    use super::super::artifacts::{
        canonical_artifact_key, disambiguated_artifact_titles,
        should_collapse_artifact_files_by_default,
    };
    use super::super::motion::{split_active_status_label, status_sweep_color};
    use super::super::tools::summarize_completed_activity_group;
    use super::super::user_message::clamp_user_prompt_preview;
    use super::super::work::should_show_tool_outside_collapsed_drawer;
    use super::super::*;
    use crate::runtime_bridge::TurnTiming;
    use crate::theme::ThemeVariant;
    use skarn_protocol::{
        AgentModeDto, AgentSessionLiveDto, AgentTimelineEntryDto, AgentTimelineEventDto,
        AgentTurnDoneDto, ChatDeltaDto, MessageDto, MessageId, MessageRole, RequestId,
        ToolCallStartedDto, ToolResultDto, TurnId,
    };

    #[gpui::test]
    async fn two_round_turn_renders_single_summary_across_all_modes_and_themes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_tx_u3").expect("sid");
        let req = RequestId::new("req_tx_u3").expect("req");
        let t1 = TurnId::new("t_r1").expect("t1");
        let t2 = TurnId::new("t_r2").expect("t2");
        let m_final = MessageId::new("m_final").expect("mf");
        let relaunch =
            "The first agent hit its tool-iteration cap before reporting. Relaunching...";

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Two round turn".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_user").expect("mu"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Inspect composer and fix bug".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: m_final.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Fixed cleanly after relaunch.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c1".into(),
                        tool_name: "subagent".into(),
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
                        result_summary: "cap hit".into(),
                        is_err: true,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        message_id: MessageId::new("m_int").expect("mi"),
                        sequence: 1,
                        text: relaunch.into(),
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
                        args_json: r#"{"path":"composer.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c2".into(),
                        result_summary: "ok".into(),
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
                        text: "Fixed cleanly after relaunch.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 7,
                    event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        total_tokens: 500,
                        cost_usd: 0.0,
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
            ],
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
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            let per_sess = b.turn_timings.entry(sid_for_open.clone()).or_default();
                            per_sess.insert(
                                "t_r1".into(),
                                TurnTiming {
                                    started_at_ms: 1_000,
                                    finished_at_ms: Some(9_000),
                                },
                            );
                            per_sess.insert(
                                "t_r2".into(),
                                TurnTiming {
                                    started_at_ms: 9_000,
                                    finished_at_ms: Some(19_600),
                                },
                            );
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for theme in [
            ThemeVariant::BasaltDark,
            ThemeVariant::AlabasterDaylight,
            ThemeVariant::CordieriteGalaxy,
        ] {
            for mode in TranscriptViewMode::ALL {
                vcx.update(|_, cx| {
                    bridge.update(cx, |b, cx| {
                        b.theme_variant = theme;
                        b.view_mode = mode;
                        cx.notify();
                    });
                });
                vcx.draw(
                    gpui::point(px(0.0), px(0.0)),
                    gpui::size(px(900.0), px(640.0)),
                    |_, _| gpui::div(),
                );
                let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
                let works: Vec<_> = items
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::AssistantWork { work, .. } => Some(work.as_ref()),
                        _ => None,
                    })
                    .collect();
                assert_eq!(
                    works.len(),
                    1,
                    "expected single TurnWorkSummaryData in {mode:?}"
                );
                let w = works[0];
                assert_eq!(w.unresolved_issues, 0);
                assert_eq!(w.recovered_issues, 1);
                assert!((w.duration_seconds - 18.6).abs() < 0.01);
                assert_eq!(w.interim_narrations, vec![relaunch.to_string()]);
                let prose_blocks: Vec<_> = items
                    .iter()
                    .filter_map(|it| match it {
                        TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                            Some(raw_markdown.as_str())
                        }
                        _ => None,
                    })
                    .collect();
                assert_eq!(prose_blocks, vec!["Fixed cleanly after relaunch."]);
            }
        }
    }

    #[gpui::test]
    async fn final_summary_renders_below_work_summary_in_normal_and_summary_modes(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let sid = SessionId::new("sess_hotfix1_final").expect("sid");
        let req = RequestId::new("req_hotfix1_final").expect("req");
        let t1 = TurnId::new("t_hf1").expect("t1");
        let t2 = TurnId::new("t_hf2").expect("t2");

        let mut session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Hotfix 1 Final Answer".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_hf1").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Fix the bug and summarize".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1.clone(),
                        call_id: "c_read".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"src/lib.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t1,
                        call_id: "c_read".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                // Final round has reasoning + visible final summary, plus a non-mutating
                // todo_write tool call and NO trailing durable message.
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::Message(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        message_id: MessageId::new("m_a_hf2").expect("ma"),
                        sequence: 1,
                        text: "<think>Verifying all edge cases before finishing.</think>\n\nAll three hotfix items are implemented and passing.".into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: t2.clone(),
                        call_id: "c_todo".into(),
                        tool_name: "todo_write".into(),
                        args_json: r#"{"todos":[]}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req,
                        session_id: sid.clone(),
                        turn_id: t2,
                        call_id: "c_todo".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
            ],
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
        };
        // Attach a pending interactive question to prove it NEVER becomes a binary ApprovalCard.
        session.approvals.push(ApprovalNeededDto {
            request_id: RequestId::new("req_q_hf1").expect("req"),
            session_id: sid.clone(),
            turn_id: TurnId::new("t_hf2").expect("turn"),
            approval_id: skarn_protocol::ApprovalId::new("q_hf1").expect("qid"),
            tool_name: "ask_user_question".into(),
            path_or_command: "Which test profile should run?".into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: Some("Test Profile".into()),
                question: "Which test profile should run?".into(),
                options: vec![skarn_protocol::QuestionPromptOptionDto {
                    id: "opt_fast".into(),
                    label: "Fast unit tests".into(),
                    description: Some("Runs targeted crates".into()),
                }],
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: Some(RiskLevelDto::Low),
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        });

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        for mode in [TranscriptViewMode::Normal, TranscriptViewMode::Summary] {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    b.view_mode = mode;
                    cx.notify();
                });
            });
            vcx.draw(
                gpui::point(px(0.0), px(0.0)),
                gpui::size(px(900.0), px(640.0)),
                |_, _| gpui::div(),
            );
            let items = root.read_with(&vcx, |view, cx| view.current_items(cx).2);
            let work_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork");
            let block_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                .expect("AssistantBlock");
            let question_idx = items
                .iter()
                .position(|it| matches!(it, TranscriptItem::UserQuestionCard { .. }))
                .expect("interactive UserQuestionPrompt must NEVER be misrouted into ApprovalCard");
            assert!(
                work_idx < block_idx && block_idx < question_idx,
                "expected Work < Block < Question order"
            );
            let TranscriptItem::AssistantWork { work: w, .. } = &items[work_idx] else {
                unreachable!();
            };
            assert!(
                w.thought.contains("Verifying all edge cases"),
                "reasoning should stay inside TurnWorkSummary"
            );
            assert!(
                w.interim_narrations.is_empty(),
                "final summary must NOT be trapped inside interim_narrations"
            );
            let TranscriptItem::AssistantBlock { raw_markdown, .. } = &items[block_idx] else {
                unreachable!();
            };
            assert_eq!(
                raw_markdown, "All three hotfix items are implemented and passing.",
                "final summary must render visibly below TurnWorkSummary in {mode:?}"
            );
        }
    }

    #[gpui::test]
    async fn live_streaming_deltas_render_incrementally_before_turn_done_or_stop(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_live_stream").expect("sid");
        let req = RequestId::new("req_live_stream").expect("req");
        let turn = TurnId::new("t_live_stream").expect("turn");
        let msg = MessageId::new("m_live_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Live streaming test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_stream").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Explain block memoization with a Rust snippet".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // 1. First delta creates the streaming assistant row immediately (NO TurnDone/Stop).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(vec![make_delta(1, 1, "First ")], cx);
                assert!(
                    notify_now,
                    "first delta of a streaming message must flush immediately"
                );
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_1 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 2);
            assert_eq!(view.list_state.item_count(), 2);
            match &view.cached_items[1] {
                TranscriptItem::AssistantBlock {
                    raw_markdown,
                    turn_finished,
                    ..
                } => {
                    assert!(!*turn_finished);
                    raw_markdown.clone()
                }
                other => panic!("expected AssistantBlock, got {other:?}"),
            }
        });
        assert!(prose_1.starts_with("First"));

        // 2. Subsequent deltas go through the real 50ms coalescing path and MUST appear after flush.
        let epoch_before = bridge.read_with(&vcx, |b, _| b.transcript_epoch);
        let delta_seq_before = bridge.read_with(&vcx, |b, _| b.streaming_delta_seq);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(
                    vec![
                        make_delta(2, 2, "chunk.\n\n```rust\n"),
                        make_delta(3, 3, "fn stream() {}"),
                    ],
                    cx,
                );
                assert!(
                    !notify_now,
                    "subsequent deltas should coalesce on the 50ms timer"
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let (epoch_after, delta_seq_after) =
            bridge.read_with(&vcx, |b, _| (b.transcript_epoch, b.streaming_delta_seq));
        assert_eq!(
            epoch_after, epoch_before,
            "pure delta flush should stay on fast path"
        );
        assert!(
            delta_seq_after > delta_seq_before,
            "coalesced flush must bump streaming_delta_seq"
        );
        let prose_2 = root.read_with(&vcx, |view, _| {
            assert_eq!(view.cached_items.len(), 3, "user + paragraph + code block");
            assert_eq!(view.list_state.item_count(), 3);
            let joined: Vec<&str> = view
                .cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock {
                        raw_markdown,
                        turn_finished,
                        ..
                    } => {
                        assert!(!*turn_finished);
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect();
            joined.join("\n\n")
        });
        assert!(
            prose_2.len() > prose_1.len(),
            "streamed prose must grow before TurnDone"
        );
        assert!(prose_2.contains("fn stream() {}"));

        // 3. An unrelated non-delta event arriving during coalescing must NOT drop pending deltas.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now =
                    b.apply_runtime_events(vec![make_delta(4, 4, "\n```\n\nDone.")], cx);
                assert!(!notify_now);
                let urgent_notify = b.apply_runtime_events(
                    vec![RuntimeEvent::Protocol {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: None,
                            request_id: None,
                            sequence: 5,
                            payload: FrontendEvent::DiagnosticsChanged(Vec::new()),
                        },
                    }],
                    cx,
                );
                assert!(urgent_notify);
                cx.notify();
            });
        });
        vcx.draw(
            gpui::point(px(0.0), px(0.0)),
            gpui::size(px(900.0), px(640.0)),
            |_, _| gpui::div(),
        );
        let prose_3 = root.read_with(&vcx, |view, _| {
            view.cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock {
                        raw_markdown,
                        turn_finished,
                        ..
                    } => {
                        assert!(
                            !*turn_finished,
                            "still streaming with zero TurnDone/Stop sent"
                        );
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        });
        assert!(
            prose_3.contains("Done."),
            "pending delta must survive unrelated non-delta event"
        );
    }

    #[gpui::test]
    async fn tall_streaming_preserves_scroll_offset_and_timer_ticks_skip_splice(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_preserve").expect("sid");
        let req = RequestId::new("req_scroll_preserve").expect("req");
        let turn = TurnId::new("t_scroll_preserve").expect("turn");
        let msg = MessageId::new("m_scroll_preserve").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll preservation".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_scroll").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a long technical design doc".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open scroll test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Feed a tall (>1000px) streaming response with <think> + visible prose.
        let tall_body = (1..=60)
            .map(|i| {
                format!(
                    "Paragraph {i}: detailed architecture analysis line that adds vertical height.\n\n"
                )
            })
            .collect::<String>();
        let initial = format!("<think>Analyzing step 1</think>\n\n{tall_body}");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &initial)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // Scroll manually inside item 10 with live_follow paused.
        let target_offset = gpui::ListOffset {
            item_ix: 10,
            offset_in_item: px(8.0),
        };
        let splices_before = root.update(&mut vcx, |view, cx| {
            view.live_follow = false;
            view.list_state.scroll_to(target_offset);
            cx.notify();
            view.splice_count
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // 1. Timer-only tick (elapsed time advances, no content change) MUST NOT call splice.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let per = b.turn_timings.entry(sid.clone()).or_default();
                per.insert(
                    "t_scroll_preserve".into(),
                    crate::runtime_bridge::TurnTiming {
                        started_at_ms: now_unix_ms().saturating_sub(67_300),
                        finished_at_ms: None,
                    },
                );
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.splice_count, splices_before,
                "timer-only ticks must NOT call list_state.splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(off.item_ix, 10);
            assert!(
                (f32::from(off.offset_in_item) - 8.0).abs() < 1.0,
                "timer-only tick must preserve scroll offset, got {off:?}"
            );
        });

        // 2. Growing streamed chunk triggers splice, and MUST preserve item_ix + offset_in_item.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\n\nFinal streaming appendix line.\n\nMore prose.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert!(
                view.splice_count > splices_before,
                "content growth should trigger splice"
            );
            let off = view.list_state.logical_scroll_top();
            assert_eq!(
                off.item_ix, 10,
                "splice while !live_follow must preserve item_ix"
            );
            assert!(
                (f32::from(off.offset_in_item) - 8.0).abs() < 1.0,
                "splice while !live_follow must NOT snap offset_in_item back to 0, got {off:?}"
            );
        });
    }

    #[gpui::test]
    async fn thinking_block_renders_non_zero_height_and_advances_live_before_prose(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_think_vis").expect("sid");
        let req = RequestId::new("req_think_vis").expect("req");
        let turn = TurnId::new("t_think_vis").expect("turn");
        let msg = MessageId::new("m_think_vis").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Thinking visibility".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_think").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Think through this problem first".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open thinking window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Flush 1: `<think>` tokens with ZERO visible prose yet.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let notify_now = b.apply_runtime_events(
                    vec![make_delta(1, 1, "<think>Inspecting layout constraints.")],
                    cx,
                );
                assert!(notify_now);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line live-thinking-tail-well must not render"
        );
        let header_height_1 = vcx
            .debug_bounds("turn-work-trigger-t_think_vis")
            .expect("collapsed live thinking header must be laid out in real window")
            .size
            .height;
        let (thought_1, timeline_len_1) = root.read_with(&vcx, |view, _| {
            let work_idx = view
                .cached_items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork must exist during <think>");
            let TranscriptItem::AssistantWork { work, .. } = &view.cached_items[work_idx] else {
                unreachable!();
            };
            assert!(
                !work.has_visible_prose,
                "zero visible prose should be present yet"
            );
            (work.thought.clone(), work.timeline_steps.len())
        });
        assert!(
            header_height_1 >= px(28.0),
            "live thinking header must NEVER collapse to 0px inside list(); got {header_height_1:?}"
        );
        assert!(thought_1.contains("Inspecting layout constraints."));
        assert_eq!(timeline_len_1, 1);

        // Flush 2: more `<think>` tokens arrive through coalescing timer (zero visible prose still).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\nChecking tail splice invariants.\nDrafting regression tests.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line live-thinking-tail-well must remain absent after flush 2"
        );
        let header_height_2 = vcx
            .debug_bounds("turn-work-trigger-t_think_vis")
            .expect("collapsed live thinking header must remain laid out after flush 2")
            .size
            .height;
        let (thought_2, timeline_len_2) = root.read_with(&vcx, |view, _| {
            let work_idx = view
                .cached_items
                .iter()
                .position(|it| matches!(it, TranscriptItem::AssistantWork { .. }))
                .expect("AssistantWork");
            let TranscriptItem::AssistantWork { work, .. } = &view.cached_items[work_idx] else {
                unreachable!();
            };
            (work.thought.clone(), work.timeline_steps.len())
        });
        assert!(
            header_height_2 >= px(28.0),
            "live thinking header must remain non-zero after flush 2 ({header_height_2:?})"
        );
        assert!(
            thought_2.contains("Drafting regression tests."),
            "thinking text must advance on flush 2"
        );
        assert_eq!(
            timeline_len_2, 3,
            "patch_streaming_tail MUST advance timeline_steps so thinking never appears stuck"
        );
        // Expanding shows the bounded matte card with live content.
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_think_vis".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let card_h = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("expanded live thinking card must render when toggled")
            .size
            .height;
        assert!(card_h > header_height_2 && card_h <= px(320.5));
    }

    #[gpui::test]
    async fn per_block_virtualization_and_tail_only_splice(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_per_block").expect("sid");
        let req = RequestId::new("req_per_block").expect("req");
        let turn = TurnId::new("t_per_block").expect("turn");
        let msg = MessageId::new("m_per_block").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Per-block virtualization".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_blk").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a 4-block markdown response".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open per-block window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream 4 blocks: H1 + paragraph + Rust code block + final paragraph.
        let four_blocks = "\
# Architecture

First paragraph explaining virtualization.

```rust
fn main() {
    println!(\"fast\");
}
```

Final paragraph start";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, four_blocks)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        let (item_count, tail_idx) = root.update(&mut vcx, |view, _| {
            assert_eq!(
                view.cached_items.len(),
                5,
                "user + 4 separate AssistantBlock items"
            );
            assert_eq!(view.list_state.item_count(), 5);
            for bi in 0..4 {
                assert!(matches!(
                    &view.cached_items[1 + bi],
                    TranscriptItem::AssistantBlock { block_index, .. } if *block_index == bi
                ));
            }
            view.spliced_ranges.clear();
            (view.cached_items.len(), view.cached_items.len() - 1)
        });
        assert_eq!(item_count, 5);
        assert_eq!(tail_idx, 4);

        // Append tokens to block 4 only -> MUST splice ONLY index 4..5, NEVER 1, 2, or 3.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(2, 2, " with more tokens.")], cx);
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.spliced_ranges,
                vec![(4..5, 1)],
                "appending tokens to block 4 must ONLY splice the final block index (4..5, 1)"
            );
            match &view.cached_items[4] {
                TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                    assert!(raw_markdown.contains("with more tokens."));
                }
                other => panic!("expected tail AssistantBlock, got {other:?}"),
            }
        });
    }

    #[gpui::test]
    async fn scroll_smoothness_and_anchor_stability_while_streaming(cx: &mut gpui::TestAppContext) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_smooth").expect("sid");
        let req = RequestId::new("req_scroll_smooth").expect("req");
        let turn = TurnId::new("t_scroll_smooth").expect("turn");
        let msg = MessageId::new("m_scroll_smooth").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll smoothness".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_smooth").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Generate many paragraphs".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open scroll smoothness window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        let tall_md = (1..=40)
            .map(|i| format!("Section {i} paragraph with enough text to overflow viewport.\n\n"))
            .collect::<String>();
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &tall_md)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // Scroll up via wheel event -> flips live_follow to false (1 notify).
        let center = gpui::point(px(450.0), px(210.0));
        let notifies_before = root.read_with(&vcx, |view, _| {
            assert!(view.live_follow);
            view.notify_count
        });
        vcx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let (notifies_after_flip, offset_anchor) = root.read_with(&vcx, |view, _| {
            assert!(!view.live_follow, "scroll up must pause live_follow");
            (view.notify_count, view.list_state.logical_scroll_top())
        });
        assert_eq!(
            notifies_after_flip,
            notifies_before + 1,
            "flipping live_follow true->false notifies exactly once"
        );

        // Subsequent upward wheel ticks while already !live_follow MUST NOT call cx.notify().
        for _ in 0..5 {
            vcx.simulate_event(gpui::ScrollEvent {
                position: center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(30.0))),
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
        }
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let (notifies_after_more_wheels, offset_after_wheels) = root.read_with(&vcx, |view, _| {
            assert!(!view.live_follow);
            (view.notify_count, view.list_state.logical_scroll_top())
        });
        assert_eq!(
            notifies_after_more_wheels, notifies_after_flip,
            "wheel ticks keeping live_follow==false must NOT trigger redundant cx.notify() rebuilds"
        );

        // Streaming new tail deltas MUST NOT shift or shake the visible scroll position.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        2,
                        "\n\nTail appendix paragraph 41.\n\nTail appendix paragraph 42.",
                    )],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            let after_delta = view.list_state.logical_scroll_top();
            assert_eq!(
                after_delta.item_ix, offset_after_wheels.item_ix,
                "tail delta must not shift item_ix (was {offset_anchor:?})"
            );
            assert!(
                (f32::from(after_delta.offset_in_item)
                    - f32::from(offset_after_wheels.offset_in_item))
                .abs()
                    < 1.0,
                "tail delta must not shake offset_in_item: before={offset_after_wheels:?}, after={after_delta:?}"
            );
        });
    }

    #[gpui::test]
    async fn live_thinking_header_toggles_collapsed_and_expanded_without_zero_height(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_live_toggle").expect("sid");
        let req = RequestId::new("req_live_toggle").expect("req");
        let turn = TurnId::new("t_live_toggle").expect("turn");
        let msg = MessageId::new("m_live_toggle").expect("msg");
        let core_id = runtime.agents_snapshot().core_instance_id;

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Live thinking toggle".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_toggle").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Explain the layout".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    session_id: sid.clone(),
                    request_id: req.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.into(),
                }),
            },
        };

        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();

        let session_for_open = session.clone();
        let sid_for_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session_for_open];
                            b.active_session_id = Some(sid_for_open);
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open live toggle window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream initial `<think>` content (no visible prose yet).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        1,
                        "<think>Step one analysis.\nStep two verification.",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Default mode: Collapsed (single calm 1-line header, NO 8-line preview well).
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must not render in Collapsed default"
        );
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card").is_none(),
            "expanded card must not render in Collapsed default"
        );
        let default_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("collapsed header must render by default")
            .size
            .height;
        assert!(
            default_header_h >= px(28.0),
            "expected default collapsed header height >= 28px, got {default_header_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0
            );
        });

        // 2. Click header once -> Expanded (single bounded card, zero outer row explosion).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must never render when expanded"
        );
        let expanded_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("header must remain visible while expanded")
            .size
            .height;
        assert!(expanded_header_h >= px(28.0));
        let expanded_card_h = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("bounded expanded card must render")
            .size
            .height;
        assert!(
            expanded_card_h <= px(320.5),
            "expanded live thinking card must stay bounded <= 320px, got {expanded_card_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            let reason_count = view
                .cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                .count();
            assert_eq!(
                reason_count, 0,
                "live Expanded must not explode into outer AssistantReasoningStep rows"
            );
        });

        // Verify patch_streaming_tail updates the single bounded card in place while expanded!
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ =
                    b.apply_runtime_events(vec![make_delta(2, 2, "\nStep three synthesis.")], cx);
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        root.read_with(&vcx, |view, _| {
            let reason_count = view
                .cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                .count();
            assert_eq!(
                reason_count, 0,
                "patch_streaming_tail must never explode live reasoning into outer rows"
            );
            let has_step_three = view.cached_items.iter().any(|it| match it {
                TranscriptItem::AssistantWork { work, .. } => {
                    work.thought.contains("Step three synthesis.")
                }
                _ => false,
            });
            assert!(has_step_three, "expanded card must receive streamed delta");
        });

        // 3. Click header again -> straight back to Collapsed (single non-zero header row).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        assert!(vcx.debug_bounds("live-thinking-expanded-card").is_none());
        let collapsed_header_h = vcx
            .debug_bounds("turn-work-trigger-t_live_toggle")
            .expect("collapsed header must never collapse to 0px")
            .size
            .height;
        assert!(
            collapsed_header_h >= px(28.0),
            "expected collapsed header height >= 28px, got {collapsed_header_h:?}"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0
            );
        });

        // 4. Click header a 3rd time -> Expanded again (strict 2-state cycle).
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_live_toggle".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card")
                .expect("bounded expanded card must return on 3rd click")
                .size
                .height
                <= px(320.5)
        );
    }

    #[gpui::test]
    async fn expanded_thinking_stays_bounded_and_jump_to_latest_never_teleports_during_streaming(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let sid = SessionId::new("sess_bounded_think").expect("sid");
        let req = RequestId::new("req_bounded_think").expect("req");
        let turn = TurnId::new("t_bounded_think").expect("turn");
        let msg = MessageId::new("m_bounded_think").expect("msg");

        let mut messages = Vec::new();
        for i in 0..8 {
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_u_{i}")).expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: format!("Prompt {i}: inspect streaming behavior."),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_a_{i}")).expect("ma"),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "Response {i}: detailed paragraph covering layout, scroll stability, and coalesced flushing across frames.\n\nSecond paragraph {i}."
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
        }
        messages.push(MessageDto {
            message_id: MessageId::new("m_u_live").expect("mu_live"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Now trace the streaming path thoroughly.".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Bounded thinking scroll".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages,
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
            title_is_custom: true,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };

        let make_delta = move |seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    session_id: sid.clone(),
                    request_id: req.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = session.session_id.clone();
        let initial_lines = (1..=40)
            .map(|i| format!("Reasoning line {i} checking scroll invariants."))
            .collect::<Vec<_>>()
            .join("\n");
        let initial_ev = make_delta(1, &format!("<think>\n{initial_lines}\n"));
        let make_delta_open = make_delta.clone();
        let _ = make_delta_open;
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<gpui::Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(860.0), px(480.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session];
                            b.snapshot.selected_session_id = Some(sid_for_open.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![initial_ev], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-tail-well").is_none(),
            "intermediate 8-line preview well must not render before expanding"
        );
        assert!(
            vcx.debug_bounds("turn-work-trigger-t_bounded_think")
                .expect("collapsed live thinking header must render before expanding")
                .size
                .height
                >= px(28.0)
        );

        // Open Expanded on the live thinking card.
        root.update(&mut vcx, |view, cx| {
            view.toggle_turn_expanded("t_bounded_think".into(), cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            vcx.debug_bounds("live-thinking-expanded-card").is_some(),
            "bounded expanded card must render immediately after toggling"
        );

        let item_count_before = root.read_with(&vcx, |view, _| view.cached_items.len());
        let mut seq = 2u64;
        // Stream 200+ more reasoning lines across 5 coalesced flushes.
        for batch in 0..5 {
            let chunk = (0..45)
                .map(|j| {
                    let n = 41 + batch * 45 + j;
                    format!("Reasoning line {n} verifying bounded card stability.\n")
                })
                .collect::<String>();
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(vec![make_delta(seq, &chunk)], cx);
                });
            });
            seq += 1;
            vcx.background_executor.advance_clock(Duration::from_millis(
                crate::runtime_bridge::STREAM_COALESCE_MS + 10,
            ));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }

        // Verify single bounded card with sticky header visible and ZERO row explosion.
        let card_bounds = vcx
            .debug_bounds("live-thinking-expanded-card")
            .expect("bounded expanded card must remain visible");
        let header_bounds = vcx
            .debug_bounds("turn-work-trigger-t_bounded_think")
            .expect("sticky header must remain visible");
        assert!(
            card_bounds.size.height <= px(320.5),
            "expanded thinking card must stay bounded <= 320px, got {:?}",
            card_bounds.size.height
        );
        assert!(header_bounds.size.height >= px(28.0));

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items.len(),
                item_count_before,
                "outer ListState item count must stay constant during live expanded thinking"
            );
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantReasoningStep { .. }))
                    .count(),
                0,
                "zero fake numbered AssistantReasoningStep rows allowed in live expanded thinking"
            );
        });

        // Simulate user detaching upward on the outer transcript (above the bounded card),
        // then clicking Jump to latest, then streaming more deltas.
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(60.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(240.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            !root.read_with(&vcx, |view, _| view.live_follow),
            "scrolling up must detach live_follow"
        );

        root.update(&mut vcx, |view, cx| {
            view.jump_to_latest(cx);
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist_after_jump, live_follow, is_tail) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow && is_tail,
            "Jump to latest must re-engage FollowMode::Tail"
        );
        assert!(
            dist_after_jump <= 2.0,
            "Jump to latest must pin cleanly to bottom, got dist={dist_after_jump}"
        );

        // Next streamed delta must remain cleanly pinned at the bottom without bouncing up.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(seq, "Final reasoning check after jump.\n")],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist_after_delta, live_follow_2, is_tail_2) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow_2 && is_tail_2 && dist_after_delta <= 2.0,
            "subsequent delta must stay pinned at bottom (follow={live_follow_2}, tail={is_tail_2}, dist={dist_after_delta})"
        );
    }

    #[gpui::test]
    async fn scrolling_back_to_bottom_reengages_tail_without_refcell_panic(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_scroll_reengage").expect("sid");
        let mut messages = Vec::new();
        for i in 0..12 {
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_u_sr_{i}")).expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: format!("Question {i}: check scroll re-engagement."),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
            messages.push(MessageDto {
                message_id: MessageId::new(format!("m_a_sr_{i}")).expect("ma"),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "Answer {i}: long paragraph ensuring the transcript overflows the viewport by multiple screens.\n\nFollow-up detail {i}."
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            });
        }
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Scroll re-engage".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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
            title_is_custom: true,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };
        let sid_for_open = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(860.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![session];
                            b.snapshot.selected_session_id = Some(sid_for_open.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // 1. Scroll up to detach from tail (`FollowMode::Normal`).
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(180.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            !root.read_with(&vcx, |view, _| view.live_follow),
            "scrolling up must detach from tail"
        );

        // 2. Scroll down past the bottom so `list.rs` fires `scroll_handler` with `!ev.is_scrolled`
        //    while holding `ListState.0.borrow_mut()`. Must NOT panic with `RefCell already borrowed`.
        vcx.simulate_event(gpui::ScrollEvent {
            source: gpui::ScrollSource::default(),
            position: gpui::point(px(430.0), px(200.0)),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(-5000.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let (_, dist, live_follow, is_tail) =
            root.read_with(&vcx, |view, _| view.scroll_state_snapshot());
        assert!(
            live_follow && is_tail && dist <= 2.0,
            "scrolling back to bottom must safely re-engage Tail follow (follow={live_follow}, tail={is_tail}, dist={dist})"
        );
    }

    #[gpui::test]
    async fn cross_block_drag_selection_and_ctrl_c_copy_without_splice(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sel_drag").expect("sid");
        let req = RequestId::new("req_sel_drag").expect("req");
        let turn = TurnId::new("t_sel_drag").expect("turn");
        let msg = MessageId::new("m_sel_drag").expect("msg");

        let md =
            "Alpha first block paragraph for dragging.\n\nBravo second block paragraph target.";
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Selection drag".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_sel").expect("mu"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Give two blocks".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: msg.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: md.into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req,
                    session_id: sid.clone(),
                    turn_id: turn,
                    message_id: msg,
                    sequence: 1,
                    text: md.into(),
                }),
            }],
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
        };

        let sid_for_open = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_transcript_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open selection drag window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Locate real pixel coordinates inside the two AssistantBlock geometries.
        let (p_start, p_end, splices_before) = root.read_with(&vcx, |view, _| {
            let geos = view.selectable_registry.snapshot();
            let b1 = geos
                .iter()
                .find(|g| g.text.contains("Alpha"))
                .expect("block 1 geometry");
            let b2 = geos
                .iter()
                .find(|g| g.text.contains("Bravo"))
                .expect("block 2 geometry");
            let start = gpui::point(
                b1.bounds.left() + px(12.0),
                b1.bounds.top() + b1.bounds.size.height * 0.5,
            );
            let end = gpui::point(
                b2.bounds.left() + b2.bounds.size.width * 0.55,
                b2.bounds.top() + b2.bounds.size.height * 0.5,
            );
            (start, end, view.splice_count)
        });

        vcx.simulate_mouse_down(p_start, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_move(p_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(p_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        let (selected, splices_after) = root.read_with(&vcx, |view, _| {
            let sel = view.selection().expect("selection must be active");
            assert!(!sel.is_empty());
            let (s, e) = sel.normalized();
            assert!(
                s.item_ix < e.item_ix,
                "drag must span two AssistantBlock items: {s:?} -> {e:?}"
            );
            (
                view.selected_text().expect("selected_text"),
                view.splice_count,
            )
        });
        assert_eq!(
            splices_after, splices_before,
            "dragging a selection must NEVER call list_state.splice"
        );
        assert!(
            selected.contains("\n\n")
                && selected.contains("first block")
                && selected.contains("Bravo"),
            "cross-block selection must span both blocks joined by \\n\\n, got: {selected:?}"
        );

        // Ctrl+C writes exact selected_text to clipboard with zero splice.
        vcx.simulate_keystrokes("ctrl-c");
        let copied = vcx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .expect("clipboard text after Ctrl+C");
        assert_eq!(copied, selected);
        assert_eq!(
            root.read_with(&vcx, |view, _| view.splice_count),
            splices_before
        );
        assert_eq!(
            root.read_with(&vcx, |view, _| view.copied_key.clone()),
            Some("selection".to_string())
        );

        // Escape clears selection cleanly.
        vcx.simulate_keystrokes("escape");
        assert!(root.read_with(&vcx, |view, _| view.selection().is_none()));
    }

    #[gpui::test]
    async fn file_chip_click_opens_preview_while_drag_selects_without_opening(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("notes.rs"), "fn demo() {}\n").expect("write notes.rs");
        let ws_root = dir.path().to_string_lossy().to_string();

        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_chip_drag").expect("sid");
        let req = RequestId::new("req_chip_drag").expect("req");
        let turn = TurnId::new("t_chip_drag").expect("turn");
        let msg = MessageId::new("m_chip_drag").expect("msg");
        let md = "Inspect `notes.rs` carefully before editing anything.";

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Chip click vs drag".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: msg.clone(),
                session_id: sid.clone(),
                role: MessageRole::Assistant,
                text: md.into(),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![AgentTimelineEntryDto {
                sequence: 1,
                event: AgentTimelineEventDto::Message(ChatDeltaDto {
                    request_id: req,
                    session_id: sid.clone(),
                    turn_id: turn,
                    message_id: msg,
                    sequence: 1,
                    text: md.into(),
                }),
            }],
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
            project_path: Some(ws_root.clone()),
            project_name: Some("ws".into()),
            handoff_events: Vec::new(),
            context_usage: None,
            title_is_custom: false,
            plane_id: skarn_protocol::PlaneId::native_skarn(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: None,
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_transcript_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.bootstrap.workspace.root = Some(ws_root.clone());
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open chip test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Compute exact chip pixel center and paragraph drag target from TextLayout.
        let (chip_center, drag_end) = root.read_with(&vcx, |view, _| {
            let geos = view.selectable_registry.snapshot();
            let para = geos
                .iter()
                .find(|g| g.text.contains("notes.rs"))
                .expect("paragraph geometry");
            let chip_start = para.text.find("notes.rs").expect("chip byte idx");
            let chip_pos = para
                .layout
                .position_for_index(chip_start + 3)
                .expect("chip pixel pos");
            let center = gpui::point(
                chip_pos.x,
                para.bounds.top() + para.bounds.size.height * 0.5,
            );
            let end = gpui::point(
                para.bounds.left() + para.bounds.size.width * 0.75,
                para.bounds.top() + para.bounds.size.height * 0.5,
            );
            (center, end)
        });

        // 1. Drag starting ON the file chip -> selects text and does NOT open inspector preview.
        vcx.simulate_mouse_down(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_move(drag_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(drag_end, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.file_preview.is_none()),
            "dragging across a file chip must NOT open the file preview"
        );
        let dragged_text = root.read_with(&vcx, |view, _| {
            view.selected_text().expect("drag should select text")
        });
        assert!(!dragged_text.is_empty());

        // 2. Stationary click on the file chip -> opens file preview.
        vcx.simulate_mouse_down(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.simulate_mouse_up(chip_center, MouseButton::Left, gpui::Modifiers::default());
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| {
                b.file_preview.as_ref().map(|p| p.rel_path.clone())
            }),
            Some("notes.rs".to_string()),
            "stationary click on file chip must open Preview"
        );
    }

    #[gpui::test]
    async fn live_streaming_tail_delta_preserves_earlier_block_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sel_stream").expect("sid");
        let req = RequestId::new("req_sel_stream").expect("req");
        let turn = TurnId::new("t_sel_stream").expect("turn");
        let msg = MessageId::new("m_sel_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Streaming selection persist".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_ss").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream two blocks".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open streaming selection window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        1,
                        "Immutable prefix block text.\n\nTail streaming start",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Select "prefix block" inside the earlier AssistantBlock (item_ix = 1).
        let (sel_before, text_before) = root.update(&mut vcx, |view, cx| {
            let start = "Immutable ".len();
            let end = start + "prefix block".len();
            let sel = TranscriptSelection {
                anchor: TranscriptSelectionPoint {
                    item_ix: 1,
                    byte_offset: start,
                },
                head: TranscriptSelectionPoint {
                    item_ix: 1,
                    byte_offset: end,
                },
            };
            view.selection = Some(sel);
            cx.notify();
            (sel, view.selected_text().expect("selected prefix"))
        });
        assert_eq!(text_before, "prefix block");

        // Append more streamed tokens to the tail block (item_ix = 2).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(2, 2, " with extra live tokens.\n\nThird block.")],
                    cx,
                );
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.selection(),
                Some(sel_before),
                "new tail TurnDelta must preserve earlier block selection intact"
            );
            assert_eq!(view.selected_text().as_deref(), Some("prefix block"));
        });
    }

    #[gpui::test]
    async fn approving_card_removes_immediately_and_resync_or_delta_never_resurrects(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            ActionClassDto, AgentStateDto, ApprovalId, ChatDeltaDto, EventEnvelope, FrontendEvent,
            MessageId, MessageRole, RequestId, RiskLevelDto, SessionId, TurnId,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};

        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(SkarnRuntime::from_settings_path(
            tmp.path().join("settings.json"),
        ));
        let core_id = runtime.bootstrap().core_instance_id;
        let sid = SessionId::new("sess_zombie_guard").expect("sid");
        let req = RequestId::new("req_zombie_guard").expect("req");
        let turn = TurnId::new("turn_zombie_guard").expect("turn");
        let msg = MessageId::new("m_zombie_guard").expect("msg");
        let aid_1 = ApprovalId::new("00000000-0000-4000-8000-000000000001").expect("aid1");
        let aid_2 = ApprovalId::new("00000000-0000-4000-8000-000000000002").expect("aid2");

        let seed_session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Zombie Approval Guard".into(),
            created_at: Some(1_000),
            updated_at: Some(1_000),
            model_id: Some("mock-model".into()),
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::AwaitingApproval,
                tool_name: Some("bash".into()),
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_z").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Check branches".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_approval_ev =
            |seq: u64, aid: &ApprovalId, cmd: &str| RuntimeEvent::ApprovalRequested {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq,
                    payload: FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: turn.clone(),
                        approval_id: aid.clone(),
                        tool_name: "bash".into(),
                        path_or_command: cmd.into(),
                        diff_or_input: None,
                        workflow: None,
                        plan: None,
                        prompt: None,
                        subagent_id: None,
                        risk: Some(RiskLevelDto::Low),
                        action_class: Some(ActionClassDto::ReadInspect),
                        question_timeout: None,
                        risk_reasons: Vec::new(),
                    }),
                },
            };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(520.0)),
        };
        let sid_win = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![seed_session];
                            b.active_session_id = Some(sid_win.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(cx).expect("root");

        // Create a real session in `runtime` so `resync_from_runtime()` preserves it.
        let sid = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.new_session(cx);
                b.active_session_id.clone().expect("real session id")
            })
        });
        vcx.run_until_parked();
        let make_approval_for_sid = |seq: u64, aid: &ApprovalId, cmd: &str| {
            let mut ev = make_approval_ev(seq, aid, cmd);
            if let RuntimeEvent::ApprovalRequested { ref mut envelope } = ev {
                envelope.session_id = Some(sid.clone());
                if let FrontendEvent::ApprovalNeeded(ref mut a) = envelope.payload {
                    a.session_id = sid.clone();
                }
            }
            ev
        };
        let make_delta_for_sid = |ev_seq: u64, delta_seq: u64, text: &str| {
            let mut ev = make_delta(ev_seq, delta_seq, text);
            if let RuntimeEvent::TurnDelta { ref mut envelope } = ev {
                envelope.session_id = Some(sid.clone());
                if let FrontendEvent::ChatDelta(ref mut d) = envelope.payload {
                    d.session_id = sid.clone();
                }
            }
            ev
        };
        let ev_1 = make_approval_for_sid(1, &aid_1, "git branch --show-current");
        let ev_2 = make_approval_for_sid(2, &aid_2, "git branch -a");
        let dto_1 = match &ev_1 {
            RuntimeEvent::ApprovalRequested { envelope } => match &envelope.payload {
                FrontendEvent::ApprovalNeeded(a) => a.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };
        let dto_2 = match &ev_2 {
            RuntimeEvent::ApprovalRequested { envelope } => match &envelope.payload {
                FrontendEvent::ApprovalNeeded(a) => a.clone(),
                _ => unreachable!(),
            },
            _ => unreachable!(),
        };

        // Push two approval cards into both the local projection and snapshot.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![ev_1, ev_2], cx);
                if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    sess.approvals = vec![dto_1.clone(), dto_2.clone()];
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            let apps = &b.active_session().expect("session").approvals;
            assert_eq!(apps.len(), 2, "both approval cards should render");
        });

        // Approve card 1 -> must disappear immediately.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.resolve_approval(&dto_1, DecisionDto::Approve, cx);
                assert!(
                    !b.resolved_approval_ids.is_empty(),
                    "resolved_approval_ids must record approved card"
                );
                assert!(
                    b.snapshot
                        .sessions
                        .iter()
                        .all(|s| s.approvals.iter().all(|a| a.approval_id != aid_1)),
                    "card 1 must be removed immediately on resolve"
                );
            });
        });

        // Streaming deltas + flush + duplicate event replay must NOT resurrect card 1.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        make_delta_for_sid(3, 1, "Still working..."),
                        make_approval_for_sid(4, &aid_1, "git branch --show-current"),
                    ],
                    cx,
                );
                b.flush_stream_deltas(cx);
                b.resync_from_runtime();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.pending_approvals_for_test(&sid_of(&dto_1))
                    .iter()
                    .all(|a| a.approval_id != aid_1),
                "projection must never resurrect resolved card 1"
            );
            assert!(
                b.snapshot
                    .sessions
                    .iter()
                    .all(|s| s.approvals.iter().all(|a| a.approval_id != aid_1)),
                "snapshot must never resurrect resolved card 1 after delta + resync"
            );
        });

        // Approve stale/already-gone card 2 -> still removes cleanly with no dead card left.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.resolve_approval(&dto_2, DecisionDto::Approve, cx);
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        bridge.read_with(&vcx, |b, _| {
            assert!(
                b.snapshot.sessions.iter().all(|s| s.approvals.is_empty()),
                "stale approval must be pruned cleanly, never left as a dead card"
            );
            assert!(
                b.last_error.is_none(),
                "stale/expired approval should not leave an error banner: {:?}",
                b.last_error
            );
        });
        // Confirm transcript renders zero approval buttons afterwards.
        root.read_with(&vcx, |view, _| {
            assert!(
                !view
                    .cached_items
                    .iter()
                    .any(|it| matches!(it, TranscriptItem::ApprovalCard { .. })),
                "transcript must contain zero zombie approval items"
            );
        });

        fn sid_of(dto: &ApprovalNeededDto) -> SessionId {
            dto.session_id.clone()
        }
    }

    #[gpui::test]
    async fn transcript_stays_detached_across_streaming_deltas_and_timer_ticks(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent, MessageId, MessageRole,
            RequestId, SessionId, TurnId,
        };
        use skarn_runtime::{RuntimeEvent, SkarnRuntime};

        let tmp = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(SkarnRuntime::from_settings_path(
            tmp.path().join("settings.json"),
        ));
        let core_id = runtime.bootstrap().core_instance_id;
        let sid = SessionId::new("sess_detach_timer").expect("sid");
        let req = RequestId::new("req_detach_timer").expect("req");
        let turn = TurnId::new("turn_detach_timer").expect("turn");
        let msg = MessageId::new("m_detach_timer").expect("msg");

        let seed_session = skarn_protocol::AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Detach Timer Test".into(),
            created_at: Some(1_000),
            updated_at: Some(1_000),
            model_id: Some("mock-model".into()),
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_dt").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream long reasoning".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: delta_seq,
                    text: text.to_string(),
                }),
            },
        };

        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(420.0)),
        };
        let sid_win = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, _| {
                            b.snapshot.sessions = vec![seed_session];
                            b.active_session_id = Some(sid_win.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(cx).expect("root");

        // Seed tall streaming content (scrollable).
        let tall = (1..=35)
            .map(|i| format!("Streaming paragraph {i} with enough lines to overflow viewport."))
            .collect::<Vec<_>>()
            .join("\n\n");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, 1, &tall)], cx);
                cx.notify();
            });
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());

        // User scrolls UP slightly (even within 24px of bottom!) -> must detach and STAY detached.
        let center = gpui::point(px(450.0), px(210.0));
        vcx.simulate_event(gpui::ScrollEvent {
            position: center,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(16.0))),
            modifiers: gpui::Modifiers::default(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::Pointer,
        });
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        root.read_with(&vcx, |view, _| {
            assert!(
                !view.live_follow,
                "small upward scroll must detach live_follow and render() must NOT re-engage it"
            );
            assert!(
                !view.list_state.is_following_tail(),
                "list_state must leave FollowMode::Tail (FollowMode::Normal)"
            );
        });

        // Scroll up further, then fire multiple streaming deltas + 1000ms timer ticks.
        for _ in 0..4 {
            vcx.simulate_event(gpui::ScrollEvent {
                position: center,
                delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(40.0))),
                modifiers: gpui::Modifiers::default(),
                touch_phase: gpui::TouchPhase::Moved,
                source: gpui::ScrollSource::Pointer,
            });
        }
        vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
        let anchor_offset = root.read_with(&vcx, |view, _| view.list_state.logical_scroll_top());

        for step in 2..=5u64 {
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    let _ = b.apply_runtime_events(
                        vec![make_delta(
                            step,
                            step,
                            &format!("\n\nNew streamed block {step} while detached."),
                        )],
                        cx,
                    );
                });
            });
            vcx.background_executor
                .advance_clock(Duration::from_millis(1000));
            vcx.run_until_parked();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            root.read_with(&vcx, |view, _| {
                assert!(
                    !view.live_follow,
                    "live_follow must remain detached after delta+1000ms tick {step}"
                );
                assert!(
                    !view.list_state.is_following_tail(),
                    "list_state must remain detached after delta+1000ms tick {step}"
                );
                let now_offset = view.list_state.logical_scroll_top();
                assert_eq!(
                    now_offset.item_ix, anchor_offset.item_ix,
                    "scroll item_ix snapped back on tick {step}: anchor={anchor_offset:?}, now={now_offset:?}"
                );
            });
        }
    }

    #[gpui::test]
    async fn pre_tool_narration_keeps_compact_tail_well_stable_without_prose_flash(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{
            AgentStateDto, AgentTurnDoneDto, EventEnvelope, FrontendEvent, ToolCallStartedDto,
            ToolResultDto,
        };
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_narr_stable").expect("sid");
        let req = RequestId::new("req_narr_stable").expect("req");
        let turn = TurnId::new("t_narr_stable").expect("turn");
        let msg1 = MessageId::new("m_narr_1").expect("msg1");
        let msg2 = MessageId::new("m_narr_2").expect("msg2");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pre-tool narration stability".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_narr").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Check run_rg_source".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta =
            |ev_seq: u64, msg: &MessageId, delta_seq: u64, text: &str| RuntimeEvent::TurnDelta {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: ev_seq,
                    payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: turn.clone(),
                        message_id: msg.clone(),
                        sequence: delta_seq,
                        text: text.to_string(),
                    }),
                },
            };

        let sid_for_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(900.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_for_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open narration window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.background_executor.advance_clock(Duration::from_millis(
                crate::runtime_bridge::STREAM_COALESCE_MS + 10,
            ));
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Initial reasoning in default Collapsed mode (1-line header only, zero 8-line well).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        1,
                        &msg1,
                        1,
                        "<think>Locating search helper.\nInspecting arguments.</think>",
                    )],
                    cx,
                );
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_1 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header mounted during initial reasoning")
            .size
            .height;
        assert!(header_h_1 >= px(28.0));
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 2. Transitional pre-tool narration arrives BEFORE ToolCallStarted.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        2,
                        &msg1,
                        2,
                        "Now let me check the run_rg_source function.",
                    )],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_2 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted during pre-tool narration")
            .size
            .height;
        assert!(
            header_h_2 >= header_h_1,
            "header height must NOT collapse on pre-tool narration ({header_h_1:?} -> {header_h_2:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0,
                "pre-tool narration must NOT flash as an AssistantBlock"
            );
        });

        // 3. Tool call starts and completes.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![
                        RuntimeEvent::Protocol {
                            envelope: EventEnvelope {
                                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                                core_instance_id: core_id.clone(),
                                workspace_id: None,
                                session_id: Some(sid.clone()),
                                request_id: Some(req.clone()),
                                sequence: 3,
                                payload: FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                                    request_id: req.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn.clone(),
                                    call_id: "c1".into(),
                                    tool_name: "search_files".into(),
                                    args_json: r#"{"pattern":"run_rg_source"}"#.into(),
                                }),
                            },
                        },
                        RuntimeEvent::Protocol {
                            envelope: EventEnvelope {
                                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                                core_instance_id: core_id.clone(),
                                workspace_id: None,
                                session_id: Some(sid.clone()),
                                request_id: Some(req.clone()),
                                sequence: 4,
                                payload: FrontendEvent::ToolResult(ToolResultDto {
                                    request_id: req.clone(),
                                    session_id: sid.clone(),
                                    turn_id: turn.clone(),
                                    call_id: "c1".into(),
                                    result_summary: "found at line 42".into(),
                                    is_err: false,
                                    policy_blocked: false,
                                }),
                            },
                        },
                    ],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_3 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted across tool call boundary")
            .size
            .height;
        assert!(
            header_h_3 >= header_h_2,
            "header height must remain stable across tool call ({header_h_2:?} -> {header_h_3:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 4. Next round's reasoning resumes: still zero collapse/bounce and zero vanished blocks.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(
                        5,
                        &msg2,
                        1,
                        "<think>Reviewing match at line 42.</think>",
                    )],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        let header_h_4 = vcx
            .debug_bounds("turn-work-trigger-t_narr_stable")
            .expect("header MUST remain mounted when reasoning resumes")
            .size
            .height;
        assert!(
            header_h_4 >= header_h_3,
            "header height must NOT bounce when reasoning resumes ({header_h_3:?} -> {header_h_4:?})"
        );
        root.read_with(&vcx, |view, _| {
            assert_eq!(
                view.cached_items
                    .iter()
                    .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                    .count(),
                0
            );
        });

        // 5. Final answer streams and turn completes -> promotes cleanly to AssistantBlock.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![make_delta(6, &msg2, 2, "Found `run_rg_source` at line 42.")],
                    cx,
                );
            });
        });
        flush_and_draw(&mut vcx);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.timeline.push(AgentTimelineEntryDto {
                        sequence: 7,
                        event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: turn.clone(),
                            total_tokens: 120,
                            cost_usd: 0.01,
                            num_tools: 1,
                            approved: 0,
                            denied: 0,
                            completed: true,
                            end_message: "agent turn complete".into(),
                            model_id: Some("test/model".into()),
                            error: None,
                            context_usage: None,
                        }),
                    });
                    s.active_request_id = None;
                    s.active_turn_id = None;
                    if let Some(st) = s.state.as_mut() {
                        st.state = skarn_protocol::AgentPhase::Done;
                    }
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(vcx.debug_bounds("live-thinking-tail-well").is_none());
        root.read_with(&vcx, |view, _| {
            let final_blocks: Vec<&str> = view
                .cached_items
                .iter()
                .filter_map(|it| match it {
                    TranscriptItem::AssistantBlock { raw_markdown, .. } => {
                        Some(raw_markdown.as_str())
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(final_blocks, vec!["Found `run_rg_source` at line 42."]);
        });
    }

    #[gpui::test]
    async fn transcript_groups_consecutive_completed_readonly_tools_and_expands_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        let sid = SessionId::new("sess_tool_groups").expect("sid");
        let req = RequestId::new("req_tool_groups").expect("req");
        let tid = TurnId::new("t_groups").expect("tid");
        let m_final = MessageId::new("m_groups_final").expect("mid");

        let sample_tools = [
            ToolWorkItem {
                call_id: "r1".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"a.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "r2".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"b.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "r3".into(),
                tool_name: "read_file".into(),
                args_summary: r#"{"path":"c.rs"}"#.into(),
                result_summary: Some("ok".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
            ToolWorkItem {
                call_id: "cmd1".into(),
                tool_name: "run_command".into(),
                args_summary: r#"{"command":"cargo check"}"#.into(),
                result_summary: Some("exit 0".into()),
                is_err: false,
                policy_blocked: false,
                finished: true,
            },
        ];
        let refs: Vec<&ToolWorkItem> = sample_tools.iter().collect();
        assert_eq!(
            summarize_completed_activity_group(&refs),
            "Read 3 files · Ran 1 command"
        );

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Grouped tools".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_grp").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Inspect files and check".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: m_final.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Done inspecting.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r1".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"a.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r1".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r2".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"b.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r2".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r3".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"c.rs"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "r3".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 7,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "cmd1".into(),
                        tool_name: "run_command".into(),
                        args_json: r#"{"command":"cargo check"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 8,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "cmd1".into(),
                        result_summary: "exit 0".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 9,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "err1".into(),
                        tool_name: "run_command".into(),
                        args_json: r#"{"command":"cargo bad"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 10,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        call_id: "err1".into(),
                        result_summary: "failed".into(),
                        is_err: true,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 11,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid.clone(),
                        message_id: m_final,
                        text: "Done inspecting.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
            ],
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
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_init = sid.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(760.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.view_mode = TranscriptViewMode::Verbose;
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_init);
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open grouped tools window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        flush_and_draw(&mut vcx);

        // 4 consecutive completed read/command tools collapse into 1 group row;
        // errored tool stays ungrouped and visible outside the collapsed group.
        let group_bounds = vcx
            .debug_bounds("transcript-tool-group-t_groups-g0")
            .expect("group row must be rendered");
        assert!(
            vcx.debug_bounds("transcript-tool-row-r1").is_none(),
            "completed read tool r1 must stay hidden while group is collapsed"
        );
        assert!(
            vcx.debug_bounds("transcript-tool-row-err1").is_some(),
            "errored tool err1 must ALWAYS remain visible outside collapsed group"
        );

        // Click the grouped summary row -> expands all 4 individual tool rows in-place.
        vcx.simulate_click(group_bounds.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);

        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-r2").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-r3").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-cmd1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-err1").is_some());
    }

    #[gpui::test]
    async fn turn_checkpoint_card_renders_for_mutating_turn_and_routes_to_changes_and_editor(
        cx: &mut gpui::TestAppContext,
    ) {
        let sid = SessionId::new("sess_cp").expect("sid");
        let req = RequestId::new("req_cp").expect("req");
        let tid_mut = TurnId::new("t_mut").expect("tid_mut");
        let tid_ro = TurnId::new("t_ro").expect("tid_ro");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Checkpoint test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u_ro").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Read only turn".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_a_ro").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Read only complete.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_u_mut").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Edit composer".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_a_mut").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Updated composer.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                AgentTimelineEntryDto {
                    sequence: 1,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro.clone(),
                        call_id: "ro1".into(),
                        tool_name: "read_file".into(),
                        args_json: r#"{"path":"README.md"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 2,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro.clone(),
                        call_id: "ro1".into(),
                        result_summary: "ok".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 3,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_ro,
                        message_id: MessageId::new("m_a_ro").unwrap(),
                        text: "Read only complete.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 4,
                    event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        call_id: "ed1".into(),
                        tool_name: "edit_file".into(),
                        args_json: r#"{"path":"apps/skarn-gpui/src/composer.rs","old_string":"a\nb","new_string":"a\nc\nd\ne"}"#.into(),
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 5,
                    event: AgentTimelineEventDto::ToolResult(ToolResultDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        call_id: "ed1".into(),
                        result_summary: "+3 -1".into(),
                        is_err: false,
                        policy_blocked: false,
                    }),
                },
                AgentTimelineEntryDto {
                    sequence: 6,
                    event: AgentTimelineEventDto::ChatCompleted(skarn_protocol::ChatCompletedDto {
                        request_id: req.clone(),
                        session_id: sid.clone(),
                        turn_id: tid_mut.clone(),
                        message_id: MessageId::new("m_a_mut").unwrap(),
                        text: "Updated composer.".into(),
                        total_tokens: 0,
                        cost_usd: 0.0,
                        model_id: Some("test/model".into()),
                    }),
                },
            ],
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
        };

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_init = sid.clone();
        let tid_mut_init = tid_mut.clone();
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(640.0)),
        };
        let window = cx
            .update(|cx| {
                crate::ui::register_context_menu_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_init.clone());
                            b.turn_checkpoints
                                .push(skarn_protocol::TurnCheckpointSummaryDto {
                                    session_id: sid_init,
                                    turn_id: tid_mut_init,
                                    created_at_ms: 1000,
                                    files: vec![skarn_protocol::TurnCheckpointFileDto {
                                        path: "apps/skarn-gpui/src/composer.rs".into(),
                                        existed_before: true,
                                        existed_after: true,
                                    }],
                                    undone: false,
                                    conflicts: Vec::new(),
                                });
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open checkpoint window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let bridge = root.read_with(&vcx, |v, _| v.bridge.clone());
        let flush_and_draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        flush_and_draw(&mut vcx);

        // Checkpoint card renders within transcript bounds and exposes Undo for the valid checkpoint.
        let cp_bounds = vcx
            .debug_bounds("transcript-turn-checkpoint")
            .expect("checkpoint card must render for mutating turn");
        assert!(f32::from(cp_bounds.right()) <= 800.5);
        assert!(f32::from(cp_bounds.bottom()) <= 640.5);
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_mut").is_some(),
            "Undo must render when turn has a valid, safe checkpoint"
        );
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_ro").is_none(),
            "Read-only turn must NOT render a checkpoint card or Undo action"
        );

        // Verify tabular line delta computed from edit_file args (+3 -1).
        let (add, del) = root.read_with(&vcx, |v, _| {
            v.cached_items
                .iter()
                .find_map(|it| match it {
                    TranscriptItem::AssistantFooter {
                        turn_id,
                        work: Some(w),
                        ..
                    } if turn_id == "t_mut" => Some((w.total_additions(), w.total_deletions())),
                    _ => None,
                })
                .expect("footer with work")
        });
        assert_eq!((add, del), (3, 1));

        // Clicking `View changes` opens Right Inspector directly on `Changes`.
        let view_btn = vcx
            .debug_bounds("turn-checkpoint-view-changes-t_mut")
            .expect("View changes button");
        vcx.simulate_click(view_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);

        let (insp_open, insp_tab) =
            bridge.read_with(&vcx, |b, _| (b.inspector_open, b.inspector_tab));
        assert!(insp_open);
        assert_eq!(insp_tab, crate::runtime_bridge::InspectorTab::Changes);

        // Clicking `Undo` reveals inline 1-step confirmation [Confirm] [Cancel].
        let undo_btn = vcx
            .debug_bounds("turn-checkpoint-undo-t_mut")
            .expect("Undo button");
        vcx.simulate_click(undo_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);
        assert!(vcx
            .debug_bounds("turn-checkpoint-undo-confirm-t_mut")
            .is_some());
        let cancel_btn = vcx
            .debug_bounds("turn-checkpoint-undo-cancel-t_mut")
            .expect("Cancel button");
        vcx.simulate_click(cancel_btn.center(), gpui::Modifiers::default());
        flush_and_draw(&mut vcx);
        assert!(vcx
            .debug_bounds("turn-checkpoint-undo-confirm-t_mut")
            .is_none());

        // Subsequent non-undone checkpoint touching the same file invalidates Undo safely.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.turn_checkpoints
                    .push(skarn_protocol::TurnCheckpointSummaryDto {
                        session_id: sid.clone(),
                        turn_id: TurnId::new("t_later").unwrap(),
                        created_at_ms: 2000,
                        files: vec![skarn_protocol::TurnCheckpointFileDto {
                            path: "apps/skarn-gpui/src/composer.rs".into(),
                            existed_before: true,
                            existed_after: true,
                        }],
                        undone: false,
                        conflicts: Vec::new(),
                    });
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        flush_and_draw(&mut vcx);
        assert!(
            vcx.debug_bounds("turn-checkpoint-undo-t_mut").is_none(),
            "Undo must be hidden once a later checkpoint modifies the same file"
        );
    }

    #[gpui::test]
    async fn streaming_tail_pacer_and_alpha_fade_preserve_tail_follow_and_settle_cleanly(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pacer_stream").expect("sid");
        let req = RequestId::new("req_pacer_stream").expect("req");
        let turn = TurnId::new("t_pacer_stream").expect("turn");
        let msg = MessageId::new("m_pacer_stream").expect("msg");
        let core_id = runtime.core_instance_id();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pacer test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_pacer").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Stream smoothly please".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_delta = |ev_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: ev_seq,
                    text: text.to_string(),
                }),
            },
        };
        let make_done = |ev_seq: u64, full_text: &str| RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: full_text.to_string(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        };

        let sid_open = sid.clone();
        let bridge_cell = std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open transcript pacer window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");

        // Stream a chunk containing UTF-8 and inline code.
        let chunk = "Liquid streaming 🌍 with `src/ui/motion.rs` settles smoothly.";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, chunk)], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });

        // Initially pacing (revealed < target, FollowMode::Tail preserved).
        let (rev0, tgt0, settled0, _) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert_eq!(tgt0, chunk.len());
        assert!(!settled0);
        assert!(
            rev0 < tgt0,
            "expected pacer to smoothly trail initial burst"
        );
        let (_, _, live_follow0, is_tail0) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live_follow0 && is_tail0);

        // Advance a few 120Hz frames -> text advances and active fade spans appear.
        for _ in 0..4 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(9));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        let (rev1, _, settled1, fade_count1) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert!(rev1 > rev0, "pacer must advance revealed bytes over frames");
        assert!(!settled1);
        assert!(
            fade_count1 > 0,
            "expected active per-run fade spans mid-stream"
        );

        // Turn completion gracefully drains remaining buffered text within <= 350ms
        // and then settles to 0 active animations (0 idle draw).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_done(2, chunk)], cx);
                cx.notify();
            });
        });
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        // Advance past FINISH_DRAIN_MAX_SECS + fade duration so glide finishes completely.
        for _ in 0..45 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        }
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        let (_, _, settled_end, fade_end) = root.read_with(&vcx, |v, _| v.tail_pacer_snapshot());
        assert!(settled_end);
        assert_eq!(fade_end, 0);
        let (_, _, live_follow_end, is_tail_end) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live_follow_end && is_tail_end);
    }

    #[gpui::test]
    async fn wheel_lines_activates_scroll_spring_and_pixels_bypass_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_wheel_spring").expect("sid");
        let messages: Vec<MessageDto> = (0..18)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_wheel_{i}")).expect("mid"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Message {i}\n\n{}\n\n{}",
                    "Line of transcript content to make the viewport tall and scrollable. "
                        .repeat(4),
                    "Second paragraph confirming smooth wheel interpolation."
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Wheel spring test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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
        };

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open wheel test window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);
        draw(&mut vcx);

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let max_offset = root.read_with(&vcx, |v, _| {
            f32::from(v.list_state_for_test().max_offset_for_scrollbar().y)
        });
        assert!(
            max_offset > 300.0,
            "transcript must be scrollable, got max_offset={max_offset}"
        );

        // 1. ScrollDelta::Pixels bypasses wheel_scroll_spring and scrolls directly.
        let (_, dist_before_px, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(120.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        draw(&mut vcx);
        let (_, dist_after_px, live_after_px, _) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (px_val, px_tgt, px_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            px_settled && px_val == 0.0 && px_tgt == 0.0,
            "ScrollDelta::Pixels must bypass wheel_scroll_spring, got ({px_val}, {px_tgt}, {px_settled})"
        );
        assert!(
            (dist_after_px - dist_before_px - 120.0).abs() <= 2.0,
            "ScrollDelta::Pixels must scroll immediately by ~120px: before_dist={dist_before_px}, after_dist={dist_after_px}"
        );
        assert!(!live_after_px);

        // 2. ScrollDelta::Lines activates wheel_scroll_spring, interpolates smoothly, and settles cleanly.
        let (_, dist_before_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (ln_val0, ln_tgt0, ln_settled0) =
            root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            !ln_settled0 && (ln_tgt0 - (-60.0)).abs() < 0.5 && ln_val0 == 0.0,
            "ScrollDelta::Lines must activate wheel_scroll_spring with -60px target, got ({ln_val0}, {ln_tgt0}, {ln_settled0})"
        );

        // Advance a few 120Hz frames -> scrolls partway toward target while still unsettled.
        for _ in 0..3 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(8));
            draw(&mut vcx);
        }
        let (_, dist_mid_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (_, _, ln_settled_mid) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            dist_mid_ln > dist_before_ln + 1.0 && dist_mid_ln < dist_before_ln + 60.0,
            "expected progressive mid-flight scroll: before_dist={dist_before_ln}, mid_dist={dist_mid_ln}"
        );
        assert!(!ln_settled_mid);

        // Advance past SCROLL settle (~200ms) -> settles cleanly to idle with 0 active animations.
        for _ in 0..24 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_end_ln, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (ln_val_end, ln_tgt_end, ln_settled_end) =
            root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            ln_settled_end && ln_val_end == 0.0 && ln_tgt_end == 0.0,
            "wheel_scroll_spring must reset cleanly at rest, got ({ln_val_end}, {ln_tgt_end}, {ln_settled_end})"
        );
        assert!(
            ((dist_end_ln - dist_before_ln) - 60.0).abs() <= 2.0,
            "expected ~60px total upward scroll after settle, got {}",
            dist_end_ln - dist_before_ln
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn scrolling_up_with_mouse_wheel_from_bottom_after_stream_ends_detaches_tail_and_moves_viewport(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, ChatDeltaDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let core_id = runtime.core_instance_id();
        let sid = SessionId::new("sess_wheel_up_after_stream").expect("sid");
        let req = RequestId::new("req_wheel_up_after_stream").expect("req");
        let turn = TurnId::new("t_wheel_up_after_stream").expect("turn");
        let msg = MessageId::new("m_wheel_up_after_stream").expect("msg");

        let long_md = (0..24)
            .map(|i| {
                format!(
                    "### Section {i}\n\n{}\n\nParagraph {i} closing line.",
                    "Detailed multi-block response content ensuring the finished transcript extends well past the viewport. "
                        .repeat(2)
                )
            })
            .collect::<Vec<_>>()
            .join("\n\n");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Wheel up after stream test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_wheel_up").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Write a long multi-block explanation.".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_capture = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_capture.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open wheel up after stream window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // Stream the long multi-block response and finish the turn pinned at FollowMode::Tail.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::TurnDelta {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: Some(sid.clone()),
                            request_id: Some(req.clone()),
                            sequence: 1,
                            payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                request_id: req.clone(),
                                session_id: sid.clone(),
                                turn_id: turn.clone(),
                                message_id: msg.clone(),
                                sequence: 1,
                                text: long_md,
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        vcx.background_executor.advance_clock(Duration::from_millis(
            crate::runtime_bridge::STREAM_COALESCE_MS + 10,
        ));
        vcx.run_until_parked();
        draw(&mut vcx);
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                if let Some(s) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid) {
                    s.timeline.push(AgentTimelineEntryDto {
                        sequence: 2,
                        event: AgentTimelineEventDto::AgentTurnDone(AgentTurnDoneDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: turn.clone(),
                            total_tokens: 400,
                            cost_usd: 0.02,
                            num_tools: 0,
                            approved: 0,
                            denied: 0,
                            completed: true,
                            end_message: "agent turn complete".into(),
                            model_id: Some("test/model".into()),
                            error: None,
                            context_usage: None,
                        }),
                    });
                    s.active_request_id = None;
                    s.active_turn_id = None;
                    if let Some(st) = s.state.as_mut() {
                        st.state = skarn_protocol::AgentPhase::Done;
                    }
                }
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        // Settle streaming tail pacer so we are completely idle at the bottom.
        for _ in 0..40 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let max_y = root.read_with(&vcx, |v, _| {
            f32::from(v.list_state_for_test().max_offset_for_scrollbar().y)
        });
        let top_before = root.read_with(&vcx, |v, _| v.list_state_for_test().logical_scroll_top());
        let (_, dist_before, live_before, is_tail_before) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            max_y > 300.0,
            "expected scrollable transcript, got max_y={max_y}"
        );
        assert!(live_before && is_tail_before && dist_before <= 1.0);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Dispatch upward ScrollDelta::Lines wheel events directly from the settled bottom
        // (NO preceding ScrollDelta::Pixels event!).
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (_, _, live_after_evt, is_tail_after_evt) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            !live_after_evt && !is_tail_after_evt,
            "upward ScrollDelta::Lines must immediately detach live_follow and FollowMode::Tail"
        );

        // Advance frames across the SCROLL spring settle window.
        for _ in 0..30 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let top_after = root.read_with(&vcx, |v, _| v.list_state_for_test().logical_scroll_top());
        let (_, dist_after, live_after, is_tail_after) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        let (sp_val, sp_tgt, sp_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            !live_after && !is_tail_after,
            "live_follow must remain detached after upward wheel scroll settles"
        );
        assert!(
            (55.0..=65.0).contains(&dist_after),
            "viewport must actually move up ~60px from bottom after stream ends, got dist_after={dist_after}"
        );
        assert!(
            top_after.item_ix < top_before.item_ix
                || (top_after.item_ix == top_before.item_ix
                    && top_after.offset_in_item < top_before.offset_in_item),
            "logical_scroll_top must move up: before={top_before:?}, after={top_after:?}"
        );
        assert!(
            sp_settled && sp_val == 0.0 && sp_tgt == 0.0,
            "wheel spring must settle to 0 idle, got ({sp_val}, {sp_tgt}, {sp_settled})"
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);

        // Scroll back down to the bottom via ScrollDelta::Lines -> re-engages FollowMode::Tail cleanly.
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, -10.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        for _ in 0..30 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_bottom, live_bottom, is_tail_bottom) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            live_bottom && is_tail_bottom && dist_bottom <= 2.0,
            "scrolling back down must re-engage FollowMode::Tail cleanly (live={live_bottom}, tail={is_tail_bottom}, dist={dist_bottom})"
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn scroll_delta_pixels_bypasses_wheel_spring(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pixels_bypass").expect("sid");
        let messages: Vec<MessageDto> = (0..18)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_px_{i}")).expect("mid"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Message {i}\n\n{}",
                    "Trackpad pixel scroll bypass check content. ".repeat(6)
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Pixels bypass test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages,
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
        };

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(540.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open pixels bypass window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);
        draw(&mut vcx);

        let vp = root.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        let (_, dist_before, _, _) = root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.0), px(90.0))),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        let (sp_val, sp_tgt, sp_settled) = root.read_with(&vcx, |v, _| v.wheel_spring_snapshot());
        assert!(
            sp_settled && sp_val == 0.0 && sp_tgt == 0.0,
            "ScrollDelta::Pixels must not enter wheel_scroll_spring, got ({sp_val}, {sp_tgt}, {sp_settled})"
        );
        draw(&mut vcx);
        let (_, dist_after, live_after, is_tail_after) =
            root.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(!live_after && !is_tail_after);
        assert!(
            (dist_after - dist_before - 90.0).abs() <= 2.0,
            "ScrollDelta::Pixels must scroll immediately by ~90px, got {}",
            dist_after - dist_before
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
    }

    #[gpui::test]
    async fn ink_streaming_and_right_inspector_motion_preserve_tail_follow_and_bottom_scroll_up(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_ink_motion").expect("sid");
        let req = RequestId::new("req_ink_motion").expect("req");
        let turn = TurnId::new("t_ink_motion").expect("turn");
        let msg = MessageId::new("m_ink_motion").expect("msg");
        let core_id = runtime.core_instance_id();

        let mut messages: Vec<MessageDto> = (0..12)
            .map(|i| MessageDto {
                message_id: MessageId::new(format!("m_hist_{i}")).expect("mh"),
                session_id: sid.clone(),
                role: if i % 2 == 0 {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                },
                text: format!(
                    "Historical turn {i}\n\n{}",
                    "Calm editorial prose with `src/main.rs` and **bold** terms. ".repeat(5)
                ),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            })
            .collect();
        messages.push(MessageDto {
            message_id: MessageId::new("m_u_live").expect("mu"),
            session_id: sid.clone(),
            role: MessageRole::User,
            text: "Stream editorial ink output".into(),
            model_id: None,
            images: Vec::new(),
            context_mentions: Vec::new(),
        });

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Ink motion test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages,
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
        };

        let make_delta = |ev_seq: u64, text: &str| RuntimeEvent::TurnDelta {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    sequence: ev_seq,
                    text: text.to_string(),
                }),
            },
        };
        let make_done = |ev_seq: u64, full_text: &str| RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: ev_seq,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: full_text.to_string(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        };

        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                crate::register_global_keybindings(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(1280.0), px(760.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.active_session_id = Some(sid_open.clone());
                            b.snapshot.sessions = vec![session];
                            b.sidebar_open = true;
                            b.inspector_open = false;
                            b.inspector_width_px = 380.0;
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        cx.new(|cx| crate::AgentsWindow::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open agents ink motion window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("agents root");
        let (bridge, transcript) =
            root.read_with(&vcx, |w, _| (w.bridge.clone(), w.transcript.clone()));
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Stream a response containing inline code, em-dash, emoji, and bold prose.
        let chunk = "## Summary\n\nUpdated `apps/skarn-gpui/src/markdown.rs` — **smooth** ink 🌍 flows cleanly.";
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_delta(1, chunk)], cx);
                cx.notify();
            });
        });
        draw(&mut vcx);
        let (_, _, live0, tail0) = transcript.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(live0 && tail0, "streaming must stay in FollowMode::Tail");

        // Open and expand Right Inspector mid-stream -> verify 480px transcript floor holds.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.toggle_inspector(cx);
                b.toggle_inspector_expanded_for_viewport(1280.0, cx);
            });
        });
        for _ in 0..8 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
            let center_w = f32::from(
                vcx.debug_bounds("agents-chat-drop-surface")
                    .expect("center transcript bounds")
                    .size
                    .width,
            );
            assert!(
                center_w >= crate::runtime_bridge::TRANSCRIPT_MIN_WIDTH_PX - 1.0,
                "480px transcript floor violated during inspector motion: {center_w}px"
            );
        }

        // Complete stream and let inspector settle -> 0 active animations (0 idle).
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(vec![make_done(2, chunk)], cx);
                cx.notify();
            });
        });
        for _ in 0..35 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        assert_eq!(
            transcript.read_with(&vcx, |v, _| v.active_animation_count()),
            0
        );
        assert_eq!(
            root.read_with(&vcx, |w, _| w.shell_active_animation_count()),
            0
        );

        // From bottom sentinel after stream ends, discrete upward wheel detaches cleanly.
        let vp = transcript.read_with(&vcx, |v, _| v.list_state_for_test().viewport_bounds());
        vcx.simulate_event(gpui::ScrollEvent {
            position: vp.center(),
            delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 3.0)),
            modifiers: gpui::Modifiers::none(),
            touch_phase: gpui::TouchPhase::Moved,
            source: gpui::ScrollSource::default(),
        });
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(10));
            draw(&mut vcx);
        }
        let (_, dist_up, live_after, tail_after) =
            transcript.read_with(&vcx, |v, _| v.scroll_state_snapshot());
        assert!(
            !live_after && !tail_after,
            "upward wheel scroll at bottom sentinel must detach from tail"
        );
        assert!(
            dist_up > 10.0,
            "expected viewport to scroll upward from bottom sentinel, got dist={dist_up}"
        );
    }

    #[gpui::test]
    async fn long_user_prompt_auto_clamps_and_toggles_full_message(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_prompt_clamp").expect("sid");
        let sid_other = SessionId::new("sess_prompt_other").expect("sid_other");

        let short_text = "Short prompt with zero extra chrome.";
        let long_text = (1..=14)
            .map(|i| format!("Line {i}: Inspect calm-canvas spacing — token check 🌍"))
            .collect::<Vec<_>>()
            .join("\n");
        let long_single_line = "café ".repeat(110);

        // Pure UTF-8 heuristic checks.
        assert!(clamp_user_prompt_preview(short_text).is_none());
        let clamped_multi = clamp_user_prompt_preview(&long_text).expect("long multi-line clamps");
        assert!(clamped_multi.ends_with('…'));
        assert!(clamped_multi.len() < long_text.len());
        let clamped_single =
            clamp_user_prompt_preview(&long_single_line).expect("long single-line clamps");
        assert!(clamped_single.ends_with('…'));
        assert!(clamped_single.len() < long_single_line.len());

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Prompt clamp test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_short").expect("m_short"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: short_text.into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_long").expect("m_long"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: long_text.clone(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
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
        };
        let other_session = AgentSessionLiveDto {
            session_id: sid_other.clone(),
            title: "Other session".into(),
            ..session.clone()
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session, other_session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open prompt clamp window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Short prompt has zero toggle chrome; long prompt clamps by default within ~560px.
        let short_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_short")
            .expect("short bubble bounds");
        let long_collapsed_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("long bubble bounds");
        let long_text_bounds = vcx
            .debug_bounds("user-prompt-text-m_long")
            .expect("long collapsed text bounds");
        assert!(
            long_text_bounds.top() >= long_collapsed_bounds.top(),
            "collapsed user text top {:?} spilled above bubble top {:?}",
            long_text_bounds.top(),
            long_collapsed_bounds.top()
        );
        assert!(
            long_text_bounds.bottom() <= long_collapsed_bounds.bottom(),
            "collapsed user text bottom {:?} spilled below bubble bottom {:?}",
            long_text_bounds.bottom(),
            long_collapsed_bounds.bottom()
        );
        assert!(f32::from(short_bounds.size.width) <= 560.5);
        assert!(f32::from(long_collapsed_bounds.size.width) <= 560.5);
        let toggle_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("long prompt must show 'Show full message' toggle");
        assert!(
            toggle_bounds.origin.y >= long_collapsed_bounds.origin.y,
            "only long prompt below short prompt should render toggle"
        );
        let h_collapsed = f32::from(long_collapsed_bounds.size.height);

        // Expand -> full content renders cleanly and bubble height grows.
        vcx.simulate_click(toggle_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        let long_expanded_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("expanded long bubble bounds");
        let h_expanded = f32::from(long_expanded_bounds.size.height);
        assert!(
            h_expanded > h_collapsed + 40.0,
            "expected expanded bubble to grow: collapsed={h_collapsed}, expanded={h_expanded}"
        );

        // Collapse -> returns cleanly to original clamped height with no ListState errors.
        let toggle_collapse_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("Show less toggle bounds");
        vcx.simulate_click(toggle_collapse_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(!root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        let long_recollapsed_bounds = vcx
            .debug_bounds("user-prompt-bubble-m_long")
            .expect("recollapsed long bubble bounds");
        assert!(
            (f32::from(long_recollapsed_bounds.size.height) - h_collapsed).abs() <= 1.0,
            "recollapsed height must match initial collapsed height"
        );

        // Re-expand and switch session -> expanded_user_prompts clears cleanly.
        let toggle_reexpand_bounds = vcx
            .debug_bounds("user-prompt-toggle-expand")
            .expect("toggle bounds");
        vcx.simulate_click(toggle_reexpand_bounds.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.contains("m_long")));
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_other);
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.expanded_user_prompts.is_empty()));
    }

    #[gpui::test]
    async fn borderless_work_rows_and_active_status_sweep_settle_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::{AgentStateDto, EventEnvelope, FrontendEvent};
        use skarn_runtime::RuntimeEvent;

        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_sweep").expect("sid");
        let req = RequestId::new("req_sweep").expect("req");
        let turn = TurnId::new("t_sweep").expect("turn");
        let msg = MessageId::new("m_sweep").expect("msg");
        let core_id = runtime.agents_snapshot().core_instance_id;

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Sweep test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: Some(turn.clone()),
            state: Some(AgentStateDto {
                request_id: req.clone(),
                session_id: sid.clone(),
                turn_id: turn.clone(),
                state: skarn_protocol::AgentPhase::Thinking,
                tool_name: None,
            }),
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_sweep").expect("mu"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Audit transcript chrome".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let make_tool_pair = |seq_start: u64, cid: &str, name: &str, arg: &str, is_err: bool| {
            let call = RuntimeEvent::Protocol {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq_start,
                    payload: FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                        session_id: sid.clone(),
                        request_id: req.clone(),
                        turn_id: turn.clone(),
                        call_id: cid.into(),
                        tool_name: name.into(),
                        args_json: arg.into(),
                    }),
                },
            };
            let res = RuntimeEvent::Protocol {
                envelope: EventEnvelope {
                    protocol_version: skarn_protocol::PROTOCOL_VERSION,
                    core_instance_id: core_id.clone(),
                    workspace_id: None,
                    session_id: Some(sid.clone()),
                    request_id: Some(req.clone()),
                    sequence: seq_start + 1,
                    payload: FrontendEvent::ToolResult(ToolResultDto {
                        session_id: sid.clone(),
                        request_id: req.clone(),
                        turn_id: turn.clone(),
                        call_id: cid.into(),
                        result_summary: if is_err {
                            "exit 1: permission denied".into()
                        } else {
                            "ok".into()
                        },
                        is_err,
                        policy_blocked: false,
                    }),
                },
            };
            vec![call, res]
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(820.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.view_mode = TranscriptViewMode::Verbose;
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open sweep test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Live thinking starts -> borderless collapsed header + active status luminance sweep.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(
                    vec![RuntimeEvent::TurnDelta {
                        envelope: EventEnvelope {
                            protocol_version: skarn_protocol::PROTOCOL_VERSION,
                            core_instance_id: core_id.clone(),
                            workspace_id: None,
                            session_id: Some(sid.clone()),
                            request_id: Some(req.clone()),
                            sequence: 1,
                            payload: FrontendEvent::ChatDelta(ChatDeltaDto {
                                session_id: sid.clone(),
                                request_id: req.clone(),
                                turn_id: turn.clone(),
                                message_id: msg.clone(),
                                sequence: 1,
                                text: "<think>Inspecting canvas framing.".into(),
                            }),
                        },
                    }],
                    cx,
                );
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(
            vcx.debug_bounds("turn-work-trigger-t_sweep").is_some(),
            "collapsed live thinking header must render"
        );
        let (active0, phase0) = root.read_with(&vcx, |v, _| v.status_sweep_snapshot());
        assert!(active0, "status sweep must run while actively working");
        assert!(root.read_with(&vcx, |v, _| v.active_animation_count()) > 0);
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations) > 0,
            "frame telemetry must report active sweep while working"
        );

        for _ in 0..8 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(50));
            draw(&mut vcx);
        }
        let (active1, phase1) = root.read_with(&vcx, |v, _| v.status_sweep_snapshot());
        assert!(active1);
        assert_ne!(
            phase0, phase1,
            "status sweep phase must advance smoothly across active frames"
        );
        let t = StudioTheme::basalt_dark();
        assert_ne!(status_sweep_color(t, 0.0), status_sweep_color(t, 0.9));

        // 2. reduce_motion disables sweep immediately and reports 0 active animations.
        vcx.update(|_, cx| cx.set_reduce_motion(true));
        draw(&mut vcx);
        assert_eq!(
            root.read_with(&vcx, |v, _| v.status_sweep_snapshot()),
            (false, 0.0)
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.status_sweep_snapshot().0));

        // 3. Emit grouped read/command tools + 1 errored tool and finish turn -> settles to 0 idle.
        let mut evs = Vec::new();
        evs.extend(make_tool_pair(
            2,
            "r1",
            "read_file",
            r#"{"path":"a.rs"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            4,
            "r2",
            "read_file",
            r#"{"path":"b.rs"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            6,
            "cmd1",
            "run_command",
            r#"{"command":"git status"}"#,
            false,
        ));
        evs.extend(make_tool_pair(
            8,
            "err1",
            "run_command",
            r#"{"command":"cat missing"}"#,
            true,
        ));
        evs.push(RuntimeEvent::Protocol {
            envelope: EventEnvelope {
                protocol_version: skarn_protocol::PROTOCOL_VERSION,
                core_instance_id: core_id.clone(),
                workspace_id: None,
                session_id: Some(sid.clone()),
                request_id: Some(req.clone()),
                sequence: 10,
                payload: FrontendEvent::ChatCompleted(skarn_protocol::ChatCompletedDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: turn.clone(),
                    message_id: msg.clone(),
                    model_id: Some("test/model".into()),
                    text: "Done auditing.".into(),
                    total_tokens: 0,
                    cost_usd: 0.0,
                }),
            },
        });
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let _ = b.apply_runtime_events(evs, cx);
                cx.notify();
            });
        });
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }

        // Borderless grouped row renders and expands cleanly; errored row remains visible.
        let grp_bounds = vcx
            .debug_bounds("transcript-tool-group-t_sweep-g0")
            .expect("grouped tool row must render");
        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_none());
        assert!(vcx.debug_bounds("transcript-tool-row-err1").is_some());
        vcx.simulate_click(grp_bounds.center(), gpui::Modifiers::none());
        for _ in 0..25 {
            vcx.background_executor
                .advance_clock(Duration::from_millis(16));
            draw(&mut vcx);
        }
        assert!(vcx.debug_bounds("transcript-tool-row-r1").is_some());
        assert!(vcx.debug_bounds("transcript-tool-row-cmd1").is_some());

        // Strictly 0 idle once settled.
        assert_eq!(
            root.read_with(&vcx, |v, _| v.status_sweep_snapshot()),
            (false, 0.0)
        );
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "frame telemetry must settle strictly to 0 idle after turn completion"
        );
    }

    #[gpui::test]
    async fn copy_message_copies_full_unclamped_user_prompt_and_full_assistant_response(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid_user = SessionId::new("sess_copy_user").expect("sid_user");
        let sid_asst = SessionId::new("sess_copy_asst").expect("sid_asst");
        let full_user_prompt = (1..=14)
            .map(|i| format!("Line {i}: Inspect café tokens — multi-byte check 🌍"))
            .collect::<Vec<_>>()
            .join("\n");
        let clamped = clamp_user_prompt_preview(&full_user_prompt).expect("must clamp");
        assert!(clamped.ends_with('…'));
        assert_ne!(clamped, full_user_prompt);

        let full_asst_markdown = "\
## Summary

First paragraph with **bold** details and `CommitMono`.

```rust
fn verify() -> usize {
    42
}
```

Final paragraph with café — 🌍.";

        let user_only_session = AgentSessionLiveDto {
            session_id: sid_user.clone(),
            title: "Copy user test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u_long").expect("m_u_long"),
                session_id: sid_user.clone(),
                role: MessageRole::User,
                text: full_user_prompt.clone(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        let turn_id = TurnId::new("t_copy_asst").expect("t_copy_asst");
        let asst_msg_id = MessageId::new("m_a_multi").expect("m_a_multi");
        let req_id = skarn_protocol::RequestId::new("req_copy_asst").expect("req_copy_asst");
        let asst_session = AgentSessionLiveDto {
            session_id: sid_asst.clone(),
            title: "Copy assistant test".into(),
            created_at: Some(1),
            updated_at: Some(3),
            messages: vec![MessageDto {
                message_id: asst_msg_id.clone(),
                session_id: sid_asst.clone(),
                role: MessageRole::Assistant,
                text: format!(
                    "<think>Internal hidden working status label</think>\n{full_asst_markdown}"
                ),
                model_id: Some("test/model".into()),
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
            timeline: vec![
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 1,
                    event: skarn_protocol::AgentTimelineEventDto::ToolCallStarted(
                        skarn_protocol::ToolCallStartedDto {
                            request_id: req_id.clone(),
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            call_id: "c_read".into(),
                            tool_name: "read_file".into(),
                            args_json: r#"{"path":"src/main.rs"}"#.into(),
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 2,
                    event: skarn_protocol::AgentTimelineEventDto::ToolResult(
                        skarn_protocol::ToolResultDto {
                            request_id: req_id.clone(),
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            call_id: "c_read".into(),
                            result_summary: "ok".into(),
                            is_err: false,
                            policy_blocked: false,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 3,
                    event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                        skarn_protocol::ChatCompletedDto {
                            request_id: req_id,
                            session_id: sid_asst.clone(),
                            turn_id: turn_id.clone(),
                            message_id: asst_msg_id,
                            model_id: Some("test/model".into()),
                            text: format!(
                                "<think>Internal hidden working status label</think>\n{full_asst_markdown}"
                            ),
                            total_tokens: 0,
                            cost_usd: 0.0,
                        },
                    ),
                },
            ],
            ..user_only_session.clone()
        };

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid_user.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![user_only_session, asst_session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open copy test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Clamped user prompt still copies the FULL un-clamped raw text.
        assert!(vcx.debug_bounds("user-prompt-toggle-expand").is_some());
        let user_copy_btn = vcx
            .debug_bounds("transcript-action-copy")
            .expect("user copy button");
        vcx.simulate_click(user_copy_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let copied_user = vcx
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("clipboard text after user copy");
        assert_eq!(copied_user, full_user_prompt);
        assert!(copied_user.contains("Line 14:"));
        assert_eq!(
            root.read_with(&vcx, |v, _| v.copied_key.clone()),
            Some("user-m_u_long".to_string())
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // Session switch cancels/clears active copy confirmation immediately.
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.active_session_id = Some(sid_asst.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert_eq!(root.read_with(&vcx, |v, _| v.copied_key.clone()), None);

        // Assistant response spans multiple blocks; Copy writes full raw Markdown
        // without internal thinking/working-status labels.
        let block_count = root.read_with(&vcx, |v, _| {
            v.cached_items
                .iter()
                .filter(|it| matches!(it, TranscriptItem::AssistantBlock { .. }))
                .count()
        });
        assert!(
            block_count >= 3,
            "expected multi-block assistant turn, got {block_count}"
        );
        let asst_copy_btn = vcx
            .debug_bounds("transcript-action-copy")
            .expect("assistant copy button");
        vcx.simulate_click(asst_copy_btn.center(), gpui::Modifiers::none());
        draw(&mut vcx);
        let copied_asst = vcx
            .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("clipboard text after assistant copy");
        assert_eq!(copied_asst, full_asst_markdown);
        assert!(!copied_asst.contains("Internal hidden working status label"));
        assert!(!copied_asst.contains("read_file"));
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );

        // After ~1.5s one-shot timer elapses, transient `Copied` resets with 0 idle frames.
        vcx.background_executor
            .advance_clock(Duration::from_millis(1600));
        vcx.run_until_parked();
        draw(&mut vcx);
        assert_eq!(root.read_with(&vcx, |v, _| v.copied_key.clone()), None);
        assert_eq!(root.read_with(&vcx, |v, _| v.active_animation_count()), 0);
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0
        );
    }

    #[gpui::test]
    async fn retry_button_resubmits_triggering_prompt_and_blocks_during_active_stream(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_retry_test").expect("sid");
        let req_1 = skarn_protocol::RequestId::new("req_retry_1").expect("req_1");
        let req_2 = skarn_protocol::RequestId::new("req_retry_2").expect("req_2");
        let turn_1 = TurnId::new("t_retry_1").expect("turn_1");
        let turn_2 = TurnId::new("t_retry_2").expect("turn_2");
        let msg_a1 = MessageId::new("m_a1").expect("m_a1");

        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Retry test".into(),
            created_at: Some(1),
            updated_at: Some(2),
            model_id: Some("test/model".into()),
            mode: AgentModeDto::Review,
            durable: true,
            active_request_id: None,
            active_turn_id: None,
            state: None,
            messages: vec![
                MessageDto {
                    message_id: MessageId::new("m_u1").expect("m_u1"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Audit theme tokens".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: msg_a1.clone(),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Theme tokens audited.".into(),
                    model_id: Some("test/model".into()),
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
                MessageDto {
                    message_id: MessageId::new("m_u2").expect("m_u2"),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Run verification suite".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                },
            ],
            timeline: vec![
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 1,
                    event: skarn_protocol::AgentTimelineEventDto::ToolCallStarted(
                        skarn_protocol::ToolCallStartedDto {
                            request_id: req_1.clone(),
                            session_id: sid.clone(),
                            turn_id: turn_1.clone(),
                            call_id: "c_edit".into(),
                            tool_name: "edit_file".into(),
                            args_json:
                                r#"{"path":"src/theme.rs","old_string":"a","new_string":"b"}"#
                                    .into(),
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 2,
                    event: skarn_protocol::AgentTimelineEventDto::ToolResult(
                        skarn_protocol::ToolResultDto {
                            request_id: req_1.clone(),
                            session_id: sid.clone(),
                            turn_id: turn_1.clone(),
                            call_id: "c_edit".into(),
                            result_summary: "ok".into(),
                            is_err: false,
                            policy_blocked: false,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 3,
                    event: skarn_protocol::AgentTimelineEventDto::ChatCompleted(
                        skarn_protocol::ChatCompletedDto {
                            request_id: req_1,
                            session_id: sid.clone(),
                            turn_id: turn_1,
                            message_id: msg_a1,
                            model_id: Some("test/model".into()),
                            text: "Theme tokens audited.".into(),
                            total_tokens: 0,
                            cost_usd: 0.0,
                        },
                    ),
                },
                skarn_protocol::AgentTimelineEntryDto {
                    sequence: 4,
                    event: skarn_protocol::AgentTimelineEventDto::ChatFailed(
                        skarn_protocol::ChatFailedDto {
                            request_id: req_2,
                            session_id: sid.clone(),
                            turn_id: turn_2,
                            error: skarn_protocol::ProtocolErrorDto {
                                code: "provider_timeout".into(),
                                message: "Upstream request timed out.".into(),
                                retryable: true,
                                ..Default::default()
                            },
                        },
                    ),
                },
            ],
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
        };

        let session_for_stream = session.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sid_open = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(true);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(720.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open retry test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };
        draw(&mut vcx);

        // Latest item is a failed empty-prose turn: Retry is visible; Copy/Reply stay absent for empty prose.
        assert_eq!(
            root.read_with(&vcx, |v, _| v
                .latest_settled_assistant_turn_id()
                .map(str::to_string)),
            Some("t_retry_2".to_string())
        );
        let retry_btn = vcx
            .debug_bounds("transcript-action-retry")
            .expect("retry button on failed turn");
        vcx.simulate_click(retry_btn.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        draw(&mut vcx);

        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.dispatched_prompts.clone()),
            vec!["Run verification suite".to_string()]
        );
        assert!(root.read_with(&vcx, |v, _| v.live_follow));
        assert!(root.read_with(&vcx, |v, _| v.list_state.is_following_tail()));

        // While a turn is actively streaming, Retry is blocked at both UI and bridge layers.
        let req_live = skarn_protocol::RequestId::new("req_retry_live").expect("req_live");
        let turn_live = TurnId::new("t_retry_live").expect("turn_live");
        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let mut live = session_for_stream.clone();
                live.active_request_id = Some(req_live.clone());
                live.state = Some(skarn_protocol::AgentStateDto {
                    request_id: req_live.clone(),
                    session_id: sid.clone(),
                    turn_id: turn_live.clone(),
                    state: skarn_protocol::AgentPhase::Thinking,
                    tool_name: None,
                });
                b.snapshot.sessions = vec![live];
                b.active_session_id = Some(sid.clone());
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(
            bridge.read_with(&vcx, |b, _| b.is_active_turn_running()),
            "streaming session must report active turn running"
        );

        let blocked = vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                b.retry_prompt_for_turn("Run verification suite".into(), cx)
            })
        });
        assert!(!blocked, "bridge must block Retry while streaming");
        if let Some(btn) = vcx.debug_bounds("transcript-action-retry") {
            vcx.simulate_click(btn.center(), gpui::Modifiers::none());
            vcx.run_until_parked();
            draw(&mut vcx);
        }
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.dispatched_prompts.len()),
            1,
            "clicking Retry while streaming must not double-dispatch"
        );
        assert!(root.read_with(&vcx, |v, _| v.list_state.is_following_tail()));
    }

    #[gpui::test]
    async fn launch_emblem_respects_reduce_motion_and_clears_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_launch_ui").expect("sid");
        let req = skarn_protocol::RequestId::new("req_launch_ui").expect("req");
        let session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "Launch Test".into(),
            created_at: None,
            updated_at: None,
            model_id: None,
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req.clone()),
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_u1").expect("m_u1"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "Start Codex".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
            plane_id: skarn_protocol::PlaneId::codex_app_server(),
            workspace_isolation: skarn_protocol::WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
            launch_state: Some(skarn_protocol::PlaneLaunchStateDto {
                plane_id: skarn_protocol::PlaneId::codex_app_server(),
                stage: skarn_protocol::PlaneLaunchStage::Initializing,
                started_at_ms: 1_000,
            }),
        };

        let session_for_open = session.clone();
        let sid_open = sid.clone();
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                            origin: gpui::point(px(0.0), px(0.0)),
                            size: gpui::size(px(900.0), px(640.0)),
                        })),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(rt, false, cx));
                        bridge.update(cx, |b, cx| {
                            b.snapshot.sessions = vec![session_for_open];
                            b.active_session_id = Some(sid_open.clone());
                            b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                            cx.notify();
                        });
                        *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open launch test window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("transcript root");
        let draw = |vcx: &mut gpui::VisualTestContext| {
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });
        };

        // 1. Active cold launch with motion enabled: emblem animates and telemetry > 0.
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(vcx.debug_bounds("transcript-agent-launch-row").is_some());
        assert!(vcx.debug_bounds("transcript-launch-stop-btn").is_some());
        assert!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot().0),
            "launch emblem must animate while launching and !reduce_motion"
        );
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()) > 0,
            "FrameTelemetry::active_animations must be > 0 while launching"
        );

        // 2. Under reduce_motion == true: zero animation frames requested (active_animations == 0).
        vcx.update(|_, cx| cx.set_reduce_motion(true));
        draw(&mut vcx);
        assert_eq!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot()),
            (false, 0.0)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0,
            "reduce_motion must keep active_animations strictly 0"
        );

        // 3. Turn motion back on, then clear launch_state: telemetry resets strictly to 0.
        vcx.update(|_, cx| cx.set_reduce_motion(false));
        draw(&mut vcx);
        assert!(root.read_with(&vcx, |v, _| v.launch_anim_snapshot().0));

        vcx.update(|_, cx| {
            bridge.update(cx, |b, cx| {
                let mut cleared = session.clone();
                cleared.launch_state = None;
                cleared.active_request_id = None;
                b.snapshot.sessions = vec![cleared];
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
        });
        draw(&mut vcx);
        assert!(vcx.debug_bounds("transcript-agent-launch-row").is_none());
        assert_eq!(
            root.read_with(&vcx, |v, _| v.launch_anim_snapshot()),
            (false, 0.0)
        );
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
            0,
            "clearing launch_state must immediately reset FrameTelemetry::active_animations to 0"
        );
    }

    #[gpui::test]
    async fn transcript_search_bar_stays_within_260px_and_320px_panes_with_zero_idle_anims(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(420.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_transcript_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open transcript narrow window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            let root = window.root(&mut vcx).expect("transcript root");
            vcx.update(|window, cx| {
                bridge.update(cx, |b, cx| {
                    b.new_session(cx);
                    let sid = b.active_session_id.clone().expect("sid");
                    if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid)
                    {
                        sess.messages.push(MessageDto {
                            message_id: MessageId::new("m-search-1").unwrap(),
                            session_id: sid.clone(),
                            role: MessageRole::User,
                            text: "Search target line".into(),
                            model_id: None,
                            images: Vec::new(),
                            context_mentions: Vec::new(),
                        });
                    }
                    b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                    cx.notify();
                });
                root.update(cx, |v, cx| v.open_search(window, cx));
                window.refresh();
                let _ = window.draw(cx);
            });

            let bar = vcx
                .debug_bounds("transcript-search-bar")
                .expect("search bar bounds");
            assert!(
                f32::from(bar.left()) >= -0.5 && f32::from(bar.right()) <= width + 0.5,
                "transcript-search-bar@{width}: overflowed pane (bar={bar:?})"
            );
            assert_eq!(
                bridge.read_with(&vcx, |b, _| b.frame_telemetry.active_animations()),
                0,
                "transcript search bar at rest must keep active_animations == 0"
            );
        }
    }

    #[gpui::test]
    async fn transcript_approval_and_error_cards_fit_260px_and_320px_without_collapse(
        cx: &mut gpui::TestAppContext,
    ) {
        for width in [260.0_f32, 320.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(520.0)),
            };
            let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let bridge_sink = bridge_cell.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    register_transcript_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            *bridge_sink.borrow_mut() = Some(bridge.clone());
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open transcript approval window");

            let bridge = bridge_cell.borrow().clone().expect("bridge");
            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            let root = window.root(&mut vcx).expect("transcript root");
            vcx.update(|_, cx| {
                bridge.update(cx, |b, cx| {
                    b.new_session(cx);
                    let sid = b.active_session_id.clone().expect("sid");
                    if let Some(sess) = b.snapshot.sessions.iter_mut().find(|s| s.session_id == sid)
                    {
                        sess.approvals.push(ApprovalNeededDto {
                            request_id: RequestId::new("req_ap_narrow").unwrap(),
                            session_id: sid.clone(),
                            turn_id: TurnId::new("turn_ap_narrow").unwrap(),
                            approval_id: skarn_protocol::ApprovalId::new("ap-narrow").unwrap(),
                            tool_name: "shell.exec".into(),
                            path_or_command:
                                "cargo clippy --workspace --all-targets -- -D warnings".into(),
                            diff_or_input: Some("Verify clean formatting across targets.".into()),
                            workflow: None,
                            plan: None,
                            prompt: None,
                            subagent_id: None,
                            risk: Some(RiskLevelDto::High),
                            action_class: None,
                            question_timeout: None,
                            risk_reasons: vec![
                                "Remote script execution".into(),
                                "Deletes outside workspace".into(),
                            ],
                        });
                        sess.messages.push(MessageDto {
                            message_id: MessageId::new("m-user-err").unwrap(),
                            session_id: sid.clone(),
                            role: MessageRole::User,
                            text: "Run check".into(),
                            model_id: None,
                            images: Vec::new(),
                            context_mentions: Vec::new(),
                        });
                        sess.last_error = Some(skarn_protocol::ProtocolErrorDto {
                            code: "timeout".into(),
                            message: "Request timed out while waiting for provider response."
                                .into(),
                            retryable: true,
                            ..Default::default()
                        });
                    }
                    b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                    cx.notify();
                });
            });
            crate::ui::primitives::begin_row_bounds_capture();
            vcx.draw(gpui::point(px(0.0), px(0.0)), bounds.size, |_, _| div());
            let rows = crate::ui::primitives::take_row_bounds_capture();
            if let Some(ap) = vcx.debug_bounds("transcript-approval-card") {
                assert!(
                    f32::from(ap.left()) >= -0.5 && f32::from(ap.right()) <= width + 0.5,
                    "approval@{width}: card overflowed (ap={ap:?})"
                );
            }
            for row in rows.iter().filter(|r| r.label.contains("Turn failed")) {
                let text_col = row.text_col.expect("error callout text_col");
                assert!(
                    f32::from(text_col.size.width) >= width - 120.0,
                    "error@{width}: text column collapsed to {:?}",
                    text_col.size.width
                );
            }
            let _ = root;
        }
    }

    #[test]
    fn split_status_label_and_single_line_hint_preserve_truncation() {
        assert_eq!(
            split_active_status_label("Working · 12s"),
            ("Working · ", "12s")
        );
        assert_eq!(
            split_active_status_label("Working · 12s · Running command ..."),
            ("Working · 12s · ", "Running command ...")
        );
        assert_eq!(
            split_active_status_label(
                "Working · 12s · Checking layout · long trailing summary segment"
            ),
            (
                "Working · 12s · ",
                "Checking layout · long trailing summary segment"
            )
        );
        assert_eq!(
            single_line_tool_hint("echo first_line\n    echo second_line\tvalue"),
            "echo first_line echo second_line value"
        );
        assert_eq!(
            single_line_tool_hint("git status --short"),
            "git status --short"
        );
    }

    #[gpui::test]
    async fn live_tool_row_and_working_header_truncate_without_overflow_or_collision(
        cx: &mut gpui::TestAppContext,
    ) {
        use skarn_protocol::AgentStateDto;

        let sid = SessionId::new("sess_tool_overflow").expect("sid");
        let req = RequestId::new("req_tool_overflow").expect("req");
        let tid = TurnId::new("t_overflow").expect("tid");
        let mid_narr = MessageId::new("m_overflow_narr").expect("mid");
        let narration = concat!(
            "Inspecting layout · verifying single-line ellipsis truncation ",
            "across narrow transcript panes"
        );
        let long_cmd_args = concat!(
            r#"{"command":"powershell -NoProfile -Command Get-ChildItem -Recurse "#,
            r#"-Path /example/very/deeply/nested/directory/with/"#,
            r#"extremely_long_unbroken_segment_abcdefghijklmnopqrstuvwxyz0123456789"}"#
        );
        let multi_cmd_args = concat!(
            r#"{"command":"echo first_line\necho second_line_with_very_long_path_"#,
            r#"/example/alpha/beta/gamma/delta/epsilon/zeta/eta/theta/iota/kappa"}"#
        );
        let mcp_tool = concat!(
            "mcp__workspace_server__execute_extremely_long_",
            "diagnostic_operation"
        );
        let mcp_args = concat!(
            r#"{"command":"check --verbose --strict --target "#,
            r#"all_workspace_crates_and_binaries"}"#
        );
        let subagent_args = concat!(
            r#"{"mission":"Audit every single layout row across narrow sidebar widths "#,
            r#"and verify zero horizontal overflow or status collision","policy":"read_only"}"#
        );

        for width in [260.0_f32, 320.0_f32, 760.0_f32] {
            let dir = tempfile::tempdir().expect("tempdir");
            let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
                dir.path().join("settings.json"),
            ));
            let session = AgentSessionLiveDto {
                session_id: sid.clone(),
                title: "Tool overflow regression".into(),
                created_at: Some(1),
                updated_at: Some(2),
                model_id: Some("test/model".into()),
                mode: AgentModeDto::Review,
                durable: true,
                active_request_id: Some(req.clone()),
                active_turn_id: Some(tid.clone()),
                state: Some(AgentStateDto {
                    request_id: req.clone(),
                    session_id: sid.clone(),
                    turn_id: tid.clone(),
                    state: skarn_protocol::AgentPhase::RunningTool,
                    tool_name: Some("run_command".into()),
                }),
                messages: vec![MessageDto {
                    message_id: MessageId::new("m_u_overflow").unwrap(),
                    session_id: sid.clone(),
                    role: MessageRole::User,
                    text: "Run diagnostic command".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                }],
                timeline: vec![
                    AgentTimelineEntryDto {
                        sequence: 1,
                        event: AgentTimelineEventDto::Message(ChatDeltaDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            message_id: mid_narr.clone(),
                            sequence: 1,
                            text: narration.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 2,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "cmd_long".into(),
                            tool_name: "run_command".into(),
                            args_json: long_cmd_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 3,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "cmd_multi".into(),
                            tool_name: "run_command".into(),
                            args_json: multi_cmd_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 4,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "mcp_long".into(),
                            tool_name: mcp_tool.into(),
                            args_json: mcp_args.into(),
                        }),
                    },
                    AgentTimelineEntryDto {
                        sequence: 5,
                        event: AgentTimelineEventDto::ToolCallStarted(ToolCallStartedDto {
                            request_id: req.clone(),
                            session_id: sid.clone(),
                            turn_id: tid.clone(),
                            call_id: "sub_long".into(),
                            tool_name: "spawn_subagent".into(),
                            args_json: subagent_args.into(),
                        }),
                    },
                ],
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
            };

            let bounds = gpui::Bounds {
                origin: gpui::point(px(0.0), px(0.0)),
                size: gpui::size(px(width), px(520.0)),
            };
            let sid_init = sid.clone();
            let window = cx
                .update(|cx| {
                    let _ = crate::theme::register_studio_fonts(cx);
                    cx.set_reduce_motion(true);
                    crate::ui::register_context_menu_keybindings(cx);
                    crate::ui::primitives::register_input_keybindings(cx);
                    cx.open_window(
                        gpui::WindowOptions {
                            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                            ..Default::default()
                        },
                        move |_, cx| {
                            let bridge =
                                cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                            bridge.update(cx, |b, cx| {
                                b.view_mode = TranscriptViewMode::Normal;
                                b.snapshot.sessions = vec![session];
                                b.active_session_id = Some(sid_init);
                                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                                cx.notify();
                            });
                            cx.new(|cx| TranscriptView::new(bridge, cx))
                        },
                    )
                })
                .await
                .expect("open live tool overflow window");

            let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
            vcx.run_until_parked();
            vcx.update(|window, cx| {
                window.refresh();
                let _ = window.draw(cx);
            });

            let trigger = vcx
                .debug_bounds("turn-work-trigger-t_overflow")
                .expect("working header trigger bounds");
            assert!(
                f32::from(trigger.left()) >= -0.5 && f32::from(trigger.right()) <= width + 0.5,
                "trigger@{width}: overflowed pane (trigger={trigger:?})"
            );
            assert!(
                f32::from(trigger.size.height) <= 30.0,
                "trigger@{width}: wrapped beyond single line (height={:?})",
                trigger.size.height
            );
            let active_lbl = vcx
                .debug_bounds("transcript-active-status-label")
                .expect("active status label bounds");
            assert!(
                f32::from(active_lbl.right()) <= f32::from(trigger.right()) + 0.5,
                "active_lbl@{width}: overflowed trigger (lbl={active_lbl:?}, trigger={trigger:?})"
            );

            for (cid, row_sel, hint_sel, status_sel) in [
                (
                    "cmd_long",
                    "transcript-tool-row-cmd_long",
                    "transcript-tool-row-hint-cmd_long",
                    "transcript-tool-row-status-cmd_long",
                ),
                (
                    "cmd_multi",
                    "transcript-tool-row-cmd_multi",
                    "transcript-tool-row-hint-cmd_multi",
                    "transcript-tool-row-status-cmd_multi",
                ),
                (
                    "mcp_long",
                    "transcript-tool-row-mcp_long",
                    "transcript-tool-row-hint-mcp_long",
                    "transcript-tool-row-status-mcp_long",
                ),
            ] {
                let row = vcx
                    .debug_bounds(row_sel)
                    .unwrap_or_else(|| panic!("tool row {cid} bounds@{width}"));
                let hint = vcx
                    .debug_bounds(hint_sel)
                    .unwrap_or_else(|| panic!("tool hint {cid} bounds@{width}"));
                let status = vcx
                    .debug_bounds(status_sel)
                    .unwrap_or_else(|| panic!("tool status {cid} bounds@{width}"));
                assert!(
                    f32::from(row.left()) >= -0.5 && f32::from(row.right()) <= width + 0.5,
                    "row {cid}@{width}: overflowed pane (row={row:?})"
                );
                assert!(
                    f32::from(row.size.height) <= 32.0,
                    "row {cid}@{width}: wrapped beyond single line (height={:?})",
                    row.size.height
                );
                assert!(
                    f32::from(status.size.width) > 0.0,
                    "status {cid}@{width}: collapsed to zero width"
                );
                assert!(
                    f32::from(status.right()) <= f32::from(row.right()) + 0.5,
                    "status {cid}@{width}: overflowed row (status={status:?}, row={row:?})"
                );
                assert!(
                    f32::from(hint.right()) <= f32::from(status.left()) + 0.5,
                    "hint {cid}@{width}: collided with status (hint={hint:?}, status={status:?})"
                );
            }

            let chip = vcx
                .debug_bounds("subagent-chip-sub_long")
                .expect("subagent chip bounds");
            assert!(
                f32::from(chip.left()) >= -0.5 && f32::from(chip.right()) <= width + 0.5,
                "subagent chip@{width}: overflowed pane (chip={chip:?})"
            );
        }
    }

    #[gpui::test]
    async fn pending_simple_prompt_hi_activates_thinking_animation_and_settles_to_zero_idle(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let rt = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_pending_hi").expect("sid");
        let req = skarn_protocol::RequestId::new("req_pending_hi").expect("req");
        let pending_session = AgentSessionLiveDto {
            session_id: sid.clone(),
            title: "hi".into(),
            created_at: None,
            updated_at: None,
            model_id: None,
            mode: skarn_protocol::AgentModeDto::Review,
            durable: true,
            active_request_id: Some(req),
            active_turn_id: None,
            state: None,
            messages: vec![MessageDto {
                message_id: MessageId::new("m_hi").expect("m_hi"),
                session_id: sid.clone(),
                role: MessageRole::User,
                text: "hi".into(),
                model_id: None,
                images: Vec::new(),
                context_mentions: Vec::new(),
            }],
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
        };

        // Immediately emits a streaming AssistantTurn placeholder before any delta/tool arrives.
        let items = crate::runtime_bridge::build_transcript_items(&pending_session);
        assert!(
            items.iter().any(|it| matches!(
                it,
                TranscriptItem::AssistantTurn {
                    is_streaming: true,
                    prose,
                    work: None,
                    ..
                } if prose.is_empty()
            )),
            "expected streaming AssistantTurn placeholder for pending 'hi' prompt, got {items:?}"
        );

        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_cell_clone = bridge_cell.clone();
        let sess_init = pending_session.clone();
        let sid_init = sid.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                cx.set_reduce_motion(false);
                let opts = gpui::WindowOptions {
                    window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                        gpui::point(px(0.0), px(0.0)),
                        gpui::size(px(820.0), px(600.0)),
                    ))),
                    ..Default::default()
                };
                cx.open_window(opts, move |_, cx| {
                    let bridge = cx.new(|cx| {
                        let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                        b.active_session_id = Some(sid_init);
                        b.snapshot.sessions = vec![sess_init];
                        b
                    });
                    *bridge_cell_clone.borrow_mut() = Some(bridge.clone());
                    cx.new(|cx| TranscriptView::new(bridge, cx))
                })
            })
            .await
            .expect("open window");
        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations) > 0,
            "pending 'hi' turn must activate thinking animation immediately"
        );

        // Once the turn settles with a reply, active_animations MUST drop strictly to 0.
        vcx.update(|window, cx| {
            bridge.update(cx, |b, cx| {
                let s = &mut b.snapshot.sessions[0];
                s.active_request_id = None;
                s.messages.push(MessageDto {
                    message_id: MessageId::new("m_hi_reply").expect("m_hi_reply"),
                    session_id: sid.clone(),
                    role: MessageRole::Assistant,
                    text: "Hello!".into(),
                    model_id: None,
                    images: Vec::new(),
                    context_mentions: Vec::new(),
                });
                b.transcript_epoch = b.transcript_epoch.wrapping_add(1);
                cx.notify();
            });
            window.refresh();
            let _ = window.draw(cx);
        });
        assert_eq!(
            bridge.read_with(&vcx, |b, _| b.frame_telemetry.snapshot().active_animations),
            0,
            "settled turn must return to 0 idle animations"
        );
    }

    #[test]
    fn file_resolve_cache_handles_spaces_percent_encoding_and_rejects_escapes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let outside = tempfile::tempdir().expect("outside tempdir");
        let pdf_dir = dir.path().join("01_sample_project").join("Draft Edition");
        std::fs::create_dir_all(&pdf_dir).expect("mkdir");
        let pdf_path = pdf_dir.join("Quarterly Report 2027 - Notes.pdf");
        std::fs::write(&pdf_path, b"%PDF-1.7\nhello").expect("write pdf");
        let outside_pdf = outside.path().join("secret.pdf");
        std::fs::write(&outside_pdf, b"%PDF-1.7\nsecret").expect("write outside");

        let mut cache = FileResolveCache::new();
        cache.sync_root(Some(dir.path().to_string_lossy().into_owned()), 1);

        let by_spaces = cache
            .resolve_with_meta("01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf")
            .expect("resolve spaced path");
        assert_eq!(
            by_spaces.0,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );
        assert_eq!(by_spaces.2, 14);

        let by_encoded = cache
            .resolve(
                "<01_sample_project/Draft%20Edition/Quarterly%20Report%202027%20-%20Notes.pdf>",
            )
            .expect("resolve percent-encoded path");
        assert_eq!(
            by_encoded,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );

        let abs_str = outside_pdf.to_string_lossy().into_owned();
        assert!(cache.resolve(&abs_str).is_none());
        assert!(cache.resolve("../secret.pdf").is_none());
    }

    #[test]
    fn recovered_failed_commands_stay_hidden_outside_collapsed_drawer() {
        let failed = ToolWorkItem {
            call_id: "c1".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"python update_addr.py\"}".into(),
            result_summary: Some("AssertionError".into()),
            is_err: true,
            policy_blocked: false,
            finished: true,
        };
        let denied = ToolWorkItem {
            call_id: "c2".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"rm -rf /\"}".into(),
            result_summary: Some("denied by policy".into()),
            is_err: false,
            policy_blocked: true,
            finished: true,
        };
        let canceled = ToolWorkItem {
            call_id: "c3".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"cargo test\"}".into(),
            result_summary: Some("cancelled".into()),
            is_err: true,
            policy_blocked: false,
            finished: false,
        };
        let running = ToolWorkItem {
            call_id: "c4".into(),
            tool_name: "codex.command".into(),
            args_summary: "{\"command\":\"python verify.py\"}".into(),
            result_summary: None,
            is_err: false,
            policy_blocked: false,
            finished: false,
        };
        let mut work = TurnWorkSummaryData::from_parts(
            "turn-recovered",
            String::new(),
            vec![failed.clone(), denied.clone(), canceled.clone()],
            4.2,
            false,
        )
        .expect("work summary");

        // After completion with 0 unresolved issues: failed/denied/canceled stay hidden; running shows.
        work.unresolved_issues = 0;
        work.recovered_issues = 2;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));
        assert!(should_show_tool_outside_collapsed_drawer(&running, &work));

        // After completion with unresolved issues: STILL hidden when collapsed.
        work.unresolved_issues = 2;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));

        // During active streaming: failed/denied/canceled STILL stay hidden outside collapsed drawer.
        work.unresolved_issues = 0;
        work.is_streaming = true;
        assert!(!should_show_tool_outside_collapsed_drawer(&failed, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&denied, &work));
        assert!(!should_show_tool_outside_collapsed_drawer(&canceled, &work));
        assert!(should_show_tool_outside_collapsed_drawer(&running, &work));

        // All three remain preserved inside timeline_steps so expanding the `>` drawer shows them.
        assert_eq!(work.timeline_steps.len(), 3);
    }

    #[gpui::test]
    async fn artifact_strip_deduplicates_canonical_paths_and_collapses_code_files_by_default(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let app_updates = dir.path().join("apps/skarn-gpui/src/updates.rs");
        let ai_updates = dir.path().join("crates/skarn-ai/src/updates.rs");
        std::fs::create_dir_all(app_updates.parent().unwrap()).expect("mkdir app");
        std::fs::create_dir_all(ai_updates.parent().unwrap()).expect("mkdir ai");
        std::fs::write(&app_updates, "// app updates\n").expect("write app");
        std::fs::write(&ai_updates, "// ai updates\n").expect("write ai");

        let ws_root = dir.path().to_string_lossy().into_owned();
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let sid = SessionId::new("sess_artifact_dedup").expect("sid");
        let ws_root_init = ws_root.clone();
        let prose = "Checked `apps/skarn-gpui/src/updates.rs`, `./apps/skarn-gpui/src/updates.rs`, `apps\\skarn-gpui\\src\\updates.rs:42`, and `crates/skarn-ai/src/updates.rs`.";
        let prose_owned = prose.to_string();
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.0), px(0.0)),
                            gpui::size(px(900.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                            b.bootstrap.workspace.root = Some(ws_root_init);
                            b.active_session_id = Some(sid.clone());
                            b.snapshot.sessions = vec![AgentSessionLiveDto {
                                session_id: sid.clone(),
                                title: "Dedup".into(),
                                created_at: Some(1),
                                updated_at: Some(2),
                                model_id: Some("test/model".into()),
                                mode: AgentModeDto::Review,
                                durable: true,
                                active_request_id: None,
                                active_turn_id: None,
                                state: None,
                                messages: vec![MessageDto {
                                    message_id: MessageId::new("m_dedup").expect("m_dedup"),
                                    session_id: sid,
                                    role: MessageRole::Assistant,
                                    text: prose_owned,
                                    model_id: None,
                                    images: Vec::new(),
                                    context_mentions: Vec::new(),
                                }],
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
                            }];
                            b
                        });
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let (_, files) = root.update(&mut vcx, |view, _| {
            view.file_resolve_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_root(Some(ws_root.clone()), 1);
            view.collect_referenced_artifacts(prose, None)
        });
        assert_eq!(
            files.len(),
            2,
            "variants of apps/skarn-gpui/src/updates.rs must collapse to 1 entry alongside crates/skarn-ai/src/updates.rs"
        );
        let titles = disambiguated_artifact_titles(&files);
        assert_eq!(titles[0], "apps/skarn-gpui/src/updates.rs");
        assert_eq!(titles[1], "crates/skarn-ai/src/updates.rs");
        assert!(should_collapse_artifact_files_by_default(&files));
        assert_eq!(
            canonical_artifact_key("./apps\\skarn-gpui/src/updates.rs:12"),
            canonical_artifact_key("apps/skarn-gpui/src/updates.rs")
        );

        // Verify default rendered state is collapsed (toggle visible, individual file rows hidden).
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(vcx.debug_bounds("transcript-artifacts-toggle").is_some());
        assert!(
            vcx.debug_bounds("transcript-artifact-file").is_none(),
            "referenced code files must be collapsed by default"
        );
    }

    #[gpui::test]
    async fn artifact_strip_collects_and_renders_pdfs_and_images_without_blocking(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let pdf_dir = dir.path().join("01_sample_project").join("Draft Edition");
        std::fs::create_dir_all(&pdf_dir).expect("mkdir");
        std::fs::write(
            pdf_dir.join("Quarterly Report 2027 - Notes.pdf"),
            b"%PDF-1.7\ncontent",
        )
        .expect("write pdf");
        let img = image::RgbaImage::from_pixel(10, 6, image::Rgba([40, 140, 220, 255]));
        img.save(dir.path().join("preview.png")).expect("save png");

        let ws_root = dir.path().to_string_lossy().into_owned();
        let settings_path = dir.path().join("settings.json");
        let rt = Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            settings_path,
        ));
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let sid = SessionId::new("sess_artifact_strip").expect("sid");
        let ws_root_init = ws_root.clone();
        let window = cx
            .update(|cx| {
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds::new(
                            gpui::point(px(0.0), px(0.0)),
                            gpui::size(px(900.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| {
                            let mut b = RuntimeBridge::with_runtime(rt, false, cx);
                            b.bootstrap.workspace.root = Some(ws_root_init);
                            b.active_session_id = Some(sid.clone());
                            b.snapshot.sessions = vec![AgentSessionLiveDto {
                                session_id: sid.clone(),
                                title: "Outputs".into(),
                                created_at: Some(1),
                                updated_at: Some(2),
                                model_id: Some("test/model".into()),
                                mode: AgentModeDto::Review,
                                durable: true,
                                active_request_id: None,
                                active_turn_id: None,
                                state: None,
                                messages: vec![MessageDto {
                                    message_id: MessageId::new("m_out").expect("m_out"),
                                    session_id: sid,
                                    role: MessageRole::Assistant,
                                    text: "Updated [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>) and ![Preview](preview.png).".into(),
                                    model_id: None,
                                    images: Vec::new(),
                                    context_mentions: Vec::new(),
                                }],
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
                            }];
                            b
                        });
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| TranscriptView::new(bridge, cx))
                    },
                )
            })
            .await
            .expect("open window");

        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let root = window.root(&mut vcx).expect("root");
        let (images, files) = root.update(&mut vcx, |view, _| {
            view.file_resolve_cache
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .sync_root(Some(ws_root.clone()), 1);
            view.collect_referenced_artifacts(
                "Updated [Quarterly Report 2027 – Notes](<01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf>) and ![Preview](preview.png).",
                None,
            )
        });
        assert_eq!(images.len(), 1);
        assert_eq!(images[0].0, "preview.png");
        assert_eq!(files.len(), 1);
        assert_eq!(
            files[0].0,
            "01_sample_project/Draft Edition/Quarterly Report 2027 - Notes.pdf"
        );
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        assert!(bridge_cell.borrow().is_some());
    }
}
