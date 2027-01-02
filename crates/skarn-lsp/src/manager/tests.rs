#[cfg(test)]
mod cases {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    use lsp_types::{HoverContents, MarkedString};
    use serde_json::json;
    use skarn_core::Position;
    use tokio::runtime::Handle;
    use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};

    use super::super::convert::{shape_hover, to_lsp_severity};
    use super::super::restart::backoff_delay;
    use super::super::{
        spawn_manager, Launcher, LspEffect, LspEvent, LspManagerConfig, LspSeverity, MAX_RESTARTS,
        MAX_RESTART_DELAY, STABLE_AFTER,
    };
    use crate::client::{ServerStatus, REQUEST_TIMEOUT};
    use crate::fake::{launch_fake, FakeHandle};
    use crate::manager::LspEffect::{
        Change, Close, Completion, Definition, Hover, Open, Restart, Save,
    };
    use crate::registry::{LanguageId, LspRegistry, ServerSpec};
    use crate::uri::path_to_uri;
    use crate::LspServerPaths;

    /// A launcher that hands every session an in-memory fake and collects
    /// the control handles so the test can inspect / kill them.
    fn fake_launcher() -> (Launcher, Arc<Mutex<Vec<FakeHandle>>>) {
        let handles = Arc::new(Mutex::new(Vec::new()));
        let collected = handles.clone();
        let launcher: Launcher = Arc::new(move |_spec| {
            let (launched, handle) = launch_fake();
            collected.lock().expect("handles lock").push(handle);
            Ok(launched)
        });
        (launcher, handles)
    }

    /// A manager over fakes, with a short debounce for timing tests.
    /// Returns the effect sender, the event stream, and the fake handles.
    async fn manager_harness(
        debounce: Duration,
        with_server: bool,
    ) -> (
        UnboundedSender<LspEffect>,
        UnboundedReceiver<LspEvent>,
        Arc<Mutex<Vec<FakeHandle>>>,
    ) {
        // Long backoff: a test that drives restarts by hand never races the
        // automatic timer.
        manager_harness_with(
            debounce,
            with_server,
            Duration::from_secs(60),
            MAX_RESTARTS,
            STABLE_AFTER,
        )
        .await
    }

    /// [`manager_harness`] with the restart tunables overridden.
    async fn manager_harness_with(
        debounce: Duration,
        with_server: bool,
        restart_base: Duration,
        max_restarts: u32,
        stable_after: Duration,
    ) -> (
        UnboundedSender<LspEffect>,
        UnboundedReceiver<LspEvent>,
        Arc<Mutex<Vec<FakeHandle>>>,
    ) {
        let mut registry = LspRegistry::new(LspServerPaths::default()).with_search_dirs(vec![]);
        if with_server {
            registry.register(
                LanguageId::Rust,
                ServerSpec {
                    name: "fake-server".into(),
                    program: "unused".into(),
                    args: vec![],
                },
            );
        }
        let (launcher, handles) = fake_launcher();
        let config = LspManagerConfig {
            registry,
            root: None,
            debounce,
            request_timeout: REQUEST_TIMEOUT,
            restart_base,
            max_restarts,
            stable_after,
            launcher,
        };
        let (effect_tx, effect_rx) = unbounded_channel();
        let (event_tx, event_rx) = unbounded_channel();
        spawn_manager(
            &Handle::current(),
            Arc::new(|| {}),
            effect_rx,
            event_tx,
            config,
        );
        (effect_tx, event_rx, handles)
    }

    async fn next_event(events: &mut UnboundedReceiver<LspEvent>) -> LspEvent {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("timed out waiting for an Lsp event")
            .expect("event channel open")
    }

    /// Drain until an event matches (ignoring interleaved status/progress).
    async fn event_until(
        events: &mut UnboundedReceiver<LspEvent>,
        matches: impl Fn(&LspEvent) -> bool,
    ) -> LspEvent {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let event = events.recv().await.expect("event channel open");
                if matches(&event) {
                    return event;
                }
            }
        })
        .await
        .expect("timed out waiting for a matching event")
    }

    /// Drain until the server reports Ready.
    async fn await_ready(events: &mut UnboundedReceiver<LspEvent>) {
        let _ = event_until(events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
    }

    /// An absolute sample path (uri round-trips need a real absolute path —
    /// a relative path makes a file:// uri that can't convert back).
    fn sample_path() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from("C:\\repo\\src\\a.rs")
        } else {
            PathBuf::from("/repo/src/a.rs")
        }
    }

    #[tokio::test]
    async fn open_spawns_the_session_and_sends_did_open() {
        let (effect_tx, mut events, handles) =
            manager_harness(Duration::from_millis(50), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn main() {}".into(),
        });

        // Status flows through: Starting then Ready.
        match next_event(&mut events).await {
            LspEvent::ServerStatus {
                server: LanguageId::Rust,
                status: ServerStatus::Starting,
            } => {}
            other => panic!("expected Starting, got {other:?}"),
        }
        match next_event(&mut events).await {
            LspEvent::ServerStatus {
                server: LanguageId::Rust,
                status: ServerStatus::Ready,
            } => {}
            other => panic!("expected Ready, got {other:?}"),
        }

        let fake = handles.lock().expect("handles lock")[0].clone();
        // initialize → initialized → didOpen, in that order.
        let initialize = fake.next_seen().await;
        assert_eq!(initialize["method"], "initialize");
        let _ = fake.next_seen().await; // initialized
        let did_open = fake.next_seen().await;
        assert_eq!(did_open["method"], "textDocument/didOpen");
        assert_eq!(did_open["params"]["textDocument"]["languageId"], "rust");
        assert_eq!(did_open["params"]["textDocument"]["text"], "fn main() {}");
        assert_eq!(did_open["params"]["textDocument"]["version"], 0);
        // The uri is a file:// uri for the path.
        assert!(did_open["params"]["textDocument"]["uri"]
            .as_str()
            .unwrap()
            .ends_with("a.rs"));
    }

    #[tokio::test]
    async fn did_change_is_debounced_and_coalesced() {
        // 80 ms debounce: fast enough for the test, slow enough to prove
        // the hold-off.
        let (effect_tx, mut events, handles) =
            manager_harness(Duration::from_millis(300), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a()".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized
        let _ = fake.next_seen().await; // didOpen

        // Three rapid changes: only the last revision may be sent, and only
        // after the debounce window.
        for text in ["fn a() {", "fn a() {}", "fn a() {} // done"] {
            let _ = effect_tx.send(Change {
                path: path.clone(),
                text: text.into(),
            });
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert!(
            fake.try_next_seen().is_none(),
            "didChange must not be sent inside the debounce window"
        );

        let did_change = fake.next_seen().await;
        assert_eq!(did_change["method"], "textDocument/didChange");
        assert_eq!(
            did_change["params"]["contentChanges"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            did_change["params"]["contentChanges"][0]["text"],
            "fn a() {} // done"
        );
        // Full-document sync: no range on the change, and the version bumped.
        assert!(did_change["params"]["contentChanges"][0]["range"].is_null());
        assert_eq!(did_change["params"]["textDocument"]["version"], 1);
    }

    #[tokio::test]
    async fn position_requests_flush_pending_changes_first() {
        // Long debounce: only the request path can make the didChange appear
        // before the hover, so the ordering proves the flush.
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a()".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized
        let _ = fake.next_seen().await; // didOpen

        // The fake ignores the hover (no canned response queued — the
        // request stays pending), so only the notifications/requests it sees
        // matter here.
        let _ = effect_tx.send(Change {
            path: path.clone(),
            text: "🦀fn a()".into(),
        });
        let _ = effect_tx.send(Hover {
            path: path.clone(),
            position: Position::new(0, 2),
        });

        let first = fake.next_seen().await;
        assert_eq!(
            first["method"], "textDocument/didChange",
            "the pending didChange must land before the request: {first}"
        );
        assert_eq!(first["params"]["contentChanges"][0]["text"], "🦀fn a()");
        assert_eq!(first["params"]["textDocument"]["version"], 1);

        let request = fake.next_seen().await;
        assert_eq!(request["method"], "textDocument/hover");
        // Converted against the *new* text: the crab shifts code-point col 2
        // to UTF-16 character 3 (the stale text would give 2).
        assert_eq!(request["params"]["position"]["character"], 3);
    }

    #[tokio::test]
    async fn save_flushes_pending_changes_then_sends_did_save() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a()".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        // initialize → initialized → didOpen precede everything else.
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;

        // An unsent change followed immediately by a save: the save must
        // flush it first (the server analyzes the saved revision).
        let _ = effect_tx.send(Change {
            path: path.clone(),
            text: "fn a() {}".into(),
        });
        let _ = effect_tx.send(Save { path: path.clone() });

        let mut methods = Vec::new();
        for _ in 0..2 {
            let message = fake.next_seen().await;
            methods.push(message["method"].as_str().expect("method").to_owned());
            if message["method"] == "textDocument/didChange" {
                assert_eq!(message["params"]["contentChanges"][0]["text"], "fn a() {}");
                assert_eq!(message["params"]["textDocument"]["version"], 1);
            }
            if message["method"] == "textDocument/didSave" {
                assert_eq!(message["params"]["text"], "fn a() {}");
            }
        }
        assert_eq!(
            methods,
            vec![
                "textDocument/didChange".to_owned(),
                "textDocument/didSave".to_owned()
            ]
        );
    }

    #[tokio::test]
    async fn hover_round_trips_with_utf16_positions() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        // 🦀 is 1 code point but 2 UTF-16 units: the position just after it
        // (code-point col 9) is UTF-16 character 10.
        let text = "fn a(x: 🦀) {}";
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: text.into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized
        let _ = fake.next_seen().await; // didOpen

        // The fake answers the hover request with a canned result.
        fake.respond(json!({
            "contents": { "kind": "markdown", "value": "```rust\nfn a(x: Crab)\n```" }
        }));
        let _ = effect_tx.send(Hover {
            path: path.clone(),
            position: Position::new(0, 9),
        });

        // The request the fake saw carries the UTF-16 position.
        let request = fake.next_seen().await;
        assert_eq!(request["method"], "textDocument/hover");
        assert_eq!(request["params"]["position"]["line"], 0);
        assert_eq!(request["params"]["position"]["character"], 10);

        match event_until(&mut events, |event| matches!(event, LspEvent::Hover { .. })).await {
            LspEvent::Hover {
                path: hover_path,
                position,
                content,
            } => {
                assert_eq!(hover_path, path);
                assert_eq!(position, Position::new(0, 9)); // echoed back
                assert_eq!(content.as_deref(), Some("```rust\nfn a(x: Crab)\n```"));
            }
            other => panic!("expected Hover, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn definition_and_completion_events_carry_plain_data() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "let x = foo();".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;

        // Definition into another file (LocationLink shape).
        let foo_path = if cfg!(windows) {
            PathBuf::from("C:\\repo\\src\\foo.rs")
        } else {
            PathBuf::from("/repo/src/foo.rs")
        };
        fake.respond(json!([{
            "originSelectionRange": { "start": { "line": 0, "character": 8 }, "end": { "line": 0, "character": 11 } },
            "targetUri": path_to_uri(&foo_path),
            "targetRange": { "start": { "line": 4, "character": 0 }, "end": { "line": 6, "character": 1 } },
            "targetSelectionRange": { "start": { "line": 4, "character": 3 }, "end": { "line": 4, "character": 6 } }
        }]));
        let _ = effect_tx.send(Definition {
            path: path.clone(),
            position: Position::new(0, 9),
        });
        let _ = fake.next_seen().await; // the request
        match event_until(&mut events, |event| {
            matches!(event, LspEvent::Definition { .. })
        })
        .await
        {
            LspEvent::Definition { locations, .. } => {
                assert_eq!(locations.len(), 1);
                assert!(locations[0].path.ends_with("foo.rs"));
                assert_eq!(locations[0].range.start.line, 4);
                assert_eq!(locations[0].range.end.line, 6);
            }
            other => panic!("expected Definition, got {other:?}"),
        }

        // Completion (CompletionList shape).
        fake.respond(json!({
            "isIncomplete": false,
            "items": [
                { "label": "new()", "kind": 3, "detail": "fn() -> Vec<T>" },
                { "label": "with_capacity(capacity: usize)", "kind": 3 }
            ]
        }));
        let _ = effect_tx.send(Completion {
            path: path.clone(),
            position: Position::new(0, 14),
        });
        let _ = fake.next_seen().await; // the request
        match event_until(&mut events, |event| {
            matches!(event, LspEvent::Completions { .. })
        })
        .await
        {
            LspEvent::Completions { items, .. } => {
                assert_eq!(items.len(), 2);
                assert_eq!(items[0].label, "new()");
                assert_eq!(items[0].kind, Some(3));
                assert_eq!(items[0].detail.as_deref(), Some("fn() -> Vec<T>"));
                assert_eq!(items[1].detail, None);
            }
            other => panic!("expected Completions, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn diagnostics_are_translated_to_paths_and_plain_types() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn x(".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();

        // The server publishes diagnostics keyed by uri; the event must be
        // keyed by path.
        let uri = path_to_uri(&path);
        fake.notify(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": uri,
                "diagnostics": [
                    {
                        "range": { "start": { "line": 0, "character": 4 }, "end": { "line": 0, "character": 5 } },
                        "severity": 1,
                        "source": "rustc",
                        "message": "unclosed delimiter"
                    },
                    {
                        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 0, "character": 2 } },
                        "message": "no severity given"
                    }
                ]
            }
        }));
        match event_until(&mut events, |event| {
            matches!(event, LspEvent::Diagnostics { .. })
        })
        .await
        {
            LspEvent::Diagnostics {
                path: diag_path,
                diagnostics,
            } => {
                assert_eq!(diag_path, path);
                assert_eq!(diagnostics.len(), 2);
                assert_eq!(diagnostics[0].severity, LspSeverity::Error);
                assert_eq!(diagnostics[0].source.as_deref(), Some("rustc"));
                assert_eq!(diagnostics[0].message, "unclosed delimiter");
                assert_eq!(diagnostics[0].range.start.line, 0);
                assert_eq!(diagnostics[0].range.start.character, 4);
                // Omitted severity reads as Information.
                assert_eq!(diagnostics[1].severity, LspSeverity::Information);
            }
            other => panic!("expected Diagnostics, got {other:?}"),
        }
    }

    /// §5.6 + deliverable: crash → dead event → restart → replay of open
    /// documents into the fresh server.
    #[tokio::test]
    async fn crash_recovery_restarts_and_replays_open_documents() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn main() {}".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;

        // The server dies.
        handles.lock().expect("handles lock")[0].die();
        match event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Dead(_),
                    ..
                }
            )
        })
        .await
        {
            LspEvent::ServerStatus {
                server: LanguageId::Rust,
                status: ServerStatus::Dead(reason),
            } => {
                assert!(reason.contains("fake-server"), "reason: {reason}");
            }
            other => panic!("expected Dead, got {other:?}"),
        }

        // The user restarts from the status bar.
        let _ = effect_tx.send(Restart(LanguageId::Rust));
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        assert_eq!(
            handles.lock().expect("handles lock").len(),
            2,
            "a second server was launched"
        );

        // The fresh server gets the still-open document replayed.
        let fresh = handles.lock().expect("handles lock")[1].clone();
        let _ = fresh.next_seen().await; // initialize
        let _ = fresh.next_seen().await; // initialized
        let replay = fresh.next_seen().await;
        assert_eq!(replay["method"], "textDocument/didOpen");
        assert_eq!(replay["params"]["textDocument"]["text"], "fn main() {}");
        assert_eq!(replay["params"]["textDocument"]["version"], 0);
    }

    #[tokio::test]
    async fn missing_server_is_reported_once() {
        let (effect_tx, mut events, _handles) =
            manager_harness(Duration::from_millis(50), false).await;
        let path = sample_path();
        // First open with no resolvable command: the one-time toast event.
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: String::new(),
        });
        match next_event(&mut events).await {
            LspEvent::ServerMissing {
                server: LanguageId::Rust,
            } => {}
            other => panic!("expected ServerMissing, got {other:?}"),
        }
        // A second open does not repeat it (one-time, ARCHITECTURE.md §5.3).
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: String::new(),
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), events.recv())
                .await
                .is_err(),
            "no second ServerMissing event"
        );
    }

    #[tokio::test]
    async fn close_sends_did_close_and_stops_tracking() {
        let (effect_tx, mut events, handles) = manager_harness(Duration::from_secs(5), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a() {}".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized
        let _ = fake.next_seen().await; // didOpen

        let _ = effect_tx.send(Close { path: path.clone() });
        let did_close = fake.next_seen().await;
        assert_eq!(did_close["method"], "textDocument/didClose");

        // After close, changes for that path are ignored (no session churn,
        // no crash — the manager just has nothing to sync).
        let _ = effect_tx.send(Change {
            path: path.clone(),
            text: "fn b()".into(),
        });
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(fake.try_next_seen().is_none());
    }

    #[tokio::test]
    async fn requests_for_paths_without_a_session_are_silent() {
        let (effect_tx, mut events, _handles) =
            manager_harness(Duration::from_millis(50), false).await;
        // A hover for a path that was never opened (or has no server): no
        // event, no crash — nothing to show.
        let _ = effect_tx.send(Hover {
            path: sample_path(),
            position: Position::new(0, 0),
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(100), events.recv())
                .await
                .is_err(),
            "no event for an unopened path"
        );
    }

    #[tokio::test]
    async fn unanswered_position_request_does_not_block_document_sync() {
        let (effect_tx, mut events, handles) =
            manager_harness(Duration::from_millis(30), true).await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a()".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;
        let fake = handles.lock().expect("handles lock")[0].clone();
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized
        let _ = fake.next_seen().await; // didOpen

        // The fake never answers this hover; the request stays in flight.
        let _ = effect_tx.send(Hover {
            path: path.clone(),
            position: Position::new(0, 1),
        });
        let request = fake.next_seen().await;
        assert_eq!(request["method"], "textDocument/hover");

        // Typing continues to reach the server while the hover is pending:
        // the manager's loop never awaits the request.
        let _ = effect_tx.send(Change {
            path: path.clone(),
            text: "fn a() {}".into(),
        });
        let change = fake.next_seen().await;
        assert_eq!(
            change["method"], "textDocument/didChange",
            "document sync must not wait on a hung request"
        );
        assert_eq!(change["params"]["contentChanges"][0]["text"], "fn a() {}");
    }

    #[tokio::test]
    async fn crash_restarts_with_backoff_and_stops_at_the_retry_cap() {
        let (effect_tx, mut events, handles) = manager_harness_with(
            Duration::from_millis(20),
            true,
            Duration::from_millis(15),
            2,
            Duration::from_secs(60),
        )
        .await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn main() {}".into(),
        });
        let _ = event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Ready,
                    ..
                }
            )
        })
        .await;

        // Two crashes are each followed by an automatic restart.
        for expected_launches in 2..=3 {
            let fake = handles.lock().expect("handles lock")[expected_launches - 2].clone();
            fake.die();
            let _ = event_until(&mut events, |event| {
                matches!(
                    event,
                    LspEvent::ServerStatus {
                        status: ServerStatus::Dead(reason),
                        ..
                    } if reason.contains("restarting in")
                )
            })
            .await;
            let _ = event_until(&mut events, |event| {
                matches!(
                    event,
                    LspEvent::ServerStatus {
                        status: ServerStatus::Ready,
                        ..
                    }
                )
            })
            .await;
            assert_eq!(
                handles.lock().expect("handles lock").len(),
                expected_launches,
                "the manager relaunched the server"
            );
        }

        // The third crash exceeds the cap: a typed failure, no more launches.
        let fake = handles.lock().expect("handles lock")[2].clone();
        fake.die();
        match event_until(&mut events, |event| {
            matches!(
                event,
                LspEvent::ServerStatus {
                    status: ServerStatus::Dead(reason),
                    ..
                } if reason.contains("automatic restart stopped")
            )
        })
        .await
        {
            LspEvent::ServerStatus {
                status: ServerStatus::Dead(reason),
                ..
            } => assert!(reason.contains("2 attempts"), "reason: {reason}"),
            other => panic!("expected the capped Dead event, got {other:?}"),
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
        assert_eq!(
            handles.lock().expect("handles lock").len(),
            3,
            "the cap prevents an infinite crash loop"
        );

        // Typing after the cap is still local and safe (document sync just has
        // no session to reach; the change effect is consumed without panic).
        let _ = effect_tx.send(Change {
            path,
            text: "fn main() { fixed() }".into(),
        });
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    #[tokio::test]
    async fn stable_run_resets_the_restart_budget() {
        let (effect_tx, mut events, handles) = manager_harness_with(
            Duration::from_millis(20),
            true,
            Duration::from_millis(10),
            1,
            Duration::from_millis(30),
        )
        .await;
        let path = sample_path();
        let _ = effect_tx.send(Open {
            path: path.clone(),
            text: "fn a() {}".into(),
        });
        await_ready(&mut events).await;

        // First crash consumes the single retry.
        handles.lock().expect("handles lock")[0].die();
        await_ready(&mut events).await;
        assert_eq!(handles.lock().expect("handles lock").len(), 2);

        // Stay up past `stable_after`, then crash again: the budget reset, so
        // a second automatic restart is allowed instead of hitting the cap.
        tokio::time::sleep(Duration::from_millis(60)).await;
        handles.lock().expect("handles lock")[1].die();
        await_ready(&mut events).await;
        assert_eq!(
            handles.lock().expect("handles lock").len(),
            3,
            "a stable run re-arms the restart budget"
        );
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let base = Duration::from_millis(100);
        assert_eq!(backoff_delay(base, 0), Duration::from_millis(100));
        assert_eq!(backoff_delay(base, 1), Duration::from_millis(200));
        assert_eq!(backoff_delay(base, 2), Duration::from_millis(400));
        assert_eq!(backoff_delay(base, 40), MAX_RESTART_DELAY);
    }

    #[test]
    fn severity_mapping() {
        use lsp_types::DiagnosticSeverity;
        assert_eq!(
            to_lsp_severity(Some(DiagnosticSeverity::ERROR)),
            LspSeverity::Error
        );
        assert_eq!(
            to_lsp_severity(Some(DiagnosticSeverity::WARNING)),
            LspSeverity::Warning
        );
        assert_eq!(
            to_lsp_severity(Some(DiagnosticSeverity::INFORMATION)),
            LspSeverity::Information
        );
        assert_eq!(
            to_lsp_severity(Some(DiagnosticSeverity::HINT)),
            LspSeverity::Hint
        );
        assert_eq!(to_lsp_severity(None), LspSeverity::Information);
    }

    #[test]
    fn hover_contents_shapes_to_markdown() {
        let hover = lsp_types::Hover {
            contents: HoverContents::Scalar(MarkedString::LanguageString(
                lsp_types::LanguageString {
                    language: "rust".into(),
                    value: "fn foo()".into(),
                },
            )),
            range: None,
        };
        assert_eq!(
            shape_hover(hover).as_deref(),
            Some("```rust\nfn foo()\n```")
        );

        let empty = lsp_types::Hover {
            contents: HoverContents::Scalar(MarkedString::String("  ".into())),
            range: None,
        };
        assert_eq!(shape_hover(empty), None);
    }
}
