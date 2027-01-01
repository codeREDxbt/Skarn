#[cfg(test)]
mod containment_tests {
    use super::super::process::merge_containment;
    use skarn_workflow::HostError;

    #[test]
    fn cleanup_preserves_kill_and_audit_failures() {
        let merged = merge_containment(
            Some(HostError::new("kill failed")),
            Some(HostError::new("audit found member 42")),
        )
        .expect("merged error");
        assert_eq!(
            merged.message,
            "kill failed; additionally: audit found member 42"
        );
    }
}

#[cfg(test)]
mod effect_binding_tests {
    use super::super::effects::EffectRecorder;
    use skarn_workflow::ToolEffectStep;

    #[test]
    fn same_call_in_different_steps_has_distinct_durable_identity() {
        let root = tempfile::tempdir().expect("workspace");
        let path = root.path().join("tool-effects.jsonl");
        let recorder = EffectRecorder::new(path.clone(), "run-1".to_owned());
        let call = skarn_ai::ToolCall {
            id: "same-call".to_owned(),
            name: "write_file".to_owned(),
            arguments: "{}".to_owned(),
        };
        for (step_id, agent) in [("1", "first"), ("2", "second")] {
            let step = ToolEffectStep {
                step_id: step_id.into(),
                agent: Some(agent.into()),
            };
            recorder
                .begin_with_step(&call, Some(&step))
                .expect("record effect");
        }
        let data = std::fs::read_to_string(path).expect("read ledger");
        let records: Vec<serde_json::Value> = data
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0]["step"]["step_id"], "1");
        assert_eq!(records[1]["step"]["step_id"], "2");
        assert_ne!(records[0]["effect_id"], records[1]["effect_id"]);
    }
}

#[cfg(test)]
mod cases {
    use super::super::*;
    use serde_json::json;
    use skarn_ai::Role;
    use skarn_workflow::{ArtifactContent, Host};
    use std::fs;
    use std::process::Stdio;
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;
    #[cfg(windows)]
    use std::time::Instant;

    fn config() -> WorkflowHostConfig {
        WorkflowHostConfig::new("http://127.0.0.1:1", "test-key", "test-model")
    }

    #[test]
    fn agent_checkpoint_restores_full_tool_history_before_followup() {
        let workspace = tempfile::tempdir().unwrap();
        let original = WorkflowHost::new(workspace.path().to_owned(), config());
        let mut tool_message = ChatMessage::assistant("");
        tool_message.tool_calls = Some(vec![skarn_ai::ToolCall {
            id: "read-1".into(),
            name: "read_file".into(),
            arguments: "{\"path\":\"src/lib.rs\"}".into(),
        }]);
        let history = vec![
            ChatMessage::system("test persona"),
            ChatMessage::user("inspect"),
            tool_message,
            ChatMessage::tool_result("read-1", "fn main() {}"),
            ChatMessage::assistant("{\"ok\":true}"),
        ];
        original
            .lock(&original.conversations)
            .insert("reviewer".into(), history.clone());
        let snapshot = original.snapshot_agent("reviewer").unwrap().unwrap();
        assert!(original.snapshot_agent("missing").unwrap().is_none());
        let expected = history.clone();
        let restored = WorkflowHost::new(
            workspace.path().to_owned(),
            config().with_chat(move |_model, messages| {
                assert_eq!(&messages[..expected.len()], expected.as_slice());
                assert!(messages.last().unwrap().content.contains("follow up"));
                Ok("{\"ok\":true}".into())
            }),
        );
        restored.restore_agent("reviewer", &snapshot).unwrap();
        assert_eq!(restored.conversation("reviewer").unwrap(), history);
        restored.ask("reviewer", None, "follow up").unwrap();
        assert!(restored.restore_agent("other", &snapshot).is_err());
        let other = tempfile::tempdir().unwrap();
        assert!(WorkflowHost::new(other.path().to_owned(), config())
            .restore_agent("reviewer", &snapshot)
            .is_err());
        let mut invalid = snapshot.clone();
        invalid["conversation"][3]["tool_call_id"] = json!("wrong-id");
        assert!(restored.restore_agent("reviewer", &invalid).is_err());
        let mut invalid = snapshot;
        invalid["conversation"] = json!([]);
        assert!(restored.restore_agent("reviewer", &invalid).is_err());
    }

    fn write_file(root: &Path, relative: &str, text: &str) {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(path, text).expect("write fixture");
    }

    fn init_repo(root: &Path) -> git2::Repository {
        let mut options = git2::RepositoryInitOptions::new();
        options.initial_head("main").expect("initial_head");
        let repo = git2::Repository::init_opts(root, &options).expect("git init");
        {
            let mut config = repo.config().expect("repo config");
            config.set_str("user.name", "Skarn Test").expect("name");
            config
                .set_str("user.email", "skarn-test@example.com")
                .expect("email");
        }
        repo
    }

    fn commit_paths(repo: &git2::Repository, paths: &[&str], message: &str) {
        let mut index = repo.index().expect("index");
        for path in paths {
            index.add_path(Path::new(path)).expect("stage fixture");
        }
        index.write().expect("write index");
        let tree_id = index.write_tree().expect("write tree");
        let tree = repo.find_tree(tree_id).expect("find tree");
        let signature = repo.signature().expect("signature");
        let parent = repo.head().ok().and_then(|head| head.peel_to_commit().ok());
        let parents: Vec<&git2::Commit> = parent.iter().collect();
        repo.commit(
            Some("HEAD"),
            &signature,
            &signature,
            message,
            &tree,
            &parents,
        )
        .expect("commit fixture");
    }

    fn git_available() -> bool {
        skarn_core::hidden_std_command("git")
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .is_ok_and(|output| output.status.success())
    }

    #[test]
    fn git_base_diff_never_executes_configured_helpers() {
        if !git_available() {
            return;
        }
        let workspace = tempfile::tempdir().unwrap();
        let repo = init_repo(workspace.path());
        write_file(workspace.path(), "file.txt", "before\n");
        write_file(
            workspace.path(),
            ".gitattributes",
            "*.txt diff=skarn-test\n",
        );
        commit_paths(&repo, &["file.txt", ".gitattributes"], "initial");
        write_file(workspace.path(), "file.txt", "after\n");
        let mut settings = repo.config().unwrap();
        settings
            .set_str("diff.external", "skarn-must-not-execute-diff-helper")
            .unwrap();
        settings
            .set_str(
                "diff.skarn-test.textconv",
                "skarn-must-not-execute-textconv-helper",
            )
            .unwrap();
        let host = WorkflowHost::new(workspace.path().to_owned(), config());
        let diff = host.git_diff(Some("HEAD"), Some("file.txt")).unwrap();
        assert!(diff.contains("-before"));
        assert!(diff.contains("+after"));
        assert_eq!(
            host.git_changed_files(Some("HEAD")).unwrap(),
            vec!["file.txt"]
        );
    }

    #[test]
    fn config_debug_redacts_the_api_key() {
        let debug = format!("{:?}", config().with_max_items(7));
        assert!(!debug.contains("test-key"), "debug leaked the key: {debug}");
        assert!(debug.contains("[REDACTED]"));
        assert!(debug.contains("max_items: 7"));
    }

    #[test]
    fn files_read_is_root_contained_and_cap_rejects() {
        let workspace = tempfile::tempdir().expect("workspace");
        let outside = tempfile::tempdir().expect("outside");
        write_file(
            workspace.path(),
            "src/lib.rs",
            "pub fn answer() -> u32 { 42 }\n",
        );
        write_file(outside.path(), "secret.txt", "outside");

        let host = WorkflowHost::new(
            workspace.path().to_path_buf(),
            config().with_max_read_bytes(32),
        );

        assert_eq!(
            host.files_read("src/lib.rs").expect("reads"),
            "pub fn answer() -> u32 { 42 }\n"
        );
        assert_eq!(
            host.files_read("./src/lib.rs").expect("normalizes `./`"),
            "pub fn answer() -> u32 { 42 }\n"
        );

        for escape in [
            "../secret.txt",
            "src/../../secret.txt",
            outside.path().to_str().expect("utf-8"),
        ] {
            let error = host
                .files_read(escape)
                .expect_err("outside path is rejected");
            assert!(
                error.message.contains("workspace-relative") || error.message.contains("outside"),
                "unexpected error for {escape}: {error}"
            );
        }
        assert!(
            host.files_read("src").is_err(),
            "a directory is not readable"
        );

        write_file(workspace.path(), "big.txt", &"x".repeat(33));
        let error = host.files_read("big.txt").expect_err("over cap");
        assert!(error.message.contains("over the 32-byte cap"), "{error}");

        // Read-only: the fixture is untouched.
        assert_eq!(
            fs::read_to_string(workspace.path().join("src/lib.rs")).expect("read back"),
            "pub fn answer() -> u32 { 42 }\n"
        );
    }

    #[test]
    fn files_glob_and_grep_stay_inside_the_workspace() {
        let workspace = tempfile::tempdir().expect("workspace");
        write_file(workspace.path(), "a.rs", "fn needle() {}\n");
        write_file(workspace.path(), "b.txt", "needle in text\n");
        write_file(workspace.path(), "nested/c.rs", "// needle\n");
        write_file(workspace.path(), "nested/deep/d.rs", "fn other() {}\n");

        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());

        assert_eq!(
            host.files_glob("*.rs").expect("glob"),
            vec![
                "a.rs".to_owned(),
                "nested/c.rs".to_owned(),
                "nested/deep/d.rs".to_owned()
            ]
        );
        assert_eq!(
            host.files_glob("nested/**/*.rs").expect("glob"),
            vec!["nested/c.rs".to_owned(), "nested/deep/d.rs".to_owned()]
        );
        assert!(
            host.files_glob("../**").is_err(),
            "an escaping glob is a typed error"
        );
        assert!(host.files_glob("C:\\**").is_err());

        let hits = host.files_grep("needle", None).expect("grep");
        assert_eq!(hits.len(), 3, "hits: {hits:?}");
        assert!(hits
            .iter()
            .any(|hit| hit.path == "nested/c.rs" && hit.line == 1));

        let narrowed = host
            .files_grep("needle", Some("*.txt"))
            .expect("narrowed grep");
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].path, "b.txt");
        assert_eq!(narrowed[0].text, "needle in text");

        assert!(host.files_grep("needle", Some("../*.rs")).is_err());
    }

    #[test]
    fn git_reads_use_the_workspace_and_reject_escapes() {
        let workspace = tempfile::tempdir().expect("workspace");
        let repo = init_repo(workspace.path());
        write_file(workspace.path(), "a.txt", "one\n");
        commit_paths(&repo, &["a.txt"], "init");
        write_file(workspace.path(), "a.txt", "one\ntwo\n");
        write_file(workspace.path(), "new.txt", "fresh\n");
        drop(repo);

        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());

        let status = host.git_status().expect("status");
        assert!(status.contains("On branch main"), "{status}");
        assert!(status.contains("a.txt"), "{status}");
        assert!(status.contains("?? new.txt"), "{status}");

        let changed = host.git_changed_files(None).expect("changed files");
        assert_eq!(changed, vec!["a.txt".to_owned(), "new.txt".to_owned()]);

        let diff = host.git_diff(None, Some("a.txt")).expect("worktree diff");
        assert!(diff.contains("+two"), "{diff}");

        assert!(host.git_diff(None, Some("../a.txt")).is_err());
        assert!(host.git_diff(None, Some("C:\\Windows\\win.ini")).is_err());
        assert!(host.git_diff(Some("--no-index"), None).is_err());
        assert!(host.git_changed_files(Some("../..")).is_err());

        // Nothing was staged or committed by the read path.
        let status_after = host.git_status().expect("status again");
        assert!(status_after.contains("?? new.txt"), "{status_after}");
    }

    #[test]
    fn git_log_and_base_diff_use_the_cli_when_git_is_available() {
        if !git_available() {
            eprintln!("skipping: no `git` on PATH");
            return;
        }
        let workspace = tempfile::tempdir().expect("workspace");
        let repo = init_repo(workspace.path());
        write_file(workspace.path(), "a.txt", "one\n");
        commit_paths(&repo, &["a.txt"], "initial commit");
        write_file(workspace.path(), "b.txt", "fresh\n");
        commit_paths(&repo, &["b.txt"], "second commit");
        write_file(workspace.path(), "a.txt", "one\ntwo\n");
        drop(repo);

        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());

        let log = host.git_log(Some(5)).expect("git log");
        assert_eq!(log.len(), 2, "commits: {log:?}");
        assert_eq!(log[0].summary, "second commit");
        assert_eq!(log[1].summary, "initial commit");
        assert!(log[0].sha.len() >= 7);

        let changed = host
            .git_changed_files(Some("HEAD"))
            .expect("changed vs HEAD");
        assert_eq!(changed, vec!["a.txt".to_owned()]);

        let diff = host
            .git_diff(Some("HEAD"), Some("a.txt"))
            .expect("diff vs HEAD");
        assert!(diff.contains("+two"), "{diff}");
    }

    #[test]
    #[cfg(windows)]
    fn world_run_clears_the_key_env_and_roots_the_cwd() {
        const SECRET: &str = "skarn-workflow-secret-4242";
        struct EnvGuard {
            skarn: Option<std::ffi::OsString>,
            selora: Option<std::ffi::OsString>, // skarn-v1-migration-compat
            openai: Option<std::ffi::OsString>,
        }
        impl Drop for EnvGuard {
            fn drop(&mut self) {
                match &self.skarn {
                    Some(v) => std::env::set_var("SKARN_API_KEY", v),
                    None => std::env::remove_var("SKARN_API_KEY"),
                }
                let prev_legacy = &self.selora; // skarn-v1-migration-compat
                match prev_legacy {
                    Some(v) => std::env::set_var("SELORA_API_KEY", v), // skarn-v1-migration-compat
                    None => std::env::remove_var("SELORA_API_KEY"),    // skarn-v1-migration-compat
                }
                match &self.openai {
                    Some(v) => std::env::set_var("OPENAI_API_KEY", v),
                    None => std::env::remove_var("OPENAI_API_KEY"),
                }
            }
        }
        let _env_lock = crate::API_KEY_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _env_restore = EnvGuard {
            skarn: std::env::var_os("SKARN_API_KEY"),
            selora: std::env::var_os("SELORA_API_KEY"), // skarn-v1-migration-compat
            openai: std::env::var_os("OPENAI_API_KEY"),
        };
        std::env::set_var("SKARN_API_KEY", SECRET);
        std::env::set_var("SELORA_API_KEY", SECRET); // skarn-v1-migration-compat
        std::env::set_var("OPENAI_API_KEY", SECRET);

        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let probe = concat!(
            "if ($env:SKARN_API_KEY) { Write-Output $env:SKARN_API_KEY } ",
            "elseif ($env:SELORA_API_KEY) { Write-Output $env:SELORA_API_KEY } ", // skarn-v1-migration-compat
            "elseif ($env:OPENAI_API_KEY) { Write-Output $env:OPENAI_API_KEY } ",
            "else { Write-Output 'clean' }",
        );
        let output = host
            .world_run(probe, &[], Some(30_000))
            .expect("powershell runs");
        assert_eq!(output.exit_code, 0, "stderr: {}", output.stderr);
        assert!(
            output.stdout.contains("clean"),
            "child saw a key: stdout={:?} stderr={:?}",
            output.stdout,
            output.stderr
        );
        assert!(!output.stdout.contains(SECRET));
        assert!(!output.stderr.contains(SECRET));

        let pwd = host
            .world_run("Write-Output (Get-Location).Path", &[], Some(30_000))
            .expect("pwd runs");
        let printed = PathBuf::from(pwd.stdout.trim());
        assert_eq!(
            fs::canonicalize(&printed).expect("child cwd exists"),
            fs::canonicalize(workspace.path()).expect("workspace path")
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_honors_the_timeout_and_kills_the_child() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let started = Instant::now();
        let error = host
            .world_run("Start-Sleep -Seconds 30", &[], Some(800))
            .expect_err("times out");
        assert!(
            error.message.contains("timed out"),
            "unexpected error: {error}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the child was not killed promptly: {:?}",
            started.elapsed()
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_keeps_stdout_stderr_and_the_exit_code() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let output = host
            .world_run(
                "Write-Output 'hello'; [Console]::Error.WriteLine('bad'); exit 7",
                &[],
                Some(30_000),
            )
            .expect("powershell runs");
        assert_eq!(output.exit_code, 7, "stderr: {}", output.stderr);
        assert!(output.stdout.contains("hello"), "stdout: {}", output.stdout);
        assert!(output.stderr.contains("bad"), "stderr: {}", output.stderr);
    }

    #[test]
    #[cfg(windows)]
    fn world_run_stdin_is_the_null_device() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let output = host
            .world_run(
                "if ($null -eq [Console]::In.ReadLine()) { 'eof' } else { 'data' }",
                &[],
                Some(30_000),
            )
            .expect("powershell runs");
        assert!(
            output.stdout.contains("eof"),
            "stdin was not the NUL device: stdout={:?} stderr={:?}",
            output.stdout,
            output.stderr
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_caps_stdout_and_stderr_together() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(
            workspace.path().to_path_buf(),
            config().with_max_output_bytes(16),
        );
        let output = host
            .world_run(
                "Write-Output ('x' * 4096); [Console]::Error.WriteLine('y' * 4096)",
                &[],
                Some(30_000),
            )
            .expect("powershell runs");
        assert!(
            output.stdout.len() + output.stderr.len() <= 16,
            "the combined cap was exceeded: {} + {} bytes",
            output.stdout.len(),
            output.stderr.len()
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_refuses_broker_process_launch_before_spawning() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let sentinel = workspace.path().join("broker-ran.txt");
        let script = format!(
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create \
             -Arguments @{{CommandLine='cmd /c echo ran > {}'}}; \
             Set-Content -LiteralPath {} -Value $r.ProcessId",
            ps_literal(&sentinel),
            ps_literal(&workspace.path().join("broker.pid"))
        );
        let error = host
            .world_run(&script, &[], Some(30_000))
            .expect_err("broker launch is refused");
        assert!(
            error.message.contains("refused")
                && error.message.contains("broker")
                && error.message.contains("Nothing was run"),
            "the refusal must name the broker escape and the fail-closed policy: {error}"
        );
        assert!(
            !sentinel.exists(),
            "the refused command reached the WMI broker and ran"
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_start_process_shell_execute_descendant_is_still_contained() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let pid_file = workspace.path().join("shell-execute-success.pid");
        let script = format!(
            "$grand = Start-Process -FilePath {} -ArgumentList '-NoProfile',\
             '-NonInteractive','-Command','Start-Sleep -Seconds 120' -PassThru; \
             Set-Content -LiteralPath {} -Value $grand.Id; exit 0",
            ps_literal(Path::new(powershell_program())),
            ps_literal(&pid_file)
        );
        let output = host
            .world_run(&script, &[], Some(30_000))
            .expect("powershell runs");
        assert_eq!(output.exit_code, 0, "stderr: {}", output.stderr);
        let pid = wait_for_grandchild_pid(&pid_file);
        assert!(
            wait_until_gone(pid),
            "Start-Process/ShellExecuteEx grandchild {pid} survived a successful `world.run`"
        );
    }

    /// A PowerShell single-quoted literal for `value` (`'` is doubled).
    #[cfg(windows)]
    fn ps_literal(value: &Path) -> String {
        format!("'{}'", value.display().to_string().replace('\'', "''"))
    }

    /// A script whose **first** statement starts a grandchild (a second
    /// PowerShell sleeping for two minutes) and records its PID; only then does
    /// it run `tail`.
    ///
    /// `-NoNewWindow` keeps `Start-Process` on `CreateProcess`, so the grandchild
    /// inherits the job like any other descendant (and inherits the capture
    /// pipes, so a failed job kill would block the reader joins). Spawning it
    /// before any other work is what catches a post-spawn job assignment: the
    /// child cannot have created it unless it was resumed first. The long sleep
    /// bounds a failed containment test instead of letting the capture join
    /// hang.
    #[cfg(windows)]
    fn grandchild_script(pid_file: &Path, tail: &str) -> String {
        format!(
            "$grand = Start-Process -FilePath {} -ArgumentList '-NoProfile',\
             '-NonInteractive','-Command','Start-Sleep -Seconds 120' -NoNewWindow -PassThru; \
             Set-Content -LiteralPath {} -Value $grand.Id; \
             {tail}",
            ps_literal(Path::new(powershell_program())),
            ps_literal(pid_file)
        )
    }

    #[cfg(windows)]
    fn process_alive(pid: u32) -> bool {
        let output = skarn_core::hidden_std_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(Stdio::null())
            .output()
            .expect("tasklist runs");
        String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
    }

    /// Wait (bounded) for the grandchild's sentinel file and return its PID.
    #[cfg(windows)]
    fn wait_for_grandchild_pid(pid_file: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = fs::read_to_string(pid_file) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "the grandchild never wrote its PID to {pid_file:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Bounded poll: is `pid` gone by now?
    #[cfg(windows)]
    fn wait_until_gone(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        !process_alive(pid)
    }

    #[test]
    #[cfg(windows)]
    fn world_run_success_kills_leftover_descendants() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let pid_file = workspace.path().join("grandchild-success.pid");
        let output = host
            .world_run(&grandchild_script(&pid_file, "exit 0"), &[], Some(30_000))
            .expect("powershell runs");
        assert_eq!(output.exit_code, 0, "stderr: {}", output.stderr);
        let pid = wait_for_grandchild_pid(&pid_file);
        assert!(
            wait_until_gone(pid),
            "grandchild {pid} survived a successful `world.run`"
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_timeout_kills_detached_grandchildren() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let pid_file = workspace.path().join("grandchild-timeout.pid");
        let started = Instant::now();
        let error = host
            .world_run(
                &grandchild_script(&pid_file, "Start-Sleep -Seconds 60"),
                &[],
                Some(12_000),
            )
            .expect_err("times out");
        assert!(
            error.message.contains("timed out"),
            "unexpected error: {error}"
        );
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the run did not return promptly, so a descendant held the capture pipes: {:?}",
            started.elapsed()
        );
        let pid = wait_for_grandchild_pid(&pid_file);
        assert!(
            wait_until_gone(pid),
            "grandchild {pid} survived the timeout kill"
        );
    }

    #[test]
    #[cfg(windows)]
    fn world_run_cancel_kills_detached_grandchildren() {
        let workspace = tempfile::tempdir().expect("workspace");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());
        let pid_file = workspace.path().join("grandchild-cancel.pid");
        let script = grandchild_script(&pid_file, "Start-Sleep -Seconds 60");
        let runner = {
            let host = Arc::clone(&host);
            std::thread::spawn(move || host.world_run(&script, &[], Some(30_000)))
        };
        let pid = wait_for_grandchild_pid(&pid_file);
        host.cancel();
        let error = runner
            .join()
            .expect("world.run thread")
            .expect_err("cancelled");
        assert!(
            error.message.contains("cancelled"),
            "unexpected error: {error}"
        );
        assert!(
            wait_until_gone(pid),
            "grandchild {pid} survived the cancel kill"
        );
    }

    #[test]
    fn ask_uses_the_injected_chat_and_keeps_per_agent_conversations() {
        let workspace = tempfile::tempdir().expect("workspace");
        let calls: Arc<Mutex<Vec<Vec<ChatMessage>>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_models: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let chat = {
            let calls = Arc::clone(&calls);
            let seen_models = Arc::clone(&seen_models);
            move |model: &str, messages: &[ChatMessage]| {
                calls.lock().expect("calls").push(messages.to_vec());
                seen_models.lock().expect("models").push(model.to_owned());
                Ok("{\"ok\":true}".to_owned())
            }
        };
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config().with_chat(chat));

        assert_eq!(
            host.ask("reviewer", Some("terse"), "Review the plan")
                .expect("first ask"),
            json!({ "ok": true })
        );
        assert_eq!(
            host.ask("reviewer", None, "Now the code")
                .expect("second ask"),
            json!({ "ok": true })
        );
        assert_eq!(
            host.ask("writer", None, "Draft the summary")
                .expect("third ask"),
            json!({ "ok": true })
        );

        let calls = calls.lock().expect("calls");
        assert_eq!(calls.len(), 3);
        assert_eq!(
            seen_models.lock().expect("models").as_slice(),
            ["test-model", "test-model", "test-model"]
        );

        // First call: system + user only.
        assert_eq!(calls[0].len(), 2);
        assert_eq!(calls[0][0].role, Role::System);
        assert!(
            calls[0][0].content.contains("read-only"),
            "system prompt names the role: {}",
            calls[0][0].content
        );
        assert!(
            calls[0][0]
                .content
                .contains(&host.workspace_root().display().to_string()),
            "system prompt names the workspace"
        );
        assert!(calls[0][0].content.contains("`reviewer`"));
        assert!(calls[0][0].content.contains("terse"));
        assert_eq!(calls[0][1].content, "Review the plan");

        // Second call on the same identity sees the whole exchange.
        assert_eq!(calls[1].len(), 4);
        assert_eq!(calls[1][2].role, Role::Assistant);
        assert_eq!(calls[1][2].content, "{\"ok\":true}");
        assert_eq!(calls[1][3].content, "Now the code");

        // A different agent starts its own conversation.
        assert_eq!(calls[2].len(), 2);
        assert!(calls[2][0].content.contains("`writer`"));
        drop(calls);

        assert_eq!(
            host.conversation("reviewer").expect("stored").len(),
            5,
            "system, user, assistant, user, assistant"
        );
        assert_eq!(host.conversation("writer").expect("stored").len(), 3);
        assert!(host.conversation("nobody").is_none());
    }

    #[test]
    fn ask_includes_the_schema_and_rejects_bad_answers() {
        let workspace = tempfile::tempdir().expect("workspace");
        let prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let chat = {
            let prompts = Arc::clone(&prompts);
            move |_model: &str, messages: &[ChatMessage]| {
                prompts
                    .lock()
                    .expect("prompts")
                    .push(messages.last().expect("user message").content.clone());
                Ok("```json\n{\"findings\":[]}\n```".to_owned())
            }
        };
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config().with_chat(chat));
        let schema = json!({
            "type": "object",
            "required": ["findings"],
            "properties": { "findings": { "type": "array" } }
        });
        let answer = host
            .ask_with_schema("reviewer", None, "Find issues", Some(&schema))
            .expect("fenced JSON is accepted");
        assert_eq!(answer, json!({ "findings": [] }));

        let last = prompts.lock().expect("prompts")[0].clone();
        assert!(last.contains("Find issues"));
        assert!(
            last.contains("\"findings\""),
            "schema reached the model: {last}"
        );

        let chat = |_model: &str, _messages: &[ChatMessage]| Ok("I could not do that.".to_owned());
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config().with_chat(chat));
        let error = host
            .ask("reviewer", None, "Find issues")
            .expect_err("prose is not JSON");
        assert!(error.message.contains("not JSON"), "{error}");
    }

    #[test]
    fn ask_rejects_empty_missions_and_empty_agent_names() {
        let workspace = tempfile::tempdir().expect("workspace");
        let calls = Arc::new(AtomicUsize::new(0));
        let chat = {
            let calls = Arc::clone(&calls);
            move |_model: &str, _messages: &[ChatMessage]| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("{\"ok\":true}".to_owned())
            }
        };
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config().with_chat(chat));

        for instructions in ["", "   \n\t"] {
            let error = host
                .ask("reviewer", None, instructions)
                .expect_err("empty mission");
            assert!(error.message.contains("non-empty instructions"), "{error}");
        }
        let error = host
            .ask("  ", None, "Do something")
            .expect_err("empty agent");
        assert!(error.message.contains("non-empty agent name"), "{error}");
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "the model was never called"
        );
    }

    #[test]
    fn cancel_is_checked_before_ask_and_world_run() {
        let workspace = tempfile::tempdir().expect("workspace");
        let calls = Arc::new(AtomicUsize::new(0));
        let chat = {
            let calls = Arc::clone(&calls);
            move |_model: &str, _messages: &[ChatMessage]| {
                calls.fetch_add(1, Ordering::SeqCst);
                Ok("{\"ok\":true}".to_owned())
            }
        };
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config().with_chat(chat));
        assert!(!host.is_cancelled());
        host.cancel();
        assert!(host.is_cancelled());

        assert!(host.ask("reviewer", None, "Do it").is_err());
        assert!(host.world_run("Write-Output hi", &[], Some(1_000)).is_err());
        assert!(host.files_read("anything").is_err());
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn reports_artifacts_logs_and_cost_are_collected() {
        let workspace = tempfile::tempdir().expect("workspace");
        write_file(workspace.path(), "src/lib.rs", "fn main() {}\n");
        let host = WorkflowHost::new(workspace.path().to_path_buf(), config());

        host.report(&json!({ "step": 1 }), None)
            .expect("report one");
        host.report(&json!({ "step": 2 }), Some("summary"))
            .expect("report two");
        host.artifact_markdown("summary", Some("Summary"), "# Done")
            .expect("markdown artifact");
        host.artifact_file("source", None, "src/lib.rs")
            .expect("file artifact");
        host.log("first line");
        host.log("second line");
        host.add_cost_usd(0.25);
        host.add_cost_usd(0.5);

        let reports = host.reports();
        assert_eq!(reports.len(), 2);
        assert_eq!(reports[0].index, 1);
        assert_eq!(reports[1].index, 2);
        assert_eq!(reports[1].artifact_id.as_deref(), Some("summary"));

        let artifacts = host.artifacts();
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[0].id, "summary");
        assert_eq!(
            artifacts[0].content,
            ArtifactContent::Markdown("# Done".to_owned())
        );
        assert_eq!(
            artifacts[1].content,
            ArtifactContent::File("src/lib.rs".to_owned())
        );

        assert_eq!(host.logs(), vec!["first line", "second line"]);
        assert!((host.cost_usd() - 0.75).abs() < f64::EPSILON);

        let duplicate = host
            .artifact_markdown("summary", None, "# Again")
            .expect_err("duplicate id");
        assert!(duplicate.message.contains("already used"), "{duplicate}");

        let escape = host
            .artifact_file("outside", None, "../outside.txt")
            .expect_err("escaping artifact path");
        assert!(escape.message.contains("workspace-relative"), "{escape}");
    }

    #[test]
    fn max_concurrency_serializes_asks() {
        let workspace = tempfile::tempdir().expect("workspace");
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let chat = {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            move |_model: &str, _messages: &[ChatMessage]| {
                let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(now, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(60));
                active.fetch_sub(1, Ordering::SeqCst);
                Ok("{\"ok\":true}".to_owned())
            }
        };
        let host = WorkflowHost::new(
            workspace.path().to_path_buf(),
            config().with_chat(chat).with_max_concurrency(1),
        );

        std::thread::scope(|scope| {
            for index in 0..3 {
                let worker = Arc::clone(&host);
                scope.spawn(move || {
                    worker
                        .ask(&format!("agent-{index}"), None, "Go")
                        .expect("ask completes");
                });
            }
        });
        assert_eq!(peak.load(Ordering::SeqCst), 1);
    }
}
