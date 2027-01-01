#[cfg(test)]
mod cases {
    use std::sync::Arc;
    use std::time::Duration;

    use tokio::sync::mpsc;

    use crate::agent::{AgentDecision, ApprovalCard, TurnDecision};

    use super::super::*;

    fn request(parent: &str, child: &str) -> SpawnRequest {
        SpawnRequest::new(parent, child, SubagentPolicy::ReadOnly, "review")
    }

    #[tokio::test]
    async fn cancellation_is_turn_scoped_and_wait_ignores_old_children() {
        let runtime = SubagentRuntime::new();
        runtime.begin_turn("session");
        runtime
            .register(request("session", "cancelled-child"))
            .unwrap();
        runtime.cancel_parent("session");
        runtime.begin_turn("session");
        assert!(!runtime.is_parent_cancelled("session"));
        assert!(!runtime.complete("cancelled-child", ChildOutcome::success("late")));
        runtime.register(request("session", "new-child")).unwrap();
        assert!(runtime.complete("new-child", ChildOutcome::success("current")));
        let WaitOutcome::Completed { results } =
            runtime.wait("session", None, Duration::ZERO).await.unwrap()
        else {
            panic!("current turn has finished");
        };
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].child_id, "new-child");
        runtime.begin_turn("session");
        runtime
            .register(request("session", "previous-running"))
            .unwrap();
        runtime.begin_turn("session");
        assert!(
            matches!(runtime.wait("session", None, Duration::ZERO).await,
            Ok(WaitOutcome::Completed { results }) if results.is_empty())
        );
    }

    #[tokio::test]
    async fn cancelling_a_parent_drops_background_work() {
        struct DropFlag(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for DropFlag {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let runtime = SubagentRuntime::new();
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let probe = DropFlag(dropped.clone());
        runtime
            .spawn_background(request("session", "pending"), async move {
                let _probe = probe;
                std::future::pending().await
            })
            .unwrap();
        tokio::task::yield_now().await;
        runtime.cancel_parent("session");
        tokio::task::yield_now().await;
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
    }

    #[tokio::test]
    async fn background_child_completes_after_the_parent_turn_ends() {
        let runtime = SubagentRuntime::new();
        let mut events = runtime.subscribe();
        let handle = runtime
            .spawn_background(request("parent-1", "child-1"), async {
                tokio::time::sleep(Duration::from_millis(20)).await;
                ChildOutcome::success("the review is done")
                    .with_artifacts(vec![ArtifactRef::new("diff", "src/lib.rs")])
            })
            .expect("spawn");

        // Drop every parent-scope value: only the runtime holds the work.
        drop(handle);

        let event = tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .expect("completion arrives")
            .expect("event");
        let completion = match event {
            SubagentEvent::Completed(completion) => completion,
            other => panic!("expected a completion, got {other:?}"),
        };
        assert_eq!(completion.child_id, "child-1");
        assert_eq!(completion.parent_session, "parent-1");
        assert_eq!(completion.policy, SubagentPolicy::ReadOnly);
        assert!(completion.ok);
        assert_eq!(completion.final_message, "the review is done");
        assert_eq!(completion.artifacts[0].path, "src/lib.rs");
    }

    #[tokio::test]
    async fn exactly_one_event_per_child_even_when_completed_twice() {
        let runtime = SubagentRuntime::new();
        let mut events = runtime.subscribe();
        runtime.register(request("parent-1", "child-1")).unwrap();

        assert!(runtime.complete("child-1", ChildOutcome::success("done")));
        assert!(!runtime.complete("child-1", ChildOutcome::success("done again")));
        assert_eq!(
            runtime.complete_detailed("child-1", ChildOutcome::success("third")),
            CompletionDisposition::Duplicate
        );

        let event = events.recv().await.expect("one event");
        let completion = match event {
            SubagentEvent::Completed(completion) => completion,
            other => panic!("expected a completion, got {other:?}"),
        };
        assert_eq!(completion.final_message, "done");
        assert!(
            tokio::time::timeout(Duration::from_millis(30), events.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn failed_child_is_not_reported_as_success() {
        let runtime = SubagentRuntime::new();
        let mut events = runtime.subscribe();
        runtime.register(request("parent-1", "child-1")).unwrap();
        assert!(runtime.fail("child-1", "gateway said no"));

        let completion = match events.recv().await.unwrap() {
            SubagentEvent::Completed(completion) => completion,
            other => panic!("expected a completion, got {other:?}"),
        };
        assert!(!completion.ok);
        assert_eq!(completion.error.as_deref(), Some("gateway said no"));
        assert_eq!(completion.final_message, "");
    }

    #[tokio::test]
    async fn wait_returns_immediately_when_results_exist() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("parent-1", "child-1")).unwrap();
        runtime.complete("child-1", ChildOutcome::success("ready"));

        let started = std::time::Instant::now();
        let outcome = runtime
            .wait(
                "parent-1",
                Some(vec!["child-1".into()]),
                Duration::from_secs(1),
            )
            .await
            .unwrap();
        assert!(started.elapsed() < Duration::from_millis(100));
        match outcome {
            WaitOutcome::Completed { results } => {
                assert_eq!(results.len(), 1);
                assert_eq!(results[0].final_message, "ready");
            }
            other => panic!("expected completion, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn wait_times_out_truthfully_and_does_not_spin() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("parent-1", "child-1")).unwrap();
        let outcome = runtime
            .wait(
                "parent-1",
                Some(vec!["child-1".into()]),
                Duration::from_millis(30),
            )
            .await
            .unwrap();
        match outcome {
            WaitOutcome::Timeout { pending, waited_ms } => {
                assert_eq!(pending, vec!["child-1".to_owned()]);
                assert!(waited_ms >= 20, "truthful bound, got {waited_ms}ms");
            }
            other => panic!("expected timeout, got {other:?}"),
        }
        // The child can still finish afterwards.
        runtime.complete("child-1", ChildOutcome::success("late but alive"));
        assert_eq!(
            runtime.result("child-1").unwrap().final_message,
            "late but alive"
        );
    }

    #[tokio::test]
    async fn wait_rejects_unknown_ids_before_waiting() {
        let runtime = SubagentRuntime::new();
        let error = runtime
            .wait(
                "parent-1",
                Some(vec!["ghost".into()]),
                Duration::from_secs(5),
            )
            .await
            .unwrap_err();
        assert!(matches!(error, WaitError::UnknownIds(ids) if ids.contains("ghost")));
    }

    #[tokio::test]
    async fn wait_respects_turn_cancellation() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("parent-1", "child-1")).unwrap();
        let cancel = CancelToken::new();
        let waiter = {
            let runtime = runtime.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move {
                runtime
                    .wait_with_cancel(
                        "parent-1",
                        Some(vec!["child-1".into()]),
                        Duration::from_secs(30),
                        Some(&cancel),
                    )
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        cancel.cancel();
        let result = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("wait wakes")
            .expect("join");
        assert_eq!(result.unwrap_err(), WaitError::Cancelled);
    }

    #[tokio::test]
    async fn cancel_parent_discards_late_results_and_wakes_wait() {
        let runtime = SubagentRuntime::new();
        let mut events = runtime.subscribe();
        runtime.register(request("parent-1", "child-1")).unwrap();

        let waiter = {
            let runtime = runtime.clone();
            tokio::spawn(async move {
                runtime
                    .wait("parent-1", None, Duration::from_secs(30))
                    .await
            })
        };
        tokio::time::sleep(Duration::from_millis(10)).await;
        assert_eq!(runtime.cancel_parent("parent-1"), 1);

        let result = tokio::time::timeout(Duration::from_secs(1), waiter)
            .await
            .expect("wait wakes")
            .expect("join");
        assert_eq!(result.unwrap_err(), WaitError::Cancelled);

        assert_eq!(
            runtime.complete_detailed("child-1", ChildOutcome::success("too late")),
            CompletionDisposition::Discarded
        );
        assert!(runtime.result("child-1").is_none());
        let cancelled = match events.recv().await.expect("cancellation event") {
            SubagentEvent::Cancelled {
                child_id,
                parent_session,
            } => (child_id, parent_session),
            other => panic!("expected a cancellation, got {other:?}"),
        };
        assert_eq!(cancelled.0, "child-1");
        assert_eq!(cancelled.1, "parent-1");
        assert!(
            tokio::time::timeout(Duration::from_millis(30), events.recv())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn cancelling_one_child_leaves_siblings_running() {
        let runtime = SubagentRuntime::new();
        let mut events = runtime.subscribe();
        runtime.register(request("parent-1", "child-1")).unwrap();
        runtime.register(request("parent-1", "child-2")).unwrap();

        assert!(runtime.cancel_child("child-1"));
        assert!(
            !runtime.cancel_child("child-1"),
            "cancellation is exactly once"
        );
        assert_eq!(
            runtime.complete_detailed("child-1", ChildOutcome::success("late")),
            CompletionDisposition::Discarded
        );
        assert!(runtime.complete("child-2", ChildOutcome::success("sibling won")));

        let cancelled = match events.recv().await.unwrap() {
            SubagentEvent::Cancelled {
                child_id,
                parent_session,
            } => (child_id, parent_session),
            other => panic!("expected a cancellation, got {other:?}"),
        };
        assert_eq!(cancelled, ("child-1".into(), "parent-1".into()));
        let completion = match events.recv().await.unwrap() {
            SubagentEvent::Completed(completion) => completion,
            other => panic!("expected a completion, got {other:?}"),
        };
        assert_eq!(completion.child_id, "child-2");
        assert!(completion.ok);
        // Cancellation is one lifecycle event, never repeated by the late result.
        assert!(events.try_recv().is_err());
    }

    #[tokio::test]
    async fn wait_tool_returns_structured_json_and_model_visible_errors() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("parent-1", "child-1")).unwrap();
        runtime.complete("child-1", ChildOutcome::failed("boom"));

        let ok = wait_tool_result(
            &runtime,
            "parent-1",
            "call-1",
            r#"{"child_ids":["child-1"],"timeout_secs":1}"#,
        )
        .await;
        assert!(ok.ok);
        let body: serde_json::Value = serde_json::from_str(&ok.content).unwrap();
        assert_eq!(body["status"], "completed");
        assert_eq!(body["children"][0]["ok"], false);
        assert_eq!(body["children"][0]["error"], "boom");

        let timeout = wait_tool_result(&runtime, "parent-1", "call-2", r#"{"timeout_ms":5}"#).await;
        assert!(timeout.ok);
        let body: serde_json::Value = serde_json::from_str(&timeout.content).unwrap();
        assert!(body["status"] == "completed" || body["status"] == "timeout");

        let unknown =
            wait_tool_result(&runtime, "parent-1", "call-3", r#"{"child_ids":["ghost"]}"#).await;
        assert!(!unknown.ok);
        assert!(unknown.content.contains("unknown subagent id"));
    }

    #[test]
    fn child_card_is_answered_exactly_once() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        let approval_id = uuid::Uuid::new_v4();
        let (tx, mut rx) = mpsc::unbounded_channel::<TurnDecision>();
        runtime.register_decision("child-1", approval_id, tx);
        runtime.emit_child_card(SubagentCard {
            child_id: "child-1".into(),
            parent_session: "session".into(),
            approval_id,
            card: ApprovalCard::Command {
                command: "cargo test".into(),
            },
        });
        assert!(runtime
            .decide(approval_id, (approval_id, AgentDecision::Approve))
            .is_ok());
        let (id, decision) = rx.try_recv().expect("decision forwarded");
        assert_eq!(id, approval_id);
        assert_eq!(decision, AgentDecision::Approve);
        // A stale or duplicate answer can never reach the child twice.
        assert_eq!(
            runtime.decide(approval_id, (approval_id, AgentDecision::Approve)),
            Err(SubagentControlError::StaleApproval)
        );
        runtime.forget_child_cards("child-1");
    }

    #[test]
    fn steering_requires_a_registered_running_child() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        assert_eq!(
            runtime.send_message("child-1", "look closer"),
            Err(SubagentControlError::NotRunning("child-1".into()))
        );
        let (tx, mut rx) = mpsc::unbounded_channel::<String>();
        runtime.register_steering("child-1", tx);
        runtime.send_message("child-1", "look closer").unwrap();
        assert_eq!(rx.try_recv().unwrap(), "look closer");
        runtime.forget_steering("child-1");
        assert_eq!(
            runtime.send_message("ghost", "hi"),
            Err(SubagentControlError::Unknown("ghost".into()))
        );
    }

    #[test]
    fn full_event_sink_cancels_child_and_invalidates_approval() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        let (sink, _receiver) = mpsc::channel(1);
        runtime.set_event_sink(sink);
        runtime.emit_activity(SubagentActivity::new(
            "child-1",
            "session",
            SubagentActivityKind::Delta {
                message_id: "message".into(),
                sequence: 1,
                text: "first".into(),
            },
        ));
        let id = uuid::Uuid::new_v4();
        let (decisions, _rx) = mpsc::unbounded_channel();
        runtime.register_decision("child-1", id, decisions);
        runtime.emit_child_card(SubagentCard {
            child_id: "child-1".into(),
            parent_session: "session".into(),
            approval_id: id,
            card: ApprovalCard::Command {
                command: "danger".into(),
            },
        });
        assert_eq!(runtime.child_state("child-1"), Some(ChildState::Cancelled));
        assert_eq!(
            runtime.decide(id, (id, AgentDecision::Approve)),
            Err(SubagentControlError::StaleApproval)
        );
        assert!(
            matches!(runtime.take_sink_terminal(), Some(SubagentEvent::Cancelled { child_id, .. }) if child_id == "child-1")
        );
        assert!(runtime.take_sink_terminal().is_none());
    }

    #[test]
    fn full_event_sink_retains_completion_until_relay_takes_it() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        let (sink, _receiver) = mpsc::channel(1);
        runtime.set_event_sink(sink);
        runtime.emit_activity(SubagentActivity::new(
            "child-1",
            "session",
            SubagentActivityKind::Delta {
                message_id: "message".into(),
                sequence: 1,
                text: "first".into(),
            },
        ));
        assert!(runtime.complete("child-1", ChildOutcome::success("done")));
        assert!(
            matches!(runtime.take_sink_terminal(), Some(SubagentEvent::Completed(completion)) if completion.final_message == "done")
        );
        assert!(runtime.take_sink_terminal().is_none());
    }

    #[test]
    fn terminal_events_reserve_delivery_when_the_sink_is_full() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        runtime.register(request("session", "child-2")).unwrap();
        let (sink, mut receiver) = mpsc::channel(1);
        runtime.set_event_sink(sink);
        // Fill the bounded sink: no capacity is left for anything else.
        runtime.emit_activity(SubagentActivity::new(
            "child-1",
            "session",
            SubagentActivityKind::Delta {
                message_id: "message".into(),
                sequence: 1,
                text: "first".into(),
            },
        ));
        assert!(runtime.complete("child-1", ChildOutcome::success("done")));
        assert!(runtime.complete("child-2", ChildOutcome::success("also")));
        let terminals: Vec<SubagentEvent> =
            std::iter::from_fn(|| runtime.take_sink_terminal()).collect();
        assert_eq!(terminals.len(), 2, "one reserved terminal per child");
        assert!(terminals.iter().any(|event| matches!(
            event,
            SubagentEvent::Completed(completion)
                if completion.child_id == "child-1" && completion.final_message == "done"
        )));
        assert!(terminals.iter().any(|event| matches!(
            event,
            SubagentEvent::Completed(completion) if completion.child_id == "child-2"
        )));
        // The reserved terminal never displaced or duplicated queued activity.
        assert!(matches!(
            receiver.try_recv().unwrap(),
            SubagentEvent::Activity(activity) if activity.child_id == "child-1"
        ));
        assert!(receiver.try_recv().is_err());
        assert!(runtime.take_sink_terminal().is_none());
    }

    #[test]
    fn cancellation_is_delivered_while_the_sink_stays_full() {
        let runtime = SubagentRuntime::new();
        runtime.register(request("session", "child-1")).unwrap();
        let (sink, mut receiver) = mpsc::channel(1);
        runtime.set_event_sink(sink);
        runtime.emit_activity(SubagentActivity::new(
            "child-1",
            "session",
            SubagentActivityKind::Delta {
                message_id: "message".into(),
                sequence: 1,
                text: "first".into(),
            },
        ));
        // The card overflows the sink, so the child is cancelled. Its terminal
        // must still reach the relay even though the sink remains full.
        runtime.emit_child_card(SubagentCard {
            child_id: "child-1".into(),
            parent_session: "session".into(),
            approval_id: uuid::Uuid::new_v4(),
            card: ApprovalCard::Command {
                command: "danger".into(),
            },
        });
        assert_eq!(runtime.child_state("child-1"), Some(ChildState::Cancelled));
        assert!(matches!(
            runtime.take_sink_terminal(),
            Some(SubagentEvent::Cancelled { child_id, .. }) if child_id == "child-1"
        ));
        assert!(receiver.try_recv().is_ok(), "queued activity is untouched");
        assert!(runtime.take_sink_terminal().is_none());
    }

    #[test]
    fn event_sink_receives_cards_without_a_broadcast_subscriber() {
        let runtime = SubagentRuntime::new();
        let (tx, mut rx) = mpsc::channel::<SubagentEvent>(32);
        runtime.set_event_sink(tx);
        runtime.emit_child_card(SubagentCard {
            child_id: "child-1".into(),
            parent_session: "session".into(),
            approval_id: uuid::Uuid::new_v4(),
            card: ApprovalCard::Plan {
                summary: None,
                steps: vec!["Inspect".into()],
            },
        });
        assert!(matches!(
            rx.try_recv().unwrap(),
            SubagentEvent::ApprovalNeeded(card) if card.child_id == "child-1"
        ));
    }
}
