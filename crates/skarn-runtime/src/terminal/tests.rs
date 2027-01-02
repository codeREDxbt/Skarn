#[cfg(test)]
mod cases {
    use super::super::env::is_secret_env_name;
    #[cfg(unix)]
    use super::super::env::resolve_unix_shell_from;
    use super::super::*;
    use skarn_protocol::{FrontendEvent, TerminalCreatedDto};
    use std::{
        path::{Path, PathBuf},
        sync::{Arc, Mutex},
        thread,
        time::{Duration, Instant},
    };

    /// One collected event stream plus the `Emit` the manager calls.
    fn collector() -> (Emit, Arc<Mutex<Vec<FrontendEvent>>>) {
        let events = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&events);
        let emit: Emit = Arc::new(move |event| {
            sink.lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .push(event);
        });
        (emit, events)
    }

    fn output_text(events: &Mutex<Vec<FrontendEvent>>) -> String {
        let events = events.lock().unwrap_or_else(|poison| poison.into_inner());
        events
            .iter()
            .filter_map(|event| match event {
                FrontendEvent::TerminalOutput(output) => Some(output.data.clone()),
                _ => None,
            })
            .collect()
    }

    #[cfg(windows)]
    fn wait_for_output(
        events: &Mutex<Vec<FrontendEvent>>,
        needle: &str,
        timeout: Duration,
    ) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = output_text(events);
            if text.contains(needle) {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {needle:?}; output so far:\n{text}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_output_count(
        events: &Mutex<Vec<FrontendEvent>>,
        needle: &str,
        minimum: usize,
        timeout: Duration,
    ) -> String {
        let deadline = Instant::now() + timeout;
        loop {
            let text = output_text(events);
            if text.matches(needle).count() >= minimum {
                return text;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {minimum} x {needle:?}; output so far:\n{text}"
            );
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn wait_for_exit(
        events: &Mutex<Vec<FrontendEvent>>,
        timeout: Duration,
    ) -> Option<skarn_protocol::TerminalExitedDto> {
        let deadline = Instant::now() + timeout;
        loop {
            let found = events
                .lock()
                .unwrap_or_else(|poison| poison.into_inner())
                .iter()
                .find_map(|event| match event {
                    FrontendEvent::TerminalExited(exited) => Some(exited.clone()),
                    _ => None,
                });
            if found.is_some() {
                return found;
            }
            if Instant::now() >= deadline {
                return None;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn workspace() -> tempfile::TempDir {
        tempfile::tempdir().expect("workspace tempdir")
    }

    fn create(
        manager: &TerminalManager,
        emit: &Emit,
        root: &Path,
        events: &Arc<Mutex<Vec<FrontendEvent>>>,
    ) -> TerminalCreatedDto {
        let created = manager.create(emit, root, 80, 24).expect("terminal starts");
        #[cfg(windows)]
        answer_cursor_queries(manager, events, &created.terminal_id);
        #[cfg(not(windows))]
        let _ = events;
        created
    }

    #[cfg(unix)]
    #[test]
    fn unix_shell_resolution_falls_back_when_env_invalid() {
        let (label, path) = resolve_unix_shell_from(Some("/nonexistent/skarn-shell"));
        assert!(label == "bash" || label == "sh");
        assert!(path == Path::new("/bin/bash") || path == Path::new("/bin/sh"));
    }

    #[cfg(unix)]
    #[test]
    fn unix_pty_echo_round_trip_reaches_the_frontend() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        assert!(!created.shell.is_empty());
        assert_eq!(
            PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(workspace.path()).expect("canonical workspace")
            )
        );
        manager
            .input(&created.terminal_id, "echo skarn-unix-echo-ok\n")
            .expect("input accepted");
        let text = wait_for_output_count(&events, "skarn-unix-echo-ok", 2, Duration::from_secs(15));
        assert!(text.matches("skarn-unix-echo-ok").count() >= 2, "{text}");

        manager
            .resize(&created.terminal_id, 120, 40)
            .expect("resize accepted");
        assert_eq!(manager.size(&created.terminal_id), Some((120, 40)));

        manager
            .input(&created.terminal_id, "exit 0\n")
            .expect("exit accepted");
        let exited = wait_for_exit(&events, Duration::from_secs(15)).expect("exit event");
        assert_eq!(exited.terminal_id, created.terminal_id);
        assert_eq!(exited.code, 0);
        assert_eq!(manager.len(), 0, "the waiter removed the session");
    }

    /// PowerShell asks the terminal for the cursor position (`ESC[6n`) while
    /// it boots and blocks until the answer arrives. A real frontend (xterm.js)
    /// replies; this harness does the same so the tests exercise the shell
    /// rather than its DSR handshake. The reply is 1-based: row 1, column 1.
    #[cfg(windows)]
    fn answer_cursor_queries(
        manager: &TerminalManager,
        events: &Arc<Mutex<Vec<FrontendEvent>>>,
        terminal_id: &str,
    ) {
        let manager = manager.clone();
        let events = Arc::clone(events);
        let terminal_id = terminal_id.to_string();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut answered = 0usize;
            while Instant::now() < deadline {
                let (queries, exited) = {
                    let events = events.lock().unwrap_or_else(|poison| poison.into_inner());
                    let text: String = events
                        .iter()
                        .filter_map(|event| match event {
                            FrontendEvent::TerminalOutput(output)
                                if output.terminal_id == terminal_id =>
                            {
                                Some(output.data.as_str())
                            }
                            _ => None,
                        })
                        .collect();
                    let exited = events
                        .iter()
                        .any(|event| matches!(event, FrontendEvent::TerminalExited(exit) if exit.terminal_id == terminal_id));
                    (text.matches("\u{1b}[6n").count(), exited)
                };
                if exited {
                    return;
                }
                while answered < queries {
                    if manager.input(&terminal_id, "\u{1b}[1;1R").is_err() {
                        return;
                    }
                    answered += 1;
                }
                thread::sleep(Duration::from_millis(5));
            }
        });
    }

    #[cfg(windows)]
    fn ps_literal(path: &Path) -> String {
        format!("'{}'", path.to_string_lossy().replace('\'', "''"))
    }

    // ------------------------------------------------------------------
    // Batcher units.
    // ------------------------------------------------------------------

    #[test]
    fn output_batcher_keeps_each_event_under_the_cap() {
        let now = Instant::now();
        let mut batcher = OutputBatcher::new(now);
        let bulk = vec![b'x'; MAX_OUTPUT_PENDING_BYTES * 3];
        let mut chunks = batcher.push(&bulk, now);
        chunks.extend(batcher.flush(now));
        assert!(!chunks.is_empty());
        for chunk in &chunks {
            assert!(
                chunk.len() <= MAX_OUTPUT_BATCH_BYTES,
                "chunk of {} bytes exceeds the cap",
                chunk.len()
            );
        }
        assert_eq!(chunks[0], TRUNCATION_MARKER, "dropped output is announced");
        assert!(chunks.len() > 1, "the bulk really was split");
    }

    #[test]
    fn output_batcher_retains_an_incomplete_utf8_character() {
        let now = Instant::now();
        let mut batcher = OutputBatcher::new(now);
        let euro = "€".as_bytes();
        assert!(batcher.push(&euro[..2], now).is_empty());
        assert!(batcher.flush(now).is_empty(), "no partial character leaks");
        let chunks = batcher.push(&euro[2..], now + OUTPUT_FLUSH_INTERVAL);
        assert_eq!(chunks.concat(), "€");
    }

    #[test]
    fn output_batcher_flushes_after_the_interval() {
        let now = Instant::now();
        let mut batcher = OutputBatcher::new(now);
        assert!(batcher.push(b"hello", now).is_empty());
        assert_eq!(
            batcher.push(b" world", now + OUTPUT_FLUSH_INTERVAL),
            vec!["hello world".to_string()]
        );
    }

    #[test]
    fn flush_releases_the_batcher_before_calling_the_sink() {
        let now = Instant::now();
        let pending = Arc::new(Mutex::new(OutputBatcher::new(now)));
        pending.lock().unwrap().push(b"pending", now);
        let observed = Arc::clone(&pending);
        let (tx, rx) = std::sync::mpsc::channel();
        let emit: Emit = Arc::new(move |_| tx.send(observed.try_lock().is_ok()).unwrap());
        flush_pending(&pending, &emit, "test");
        assert!(rx.try_recv().unwrap());
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn last_manager_drop_shuts_down_the_terminal() {
        let workspace = workspace();
        let (tx, rx) = std::sync::mpsc::channel();
        let emit: Emit = Arc::new(move |event| {
            if let FrontendEvent::TerminalExited(exit) = event {
                let _ = tx.send(exit.terminal_id);
            }
        });
        let manager = TerminalManager::new();
        let created = manager.create(&emit, workspace.path(), 80, 24).unwrap();
        let other = manager.clone();
        drop(manager);
        assert_eq!(other.len(), 1);
        drop(other);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(10)).unwrap(),
            created.terminal_id
        );
    }

    #[test]
    fn environment_allowlist_drops_credentials() {
        assert!(is_secret_env_name("OPENAI_API_KEY"));
        assert!(is_secret_env_name("github_token"));
        assert!(!is_secret_env_name("SystemRoot"));
        let names: Vec<String> = allowed_environment()
            .into_iter()
            .map(|(name, _)| name.to_ascii_uppercase())
            .collect();
        assert!(!names.iter().any(|name| is_secret_env_name(name)));
        #[cfg(windows)]
        assert!(names.contains(&"SYSTEMROOT".to_string()));
        assert!(names.contains(&"TERM".to_string()));
    }

    #[test]
    fn size_bounds_are_typed_errors() {
        assert_eq!(
            validate_size(0, 24).expect_err("zero columns").code,
            "invalid_terminal_size"
        );
        assert_eq!(
            validate_size(80, 0).expect_err("zero rows").code,
            "invalid_terminal_size"
        );
        assert!(validate_size(MAX_TERMINAL_COLS, MAX_TERMINAL_ROWS).is_ok());
    }

    #[test]
    fn default_terminal_cwd_returns_existing_directory() {
        let cwd = default_terminal_cwd();
        assert!(cwd.is_dir(), "expected existing dir, got {cwd:?}");
    }

    #[test]
    fn workspace_cwd_rejects_a_missing_root() {
        let missing = std::env::temp_dir().join(format!(
            "skarn-terminal-missing-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        assert_eq!(
            workspace_cwd(&missing).expect_err("missing root").code,
            "terminal_cwd_unavailable"
        );
    }

    #[test]
    fn stale_workspace_generation_rejects_terminal_create_before_spawn() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let stale_gen = manager.workspace_generation();
        manager.close_all();
        assert_ne!(manager.workspace_generation(), stale_gen);

        let err = manager
            .create_for_generation(&emit, workspace.path(), 80, 24, stale_gen)
            .expect_err("stale generation must be rejected");
        assert_eq!(err.code, "terminal_workspace_changed");
        assert!(err.retryable);
        assert_eq!(manager.len(), 0);
        assert!(events.lock().unwrap().is_empty());
    }

    #[cfg(any(windows, unix))]
    #[test]
    fn workspace_switch_mid_spawn_rejects_and_cleans_up_terminal() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let expected_gen = manager.workspace_generation();
        let switcher = manager.clone();

        let err = manager
            .create_for_generation_with_hook(
                &emit,
                workspace.path(),
                80,
                24,
                expected_gen,
                move || {
                    switcher.close_all();
                },
            )
            .expect_err("mid-spawn generation bump must reject registration");
        assert_eq!(err.code, "terminal_workspace_changed");
        assert!(err.retryable);
        assert_eq!(manager.len(), 0, "stale terminal must not be registered");
        assert!(
            events.lock().unwrap().is_empty(),
            "stale terminal must not emit TerminalCreated"
        );
    }

    // ------------------------------------------------------------------
    // Live ConPTY gates (Windows only).
    // ------------------------------------------------------------------

    #[cfg(windows)]
    #[test]
    fn create_starts_the_shell_at_the_workspace_root() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        assert!(created.shell == "pwsh" || created.shell == "powershell");
        assert_eq!(
            PathBuf::from(&created.cwd),
            skarn_fs::strip_verbatim_path(
                &std::fs::canonicalize(workspace.path()).expect("canonical workspace")
            )
        );
        // The first event is Created, before any output.
        {
            let collected = events.lock().unwrap_or_else(|poison| poison.into_inner());
            match collected.first() {
                Some(FrontendEvent::TerminalCreated(event)) => {
                    assert_eq!(event.terminal_id, created.terminal_id)
                }
                other => panic!("created must lead the stream: {other:?}"),
            }
        }
        manager
            .input(&created.terminal_id, "Write-Output 'skarn-cwd-probe'\r")
            .expect("input accepted");
        wait_for_output(&events, "skarn-cwd-probe", Duration::from_secs(20));
        assert!(
            manager.size(&created.terminal_id).is_some(),
            "the pty is live"
        );
        manager.close_all();
    }

    #[cfg(windows)]
    #[test]
    fn echo_round_trip_reaches_the_frontend() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        manager
            .input(&created.terminal_id, "Write-Output 'skarn-echo-ok'\r")
            .expect("input accepted");
        let text = wait_for_output_count(&events, "skarn-echo-ok", 2, Duration::from_secs(20));
        // Two occurrences: the ConPTY echo of the typed line and the shell's
        // actual output. That proves the write reached the shell, not only the
        // console's input path.
        assert!(text.matches("skarn-echo-ok").count() >= 2, "{text}");
        manager.close_all();
    }

    #[cfg(windows)]
    #[test]
    fn live_output_never_exceeds_the_batch_cap() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        manager
            .input(
                &created.terminal_id,
                "1..2000 | ForEach-Object { 'x' * 80 }\r",
            )
            .expect("input accepted");
        // The generated text is ~160 KiB: many batches, each bounded.
        wait_for_output_count(&events, "xxxxxxxx", 1, Duration::from_secs(20));
        thread::sleep(Duration::from_millis(500));
        let events = events.lock().unwrap_or_else(|poison| poison.into_inner());
        let mut seen = 0;
        for event in events.iter() {
            if let FrontendEvent::TerminalOutput(output) = event {
                seen += 1;
                assert!(
                    output.data.len() <= MAX_OUTPUT_BATCH_BYTES,
                    "an output event carried {} bytes",
                    output.data.len()
                );
            }
        }
        assert!(seen > 1, "the stream really was batched");
        drop(events);
        manager.close_all();
    }

    #[cfg(windows)]
    #[test]
    fn resize_reaches_the_conpty() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        assert_eq!(manager.size(&created.terminal_id), Some((80, 24)));
        manager
            .resize(&created.terminal_id, 120, 40)
            .expect("resize accepted");
        assert_eq!(manager.size(&created.terminal_id), Some((120, 40)));
        assert_eq!(
            manager
                .resize(&created.terminal_id, 0, 40)
                .expect_err("zero columns")
                .code,
            "invalid_terminal_size"
        );
        assert!(
            manager.resize("missing-terminal", 80, 24).is_err(),
            "unknown ids are typed errors"
        );
        manager.close_all();
    }

    #[cfg(windows)]
    #[test]
    fn shell_exit_code_is_reported() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        manager
            .input(&created.terminal_id, "exit 7\r")
            .expect("input accepted");
        let exited = wait_for_exit(&events, Duration::from_secs(20)).expect("exit event");
        assert_eq!(exited.terminal_id, created.terminal_id);
        assert_eq!(exited.code, 7);
        assert_eq!(manager.len(), 0, "the waiter removed the session");
    }

    #[cfg(windows)]
    #[test]
    fn child_environment_has_no_api_keys_and_no_ambient_secrets() {
        let workspace = workspace();
        let _env_lock = crate::API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct RestoreKey(Option<std::ffi::OsString>);
        impl Drop for RestoreKey {
            fn drop(&mut self) {
                match &self.0 {
                    Some(value) => std::env::set_var("OPENAI_API_KEY", value),
                    None => std::env::remove_var("OPENAI_API_KEY"),
                }
            }
        }
        let _restore = RestoreKey(std::env::var_os("OPENAI_API_KEY"));
        let sentinel = format!("skarn-terminal-secret-{}", std::process::id());
        // A credential-shaped variable in Skarn's own environment must not
        // reach the PTY.
        std::env::set_var("OPENAI_API_KEY", &sentinel);
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        manager
            .input(
                &created.terminal_id,
                "Write-Output ('KEY=' + $env:OPENAI_API_KEY + '=END')\r",
            )
            .expect("input accepted");
        let text = wait_for_output(&events, "KEY==END", Duration::from_secs(20));
        assert!(
            !text.contains(&sentinel),
            "the API key leaked into the terminal: {text}"
        );
        manager.close_all();
    }

    #[cfg(windows)]
    #[test]
    fn session_limit_refuses_the_next_terminal_until_one_closes() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::with_limit(2);
        assert_eq!(MAX_TERMINAL_SESSIONS, 8, "the product cap is eight");
        let first = create(&manager, &emit, workspace.path(), &events);
        let second = create(&manager, &emit, workspace.path(), &events);
        let error = manager
            .create(&emit, workspace.path(), 80, 24)
            .expect_err("third terminal over the limit");
        assert_eq!(error.code, "terminal_limit");
        manager.close(&first.terminal_id).expect("close first");
        let third = create(&manager, &emit, workspace.path(), &events);
        assert_ne!(third.terminal_id, second.terminal_id);
        assert_eq!(manager.len(), 2);
        manager.close_all();
        assert_eq!(manager.len(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn close_is_typed_and_never_leaves_a_session_behind() {
        let workspace = workspace();
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        manager.close(&created.terminal_id).expect("first close");
        assert_eq!(manager.len(), 0, "the closed session is deregistered");
        // The kill was synchronous enough to report the shell's exit.
        wait_for_exit(&events, Duration::from_secs(10)).expect("the shell reported exit");
        assert_eq!(
            manager
                .input(&created.terminal_id, "x")
                .expect_err("the session is gone")
                .code,
            "terminal_not_found"
        );
        // A retried close repeats the same typed answer: no second kill, no
        // panic, no leaked entry.
        assert_eq!(
            manager
                .close(&created.terminal_id)
                .expect_err("already closed")
                .code,
            "terminal_not_found"
        );
        assert_eq!(manager.close_all(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn close_kills_the_shell_and_every_grandchild() {
        let workspace = workspace();
        let pid_file = workspace.path().join("grandchild.pid");
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let created = create(&manager, &emit, workspace.path(), &events);
        // Start a grandchild that would outlive the shell, and record its pid.
        // Spawn a child shell instance (the same pattern `workflows_process`
        // uses) because Windows 11 ConPTY launches `cmd.exe` outside the
        // shell's Job Object via console delegation.
        let script = format!(
            "$p = Start-Process -FilePath (Get-Process -Id $PID).Path \
             -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 120' -PassThru; \
             Set-Content -LiteralPath {} -Value $p.Id\r",
            ps_literal(&pid_file)
        );
        manager
            .input(&created.terminal_id, &script)
            .expect("input accepted");
        let grandchild = wait_for_pid(&pid_file, Duration::from_secs(20));
        assert!(process_alive(grandchild), "the grandchild started");

        manager.close(&created.terminal_id).expect("close accepted");
        assert!(
            wait_until_gone(grandchild, Duration::from_secs(10)),
            "grandchild {grandchild} survived the terminal close"
        );
        wait_for_exit(&events, Duration::from_secs(10)).expect("the shell reported exit");
    }

    #[cfg(windows)]
    #[test]
    fn close_all_kills_every_session_on_a_workspace_switch() {
        let workspace = workspace();
        let pid_file = workspace.path().join("switch.pid");
        let (emit, events) = collector();
        let manager = TerminalManager::new();
        let first = create(&manager, &emit, workspace.path(), &events);
        let second = create(&manager, &emit, workspace.path(), &events);
        let script = format!(
            "$p = Start-Process -FilePath (Get-Process -Id $PID).Path \
             -ArgumentList '-NoProfile','-NonInteractive','-Command','Start-Sleep -Seconds 120' -PassThru; \
             Set-Content -LiteralPath {} -Value $p.Id\r",
            ps_literal(&pid_file)
        );
        manager
            .input(&first.terminal_id, &script)
            .expect("input accepted");
        let grandchild = wait_for_pid(&pid_file, Duration::from_secs(20));
        assert_eq!(manager.close_all(), 2, "both sessions stopped");
        assert_eq!(manager.len(), 0);
        assert!(
            wait_until_gone(grandchild, Duration::from_secs(10)),
            "grandchild {grandchild} survived the workspace switch"
        );
        assert!(manager.input(&second.terminal_id, "x").is_err());
    }

    #[cfg(windows)]
    fn wait_for_pid(path: &Path, timeout: Duration) -> u32 {
        let deadline = Instant::now() + timeout;
        loop {
            if let Ok(text) = std::fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse::<u32>() {
                    return pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "no pid file at {}",
                path.display()
            );
            thread::sleep(Duration::from_millis(25));
        }
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, WAIT_TIMEOUT},
            Storage::FileSystem::SYNCHRONIZE,
            System::Threading::{
                OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
            },
        };
        // SAFETY: `OpenProcess` takes plain access flags and a pid. The handle
        // is closed exactly once; an invalid handle is checked before use.
        unsafe {
            let process = OpenProcess(SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if process.is_null() {
                return false;
            }
            let alive = WaitForSingleObject(process, 0) == WAIT_TIMEOUT;
            CloseHandle(process);
            alive
        }
    }

    #[cfg(windows)]
    fn wait_until_gone(pid: u32, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return true;
            }
            thread::sleep(Duration::from_millis(25));
        }
        false
    }
}
