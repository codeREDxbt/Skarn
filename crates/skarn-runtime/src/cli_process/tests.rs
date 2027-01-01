#[cfg(test)]
mod cases {
    use tokio::io::BufReader;

    use super::super::*;

    #[test]
    fn bounded_line_reader_caps_huge_lines_and_keeps_framing() {
        let mut raw = b"first\n".to_vec();
        raw.extend(std::iter::repeat_n(b'x', 200));
        raw.push(b'\n');
        raw.extend_from_slice(b"after\r\n");

        let (first, second, third, fourth) = crate::async_rt::block_on(async {
            let mut reader = BufReader::new(std::io::Cursor::new(raw));
            let mut buf = Vec::new();
            let a = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let b = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let c = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            let d = read_bounded_line(&mut reader, &mut buf, 64).await.unwrap();
            (a, b, c, d)
        });
        assert_eq!(first, BoundedLine::Line("first".into()));
        assert_eq!(second, BoundedLine::TooLong(200));
        assert_eq!(third, BoundedLine::Line("after".into()));
        assert_eq!(fourth, BoundedLine::Eof);
    }

    #[test]
    fn a_losing_select_branch_resumes_partial_and_oversized_frames() {
        use tokio::io::AsyncWriteExt;
        crate::async_rt::block_on(async {
            for limit in [3, 12] {
                let (mut tx, rx) = tokio::io::duplex(64);
                let mut reader = BufReader::new(rx);
                let mut buf = Vec::new();
                let mut consumed = 0;
                tx.write_all(b"part").await.unwrap();
                tokio::select! {
                    biased;
                    _ = read_frame(&mut reader, &mut buf, &mut consumed, limit) => panic!("incomplete line"),
                    _ = std::future::ready(()) => {}
                }
                assert_eq!(consumed, 4);
                tx.write_all(b"ial\nok\n").await.unwrap();
                let line = read_frame(&mut reader, &mut buf, &mut consumed, limit)
                    .await
                    .unwrap();
                assert_eq!(
                    line,
                    if limit == 3 {
                        BoundedLine::TooLong(7)
                    } else {
                        BoundedLine::Line("partial".into())
                    }
                );
                assert_eq!(
                    read_frame(&mut reader, &mut buf, &mut consumed, limit)
                        .await
                        .unwrap(),
                    BoundedLine::Line("ok".into())
                );
            }
        });
    }

    #[cfg(unix)]
    #[test]
    fn teardown_kills_a_group_member_that_ignores_term_after_leader_exits() {
        use tokio::io::AsyncReadExt;
        crate::async_rt::block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let mut child = ManagedChild::spawn(
                std::path::Path::new("/bin/sh"),
                &[
                    "-c".into(),
                    "exec 3<&0; (trap '' TERM; printf R; read -r line <&3) & wait".into(),
                ],
                dir.path(),
                &[],
                true,
            )
            .unwrap();
            let _input = child.take_stdin().unwrap();
            let mut out = child.take_stdout().unwrap();
            assert_eq!(out.read_u8().await.unwrap(), b'R');
            child.terminate_tree().await;
            let mut byte = [0];
            assert_eq!(
                tokio::time::timeout(std::time::Duration::from_secs(2), out.read(&mut byte))
                    .await
                    .unwrap()
                    .unwrap(),
                0
            );
        });
    }

    #[test]
    fn blocked_cancel_write_obeys_the_turn_deadline() {
        crate::async_rt::block_on(async {
            let (mut tx, _rx) = tokio::io::duplex(1);
            let err = write_cancel_frame(
                &mut tx,
                &serde_json::json!({"id":1}),
                tokio::time::Instant::now(),
            )
            .await
            .unwrap_err();
            assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        });
    }

    #[test]
    fn expired_pipe_task_is_dropped_before_cleanup_returns() {
        crate::async_rt::block_on(async {
            let (tx, mut rx) = tokio::sync::oneshot::channel::<()>();
            let task = tokio::spawn(async move {
                let _sender = tx;
                std::future::pending::<()>().await;
            });
            assert!(finish_pipe_task(task, std::time::Duration::ZERO)
                .await
                .is_none());
            assert_eq!(
                rx.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            );
        });
    }

    #[test]
    fn stderr_ring_retains_bounded_tail() {
        let ring = StderrRing::new();
        let big = vec![b'a'; MAX_STDERR_BYTES + 100];
        ring.push(&big);
        ring.push(b"TAIL_MARKER");
        let raw = ring.snapshot_raw();
        assert_eq!(raw.len(), MAX_STDERR_BYTES);
        assert!(raw.ends_with("TAIL_MARKER"));
    }

    #[test]
    fn diagnostic_sanitizer_redacts_secrets_and_auth_detector_matches() {
        let dirty = "Authorization: Bearer super_secret_token_12345\n\
                     https://alice:hunter2@example.com/api\n\
                     OPENAI_API_KEY=sk-1234567890abcdef";
        let clean = sanitize_diagnostic_text(dirty);
        assert!(!clean.contains("super_secret_token_12345"));
        assert!(!clean.contains("hunter2"));
        assert!(!clean.contains("1234567890abcdef"));
        assert!(clean.contains("***"));
        assert!(looks_like_auth_error(
            "Error: Authentication required (-32000)"
        ));
        assert!(looks_like_auth_error("Not logged in. Please run login."));
        assert!(!looks_like_auth_error("Syntax error on line 42"));
    }

    #[test]
    fn jsonrpc_frame_parser_accepts_strict_and_codex_omitted_jsonrpc() {
        let req = parse_jsonrpc_frame(
            r#"{"jsonrpc":"2.0","id":7,"method":"session/request_permission","params":{"a":1}}"#,
        )
        .unwrap();
        assert!(matches!(req, JsonRpcFrame::Request { id, method, .. }
            if id == serde_json::json!(7) && method == "session/request_permission"));

        let notif =
            parse_jsonrpc_frame(r#"{"method":"item/agentMessage/delta","params":{"delta":"hi"}}"#)
                .unwrap();
        assert!(matches!(notif, JsonRpcFrame::Notification { method, .. }
            if method == "item/agentMessage/delta"));

        let err = parse_jsonrpc_frame(
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"auth required"}}"#,
        )
        .unwrap();
        assert!(matches!(err, JsonRpcFrame::Response { error: Some(e), .. } if e.code == -32000));
    }

    #[test]
    fn windows_cmd_arg_escaping_rejects_newlines_and_escapes_metacharacters() {
        assert!(escape_windows_cmd_arg("line1\nline2").is_err());
        assert!(escape_windows_cmd_arg("line1\rline2").is_err());
        assert!(escape_windows_cmd_arg("a\0b").is_err());
        let escaped = escape_windows_cmd_arg("hello & world %PATH% \"q\"").unwrap();
        assert!(escaped.starts_with('"') && escaped.ends_with('"'));
        assert!(escaped.contains("^&"));
        assert!(escaped.contains("^%"));
        assert!(escaped.contains("^\""));
    }

    #[test]
    fn canonical_cwd_strips_windows_verbatim_prefix_when_present() {
        let tmp = tempfile::tempdir().unwrap();
        let cwd = canonical_cwd_string(tmp.path());
        assert!(!cwd.starts_with(r"\\?\"));
    }

    #[test]
    fn fallback_probing_and_strict_override_resolution_cover_user_local_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let local_app = tmp.path().join("localappdata");
        let app_data = tmp.path().join("appdata");
        let profile = tmp.path().join("profile");
        let home = tmp.path().join("home");

        let agy_paths = agy_fallback_paths_for(Some(&local_app), Some(&profile), Some(&home));
        #[cfg(windows)]
        {
            assert!(agy_paths.contains(&local_app.join("agy").join("bin").join("agy.exe")));
            let claude_paths = user_local_cli_fallback_paths_for(
                "claude",
                Some(&app_data),
                Some(&profile),
                Some(&home),
            );
            assert!(claude_paths.contains(&profile.join(".local").join("bin").join("claude.exe")));
            let npm_exe = app_data.join("npm").join("claude.exe");
            let npm_cmd = app_data.join("npm").join("claude.cmd");
            let exe_idx = claude_paths.iter().position(|p| p == &npm_exe).unwrap();
            let cmd_idx = claude_paths.iter().position(|p| p == &npm_cmd).unwrap();
            assert!(exe_idx < cmd_idx, "native .exe must precede .cmd shim");
        }
        #[cfg(unix)]
        {
            assert_eq!(agy_paths, vec![home.join(".local").join("bin").join("agy")]);
            let codex_paths = user_local_cli_fallback_paths_for(
                "codex",
                Some(&app_data),
                Some(&profile),
                Some(&home),
            );
            assert!(codex_paths.contains(&home.join(".local").join("bin").join("codex")));
            assert!(codex_paths.contains(&home.join(".npm-global").join("bin").join("codex")));
        }

        // Strict override rejects relative paths and missing files; accepts runnable file.
        assert!(resolve_override_executable("").is_none());
        assert!(resolve_override_executable("relative/agy").is_none());
        assert!(
            resolve_override_executable(&tmp.path().join("missing-agy").to_string_lossy())
                .is_none()
        );

        let fake_bin = tmp.path().join(if cfg!(windows) {
            "custom-agy.exe"
        } else {
            "custom-agy"
        });
        std::fs::write(&fake_bin, "stub").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&fake_bin).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&fake_bin, perms).unwrap();
        }
        assert_eq!(
            resolve_override_executable(&fake_bin.to_string_lossy()),
            Some(fake_bin)
        );
    }
}
