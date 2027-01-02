#[cfg(test)]
mod cases {
    use std::time::Duration;

    use serde_json::{json, Value};
    use skarn_core::SkarnError;
    use tokio::sync::mpsc;

    use super::super::actor::format_progress;
    #[cfg(windows)]
    use super::super::process::batch_command_line;
    use super::super::{spawn_process, ClientEvent, LspClient, ServerStatus};
    use crate::fake::{launch_fake, FakeHandle};
    use crate::registry::ServerSpec;

    /// A client over the in-memory fake, plus the fake's control handle and
    /// the actor's event stream.
    async fn spawn_with_fake() -> (LspClient, FakeHandle, mpsc::UnboundedReceiver<ClientEvent>) {
        let (launched, fake) = launch_fake();
        let (events_tx, events_rx) = mpsc::unbounded_channel();
        let client = LspClient::spawn_io("fake-server".into(), launched, None, events_tx);
        (client, fake, events_rx)
    }

    /// Wait for the next client event (bounded — a broken test fails, it
    /// doesn't hang).
    async fn next_event(events: &mut mpsc::UnboundedReceiver<ClientEvent>) -> ClientEvent {
        tokio::time::timeout(Duration::from_secs(5), events.recv())
            .await
            .expect("timed out waiting for a client event")
            .expect("event channel open")
    }

    async fn await_ready(events: &mut mpsc::UnboundedReceiver<ClientEvent>) {
        match next_event(events).await {
            ClientEvent::Status(ServerStatus::Starting) => {}
            other => panic!("expected Starting, got {other:?}"),
        }
        match next_event(events).await {
            ClientEvent::Status(ServerStatus::Ready) => {}
            other => panic!("expected Ready, got {other:?}"),
        }
    }

    fn rpc_response(id: serde_json::Value, result: serde_json::Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "result": result })
    }

    #[tokio::test]
    async fn initialize_handshake_completes_before_other_messages() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;

        // The very first thing the fake saw is the initialize request, with
        // our client info.
        let initialize = fake.next_seen().await;
        assert_eq!(initialize["method"], "initialize");
        assert!(initialize["params"]["capabilities"].is_object());
        assert_eq!(initialize["params"]["clientInfo"]["name"], "skarn");

        // The actor sent `initialized` right after the response.
        let initialized = fake.next_seen().await;
        assert_eq!(initialized["method"], "initialized");

        // A didOpen sent immediately after spawn still works — it was queued
        // behind the handshake.
        client
            .did_open("file:///a.rs", "rust", "fn main() {}", 0)
            .await
            .expect("did_open");
        let did_open = fake.next_seen().await;
        assert_eq!(did_open["method"], "textDocument/didOpen");
        assert_eq!(did_open["params"]["textDocument"]["uri"], "file:///a.rs");
        assert_eq!(did_open["params"]["textDocument"]["languageId"], "rust");
        assert_eq!(did_open["params"]["textDocument"]["text"], "fn main() {}");
    }

    /// The core routing contract (ARCHITECTURE.md §5.1): responses are
    /// matched by request id, not arrival order — here the fake answers the
    /// *second* request first.
    #[tokio::test]
    async fn responses_route_by_request_id_even_out_of_order() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized

        let client2 = client.clone();
        let first = tokio::spawn(async move { client2.request("first", json!({})).await });
        let client3 = client.clone();
        let second = tokio::spawn(async move { client3.request("second", json!({})).await });

        let id_first = fake.next_seen().await["id"].clone();
        let id_second = fake.next_seen().await["id"].clone();
        assert_ne!(id_first, id_second);

        // Answer in reverse order.
        fake.notify(rpc_response(id_second, json!("result-of-second")));
        fake.notify(rpc_response(id_first, json!("result-of-first")));

        assert_eq!(
            second.await.expect("join").expect("ok"),
            json!("result-of-second")
        );
        assert_eq!(
            first.await.expect("join").expect("ok"),
            json!("result-of-first")
        );
    }

    /// §5.5: a response for an id we never issued (or already consumed) is
    /// dropped silently, and the pending request still resolves when the
    /// right id arrives.
    #[tokio::test]
    async fn stale_responses_are_dropped_silently() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;

        let handle = tokio::spawn({
            let client = client.clone();
            async move { client.request("hover", json!({})).await }
        });
        let id = fake.next_seen().await["id"].clone();

        // A bogus id first, then the real one.
        fake.notify(rpc_response(json!(9999), json!("nobody-waiting-for-this")));
        fake.notify(rpc_response(id, json!("the-answer")));

        let result = handle.await.expect("join").expect("ok");
        assert_eq!(result, json!("the-answer"));
    }

    #[tokio::test]
    async fn server_notifications_reach_the_event_channel() {
        let (_client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;

        // publishDiagnostics → a Diagnostics event with the uri + payload.
        fake.notify(json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {
                "uri": "file:///repo/src/a.rs",
                "diagnostics": [{
                    "range": { "start": { "line": 0, "character": 3 }, "end": { "line": 0, "character": 5 } },
                    "severity": 1,
                    "message": "expected `(`"
                }]
            }
        }));
        match next_event(&mut events).await {
            ClientEvent::Diagnostics { uri, diagnostics } => {
                assert_eq!(uri, "file:///repo/src/a.rs");
                assert_eq!(diagnostics.len(), 1);
                assert_eq!(diagnostics[0].message, "expected `(`");
                assert_eq!(diagnostics[0].range.start.character, 3);
            }
            other => panic!("expected diagnostics, got {other:?}"),
        }

        // $/progress → a formatted status-bar line.
        fake.notify(json!({
            "jsonrpc": "2.0",
            "method": "$/progress",
            "params": {
                "token": "progress-1",
                "value": { "kind": "begin", "title": "Indexing", "percentage": 42 }
            }
        }));
        match next_event(&mut events).await {
            ClientEvent::Progress { message } => {
                assert_eq!(message, "fake-server: Indexing 42%");
            }
            other => panic!("expected progress, got {other:?}"),
        }
    }

    /// Server→client requests (workDoneProgress/create and friends) get a
    /// benign response the server can proceed on.
    #[tokio::test]
    async fn server_requests_are_answered() {
        let (_client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;
        let _ = fake.next_seen().await; // initialize
        let _ = fake.next_seen().await; // initialized

        fake.notify(json!({
            "jsonrpc": "2.0",
            "id": 77,
            "method": "window/workDoneProgress/create",
            "params": { "token": "progress-1" }
        }));
        let response = fake.next_seen().await;
        assert_eq!(response["id"], json!(77));
        assert_eq!(response["result"], Value::Null);

        // workspace/configuration is answered with one null section per
        // requested item, not a bare null.
        fake.notify(json!({
            "jsonrpc": "2.0",
            "id": 78,
            "method": "workspace/configuration",
            "params": { "items": [{}, {}] }
        }));
        let response = fake.next_seen().await;
        assert_eq!(response["result"], json!([null, null]));
    }

    /// §5.6 crash path over the in-memory transport: the connection dies,
    /// the actor reports Dead, and a request in flight resolves with an
    /// error instead of hanging forever.
    #[tokio::test]
    async fn dead_connection_surfaces_status_and_fails_pending() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;

        let handle = tokio::spawn({
            let client = client.clone();
            async move { client.request("hover", json!({})).await }
        });
        let _ = fake.next_seen().await; // the request itself

        fake.die();
        match next_event(&mut events).await {
            ClientEvent::Status(ServerStatus::Dead(reason)) => {
                assert!(reason.contains("fake-server"), "reason: {reason}");
            }
            other => panic!("expected Dead, got {other:?}"),
        }
        let result = handle.await.expect("join");
        assert!(matches!(result, Err(SkarnError::Lsp(_))), "got {result:?}");

        // After death, new calls fail once the actor finishes tearing down.
        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if client
                    .notify("textDocument/didOpen", json!({}))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(closed.is_ok(), "calls on a dead client must fail");
    }

    /// A server that accepts a request but never answers must time out with a
    /// typed error instead of parking the caller forever.
    #[tokio::test]
    async fn unanswered_request_times_out() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;

        let started = std::time::Instant::now();
        let error = client
            .request_with_timeout("hover", json!({}), Duration::from_millis(40))
            .await
            .expect_err("no answer");
        assert!(error.to_string().contains("timed out"), "got {error:?}");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the timeout must fire promptly"
        );

        // The request did reach the server; timing out is not a write failure.
        let _ = fake.next_seen().await;
        // The actor still answers later requests (it was not killed).
        fake.respond(json!({ "contents": "ok" }));
        let value = client
            .request_with_timeout("hover", json!({}), Duration::from_secs(1))
            .await
            .expect("second request");
        assert_eq!(value["contents"], "ok");
    }

    /// The real-process crash path: a child that exits immediately closes
    /// its stdout, which the actor reports as Dead.
    #[tokio::test]
    async fn real_child_exit_surfaces_dead() {
        // `exit 0` exits immediately on both platforms' built-in shells.
        let spec = if cfg!(windows) {
            ServerSpec {
                name: "crasher".into(),
                program: "cmd".into(),
                args: vec!["/C".into(), "exit".into(), "0".into()],
            }
        } else {
            ServerSpec {
                name: "crasher".into(),
                program: "sh".into(),
                args: vec!["-c".into(), "exit 0".into()],
            }
        };
        let (events_tx, mut events) = mpsc::unbounded_channel();
        let client = LspClient::spawn(&spec, None, events_tx).expect("spawn");
        assert_eq!(client.name(), "crasher");

        match next_event(&mut events).await {
            ClientEvent::Status(ServerStatus::Starting) => {}
            other => panic!("expected Starting, got {other:?}"),
        }
        match next_event(&mut events).await {
            ClientEvent::Status(ServerStatus::Dead(reason)) => {
                assert!(reason.contains("crasher"), "reason: {reason}");
            }
            other => panic!("expected Dead, got {other:?}"),
        }
    }

    /// npm's `.cmd` shim is not an executable image; it must be launched
    /// through `cmd.exe /C`, including from a path with spaces.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_cmd_script_is_spawned_through_cmd_exe() {
        use tokio::io::AsyncReadExt;

        let dir = std::env::temp_dir().join(format!("skarn-lsp-client-cmd-{}", std::process::id()));
        let spaced = dir.join("dir with space");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&spaced).expect("mkdir");
        let script = spaced.join("probe.cmd");
        std::fs::write(&script, "@echo off\r\necho skarn-cmd-ok\r\n").expect("write script");

        let spec = ServerSpec {
            name: "probe".into(),
            program: script.to_string_lossy().into_owned(),
            args: vec![],
        };
        let launched = spawn_process(&spec).expect("spawn .cmd through cmd.exe");
        let mut reader = launched.reader;
        let mut output = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), async {
            let mut chunk = [0u8; 128];
            while !String::from_utf8_lossy(&output).contains("skarn-cmd-ok") {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => output.extend_from_slice(&chunk[..read]),
                }
            }
        })
        .await
        .expect("timed out reading the cmd script's output");

        let text = String::from_utf8_lossy(&output);
        assert!(text.contains("skarn-cmd-ok"), "output: {text:?}");
        // Dropping the child (kill_on_drop) must not orphan `cmd.exe`.
        drop(launched.child);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The gateway key lives in the keyring; a language server must not
    /// inherit it if some other path put it in the desktop's environment.
    /// PATH and everything else stay inherited (no `env_clear`).
    #[tokio::test]
    async fn spawned_servers_do_not_inherit_the_gateway_key() {
        use tokio::io::AsyncReadExt;

        struct EnvRestore(Vec<(&'static str, Option<std::ffi::OsString>)>);
        impl Drop for EnvRestore {
            fn drop(&mut self) {
                for (name, prev) in &self.0 {
                    match prev {
                        Some(val) => std::env::set_var(name, val),
                        None => std::env::remove_var(name),
                    }
                }
            }
        }

        let spec = if cfg!(windows) {
            ServerSpec {
                name: "env-probe".into(),
                program: "cmd.exe".into(),
                args: vec![
                    "/C".into(),
                    "echo MARKER SKARN=%SKARN_API_KEY% SELORA=%SELORA_API_KEY% OPENAI=%OPENAI_API_KEY%".into(), // skarn-v1-migration-compat
                ],
            }
        } else {
            ServerSpec {
                name: "env-probe".into(),
                program: "sh".into(),
                args: vec![
                    "-c".into(),
                    "printf 'MARKER %s|%s|%s' \"$SKARN_API_KEY\" \"$SELORA_API_KEY\" \"$OPENAI_API_KEY\"".into(), // skarn-v1-migration-compat
                ],
            }
        };

        let launched = {
            static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _env_guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
            let _restore = EnvRestore(vec![
                ("SKARN_API_KEY", std::env::var_os("SKARN_API_KEY")),
                ("SELORA_API_KEY", std::env::var_os("SELORA_API_KEY")), // skarn-v1-migration-compat
                ("OPENAI_API_KEY", std::env::var_os("OPENAI_API_KEY")),
            ]);
            // Simulate all three keys sitting in the desktop process's environment.
            std::env::set_var("SKARN_API_KEY", "sk-live-skarn-secret");
            std::env::set_var("SELORA_API_KEY", "sk-live-do-not-leak"); // skarn-v1-migration-compat
            std::env::set_var("OPENAI_API_KEY", "sk-live-openai-secret");
            spawn_process(&spec).expect("spawn the env probe")
        };
        let mut reader = launched.reader;
        let mut output = Vec::new();
        tokio::time::timeout(Duration::from_secs(10), reader.read_to_end(&mut output))
            .await
            .expect("env probe timed out")
            .expect("env probe read failed");
        drop(launched.child);

        // ...the child must never see any of them, and must actually have run.
        let text = String::from_utf8_lossy(&output);
        assert!(
            text.contains("MARKER"),
            "probe produced unexpected output: {text:?}"
        );
        assert!(
            !text.contains("sk-live-skarn-secret")
                && !text.contains("sk-live-do-not-leak")
                && !text.contains("sk-live-openai-secret"),
            "the gateway key leaked into a language server's env: {text:?}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn batch_command_lines_quote_paths_and_args() {
        assert_eq!(
            batch_command_line("C:\\Program Files\\node\\ts.cmd", &["--stdio".to_owned()]),
            "\"\"C:\\Program Files\\node\\ts.cmd\" --stdio\""
        );
        assert_eq!(
            batch_command_line("C:\\tools\\ts.cmd", &[]),
            "\"\"C:\\tools\\ts.cmd\"\""
        );
    }

    #[tokio::test]
    async fn graceful_shutdown_sends_the_lsp_sequence() {
        let (client, fake, mut events) = spawn_with_fake().await;
        await_ready(&mut events).await;
        let _ = fake.next_seen().await;
        let _ = fake.next_seen().await;

        client.shutdown();
        // The fake sees the `shutdown` request, then the `exit` notification,
        // then breaks its loop — closing the stream.
        let shutdown = fake.next_seen().await;
        assert_eq!(shutdown["method"], "shutdown");
        let exit = fake.next_seen().await;
        assert_eq!(exit["method"], "exit");
        // The actor exits without a Dead event (the app is closing too);
        // poll briefly until the channel closes on multi-core CI runners.
        let closed = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                if client
                    .notify("textDocument/didOpen", json!({}))
                    .await
                    .is_err()
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(closed.is_ok(), "calls after shutdown must fail");
    }

    #[test]
    fn progress_messages_match_the_status_bar_format() {
        use lsp_types::{WorkDoneProgress, WorkDoneProgressBegin, WorkDoneProgressReport};

        let begin = lsp_types::ProgressParamsValue::WorkDone(WorkDoneProgress::Begin(
            WorkDoneProgressBegin {
                title: "Indexing".into(),
                message: None,
                percentage: Some(42),
                ..Default::default()
            },
        ));
        assert_eq!(
            format_progress("rust-analyzer", &begin).as_deref(),
            Some("rust-analyzer: Indexing 42%")
        );

        let report = lsp_types::ProgressParamsValue::WorkDone(WorkDoneProgress::Report(
            WorkDoneProgressReport {
                message: Some("3/25 files".into()),
                percentage: Some(12),
                ..Default::default()
            },
        ));
        assert_eq!(
            format_progress("rust-analyzer", &report).as_deref(),
            Some("rust-analyzer: 3/25 files 12%")
        );

        // No title and no message: nothing to show (None, not a panic).
        let empty =
            lsp_types::ProgressParamsValue::WorkDone(WorkDoneProgress::End(Default::default()));
        assert_eq!(format_progress("rust-analyzer", &empty), None);
    }
}
