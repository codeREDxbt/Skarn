#[cfg(all(test, windows))]
mod cases {
    //! These tests make the child spawn its grandchild as its very first
    //! statement, so they fail if assignment ever happens after the child can
    //! execute.

    use super::super::{
        windows::{assign_against_invalid_job, raw_process_id, spawn_with_assign},
        WorldProcess,
    };
    use std::{
        ffi::OsString,
        fs,
        path::{Path, PathBuf},
        process::Stdio,
        sync::Mutex,
        time::{Duration, Instant},
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    #[test]
    fn capture_drains_both_pipes_without_waiting_for_open_writers() {
        use super::super::{windows::drain_pipe, windows_handles::StdioHandles};
        use std::io::Write;
        let pipes = StdioHandles::create().unwrap();
        let mut out = pipes.out_read.into_file();
        let mut err = pipes.err_read.into_file();
        let mut out_writer = pipes.out_write.into_file();
        let mut err_writer = pipes.err_write.into_file();
        out_writer.write_all(b"abc").unwrap();
        err_writer.write_all(b"defghi").unwrap();
        let mut budget = 5;
        let mut captured = Vec::new();
        assert!(drain_pipe(&mut out, &mut captured, &mut budget).unwrap());
        assert!(drain_pipe(&mut err, &mut captured, &mut budget).unwrap());
        assert_eq!(captured, b"abcde");
        assert_eq!(budget, 0);
        assert!(!drain_pipe(&mut err, &mut captured, &mut budget).unwrap());
        drop(err_writer);
        assert!(!drain_pipe(&mut err, &mut captured, &mut budget).unwrap());
    }

    fn powershell() -> &'static str {
        if skarn_core::hidden_std_command("pwsh")
            .args(["-NoProfile", "-Command", "exit 0"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
        {
            "pwsh"
        } else {
            "powershell"
        }
    }

    fn environment() -> Vec<(&'static str, OsString)> {
        [
            "PATH",
            "SystemRoot",
            "TEMP",
            "TMP",
            "APPDATA",
            "LOCALAPPDATA",
            "USERPROFILE",
        ]
        .into_iter()
        .filter_map(|name| std::env::var_os(name).map(|value| (name, value)))
        .collect()
    }

    fn args(script: &str) -> Vec<String> {
        vec![
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            script.to_owned(),
        ]
    }

    /// A PowerShell single-quoted literal for `value` (`'` is doubled).
    fn ps_literal(value: &Path) -> String {
        format!("'{}'", value.display().to_string().replace('\'', "''"))
    }

    fn wait_for_pid_file(path: &Path) -> u32 {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            if let Ok(text) = fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            assert!(
                Instant::now() < deadline,
                "the grandchild never wrote its PID to {path:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Non-panicking variant for the broker probe: WMI may be disabled on a
    /// host, in which case there is no broker attempt to reproduce.
    fn wait_for_pid_file_opt(path: &Path) -> Option<u32> {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(text) = fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return Some(pid);
                }
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Terminate a process the job does not own, for broker-test cleanup.
    fn terminate_outside_process(pid: u32) {
        // SAFETY: `OpenProcess` takes a plain access mask and process id; the
        // returned handle is checked and closed. `TerminateProcess` takes the
        // live handle and a plain exit code.
        unsafe {
            let handle = OpenProcess(
                PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            );
            if !handle.is_null() {
                TerminateProcess(handle, 1);
                windows_sys::Win32::Foundation::CloseHandle(handle);
            }
        }
    }

    fn process_alive(pid: u32) -> bool {
        let output = skarn_core::hidden_std_command("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH", "/FO", "CSV"])
            .stdin(Stdio::null())
            .output()
            .expect("tasklist runs");
        String::from_utf8_lossy(&output.stdout).contains(&format!("\"{pid}\""))
    }

    fn wait_until_gone(pid: u32) -> bool {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if !process_alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        !process_alive(pid)
    }

    /// The script's first statement starts a second PowerShell (a grandchild
    /// the direct-child kill cannot reach) and records its PID. Only then does
    /// it do anything else.
    fn grandchild_first_script(pid_file: &Path, tail: &str) -> String {
        format!(
            "$grand = Start-Process -FilePath {} -ArgumentList '-NoProfile',\
             '-NonInteractive','-Command','Start-Sleep -Seconds 120' -NoNewWindow -PassThru; \
             Set-Content -LiteralPath {} -Value $grand.Id; {tail}",
            ps_literal(Path::new(powershell())),
            ps_literal(pid_file)
        )
    }

    /// The same grandchild through `Start-Process`'s default `ShellExecuteEx`
    /// path (no `-NoNewWindow`). For an executable, Windows still creates it
    /// as a `CreateProcess` descendant, so it must stay in the job.
    fn shell_execute_grandchild_script(pid_file: &Path) -> String {
        format!(
            "$grand = Start-Process -FilePath {} -ArgumentList '-NoProfile',\
             '-NonInteractive','-Command','Start-Sleep -Seconds 120' -PassThru; \
             Set-Content -LiteralPath {} -Value $grand.Id; Start-Sleep -Seconds 120",
            ps_literal(Path::new(powershell())),
            ps_literal(pid_file)
        )
    }

    /// A grandchild created by the WMI service (`WmiPrvSE.exe`), not by the
    /// child. This is the broker escape: the process is outside the job, so
    /// neither the job kill nor the job audit can reach it.
    fn wmi_broker_script(pid_file: &Path) -> String {
        format!(
            "$cmd = '{} -NoProfile -Command \"Start-Sleep -Seconds 120\"'; \
             $r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create \
             -Arguments @{{CommandLine=$cmd}}; \
             Set-Content -LiteralPath {} -Value $r.ProcessId; Start-Sleep -Seconds 120",
            powershell(),
            ps_literal(pid_file)
        )
    }

    #[test]
    fn current_directory_drops_the_verbatim_prefix() {
        let units = super::super::windows::current_directory(Path::new(r"\\?\C:\work\repo"));
        let text = String::from_utf16(&units[..units.len() - 1]).expect("utf-16");
        assert_eq!(text, r"C:\work\repo");

        let units =
            super::super::windows::current_directory(Path::new(r"\\?\UNC\server\share\repo"));
        let text = String::from_utf16(&units[..units.len() - 1]).expect("utf-16");
        assert_eq!(text, r"\\server\share\repo");

        let units = super::super::windows::current_directory(Path::new(r"C:\plain\repo"));
        let text = String::from_utf16(&units[..units.len() - 1]).expect("utf-16");
        assert_eq!(text, r"C:\plain\repo");
    }

    #[test]
    fn child_spawned_grandchild_is_in_the_job_and_dies_with_it() {
        for attempt in 0..3 {
            let workspace = tempfile::tempdir().expect("workspace");
            let pid_file: PathBuf = workspace.path().join(format!("grandchild-{attempt}.pid"));
            let script = grandchild_first_script(&pid_file, "Start-Sleep -Seconds 120");
            let mut child = WorldProcess::spawn(
                powershell(),
                &args(&script),
                workspace.path(),
                &environment(),
            )
            .expect("suspended spawn and assignment succeed");
            let grandchild = wait_for_pid_file(&pid_file);
            assert!(
                child.job_contains(child.pid()),
                "attempt {attempt}: the child itself is not in its job"
            );
            assert!(
                child.job_contains(grandchild),
                "attempt {attempt}: grandchild {grandchild} spawned before assignment was in the \
                 job; the suspend window is open"
            );
            child.terminate_job().expect("job terminates");
            child.kill_and_reap();
            assert!(
                wait_until_gone(grandchild),
                "attempt {attempt}: grandchild {grandchild} survived the job termination"
            );
        }
    }

    #[test]
    fn start_process_shell_execute_grandchild_is_in_the_job_and_dies_with_it() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pid_file = workspace.path().join("shell-execute.pid");
        let script = shell_execute_grandchild_script(&pid_file);
        let mut child = WorldProcess::spawn(
            powershell(),
            &args(&script),
            workspace.path(),
            &environment(),
        )
        .expect("suspended spawn and assignment succeed");
        let grandchild = wait_for_pid_file(&pid_file);
        assert!(
            child.job_contains(grandchild),
            "grandchild {grandchild} spawned through Start-Process/ShellExecuteEx is not in the job"
        );
        child.terminate_job().expect("job terminates");
        child.kill_and_reap();
        assert!(
            wait_until_gone(grandchild),
            "grandchild {grandchild} survived the job termination"
        );
    }

    #[test]
    fn job_audit_lists_members_and_is_empty_after_the_kill() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pid_file = workspace.path().join("audit.pid");
        let script = grandchild_first_script(&pid_file, "Start-Sleep -Seconds 120");
        let mut child = WorldProcess::spawn(
            powershell(),
            &args(&script),
            workspace.path(),
            &environment(),
        )
        .expect("suspended spawn and assignment succeed");
        let grandchild = wait_for_pid_file(&pid_file);
        let direct = child.pid();

        let audit = child.audit().expect("job membership is readable");
        assert!(
            audit.active.contains(&direct),
            "audit {audit:?} lost the direct child {direct}"
        );
        assert!(
            audit.active.contains(&grandchild),
            "audit {audit:?} lost the contained grandchild {grandchild}"
        );
        assert!(
            audit.total_created >= 2,
            "audit {audit:?} did not count the created processes"
        );

        child.terminate_job().expect("job terminates");
        child.kill_and_reap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let audit = child
                .audit()
                .expect("job membership is readable after the kill");
            if audit.active.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "the job still lists {:?} after termination",
                audit.active
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(
            wait_until_gone(grandchild),
            "grandchild {grandchild} survived the job termination"
        );
    }

    #[test]
    fn broker_created_process_escapes_the_job_and_the_audit() {
        let workspace = tempfile::tempdir().expect("workspace");
        let pid_file = workspace.path().join("wmi-broker.pid");
        let script = wmi_broker_script(&pid_file);
        let mut child = WorldProcess::spawn(
            powershell(),
            &args(&script),
            workspace.path(),
            &environment(),
        )
        .expect("suspended spawn and assignment succeed");
        let Some(escaped) = wait_for_pid_file_opt(&pid_file) else {
            eprintln!("WMI process creation is unavailable on this host; broker probe skipped");
            child.terminate_job().expect("job terminates");
            child.kill_and_reap();
            return;
        };

        assert!(
            !child.job_contains(escaped),
            "WMI-created process {escaped} unexpectedly joined the job; the probe no longer \
             reproduces the broker escape"
        );
        let audit = child.audit().expect("job membership is readable");
        assert!(
            !audit.active.contains(&escaped),
            "the job audit claimed the out-of-job WMI process {escaped}: {audit:?}"
        );

        child.terminate_job().expect("job terminates");
        child.kill_and_reap();
        assert!(
            process_alive(escaped),
            "the broker-created process {escaped} was expected to survive the job kill (the \
             documented escape)"
        );
        terminate_outside_process(escaped);
        assert!(
            wait_until_gone(escaped),
            "the test could not clean up the escaped WMI process {escaped}"
        );
    }

    #[test]
    fn failed_assignment_never_resumes_the_child() {
        let workspace = tempfile::tempdir().expect("workspace");
        let sentinel = workspace.path().join("child-ran.txt");
        let script = format!(
            "Set-Content -LiteralPath {} -Value 'ran'",
            ps_literal(&sentinel)
        );
        let observed = Mutex::new(None);
        // Run the real `AssignProcessToJobObject` against an invalid job handle
        // so the failure is the Win32 failure, not a simulated one.
        let result = spawn_with_assign(
            powershell(),
            &args(&script),
            workspace.path(),
            &environment(),
            &|_job, process| {
                *observed.lock().expect("pid slot") = Some(raw_process_id(process));
                assign_against_invalid_job(process)
            },
        );
        let error = match result {
            Ok(_) => panic!("assignment failure must abort the spawn"),
            Err(error) => error,
        };
        assert!(
            error.message.contains("Job Object"),
            "unexpected error: {error}"
        );
        let pid = observed
            .into_inner()
            .expect("pid slot")
            .expect("pid recorded before assignment");
        assert!(
            !sentinel.exists(),
            "the child executed even though assignment failed"
        );
        assert!(
            wait_until_gone(pid),
            "child {pid} was left running after a failed assignment"
        );
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !sentinel.exists(),
            "the child ran after the failed assignment returned"
        );
    }
}
