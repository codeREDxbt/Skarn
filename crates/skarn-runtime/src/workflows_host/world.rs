//! `world.run` execution under job-object containment for [`WorkflowHost`].

use std::{
    ffi::OsString,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use skarn_workflow::{CommandOutput, HostError};

use crate::workflows_process::WorldProcess;

use super::{
    cancelled_error,
    config::ALLOWED_ENV_VARS,
    process::{
        audit_quiet_job, decode_process_text, join_capture, merge_containment, powershell_program,
        spawn_capture, stop_process_tree, with_containment,
    },
    WorkflowHost,
};

// Centralize error redaction at every public Host boundary, including errors
// from free path/glob helpers and child stderr, not just network errors.
impl WorkflowHost {
    pub(super) fn world_run_inner(
        &self,
        cmd: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, HostError> {
        self.ensure_running()?;
        if cmd.trim().is_empty() {
            return Err(HostError::new("`world.run` needs a command"));
        }
        // Refuse known broker launch forms before PowerShell exists. Scan both
        // command text and runtime arguments before a broker can escape this job.
        if let Some(refusal) = crate::workflow_broker::refusal_in_parts(cmd, args) {
            return Err(HostError::new(refusal));
        }

        let program = powershell_program();
        // PowerShell reparses arguments after `-Command` as code. Keep the
        // confirmed command as code, but encode runtime arguments as data.
        let script = crate::workflow_command::invocation(cmd, args).map_err(HostError::new)?;
        let arguments = [
            "-NoProfile".to_owned(),
            "-NonInteractive".to_owned(),
            "-Command".to_owned(),
            script,
        ];
        // The child gets exactly the allowlist, never the ambient environment
        // (and therefore never the gateway key).
        let environment: Vec<(&str, OsString)> = ALLOWED_ENV_VARS
            .iter()
            .filter_map(|name| std::env::var_os(name).map(|value| (*name, value)))
            .collect();
        // `WorldProcess::spawn` creates the job first and starts the child
        // suspended. It returns only after the child is assigned to the job and
        // resumed, so every descendant of this child is contained.
        let mut child = WorldProcess::spawn(program, &arguments, &self.root, &environment)
            .map_err(|err| {
                HostError::new(format!(
                    "cannot start PowerShell (`{program}`) for `world.run`: {}",
                    err.message
                ))
            })?;
        let budget = Arc::new(Mutex::new(self.config.max_output_bytes));
        let stdout_reader = child
            .take_stdout()
            .map(|pipe| spawn_capture(pipe, Arc::clone(&budget)));
        let stderr_reader = child.take_stderr().map(|pipe| spawn_capture(pipe, budget));

        let timeout = Duration::from_millis(timeout_ms.unwrap_or(self.config.default_timeout_ms));
        let started = Instant::now();
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(err) => {
                    // The wait itself failed, so the child's state is unknown:
                    // terminate the job, then fall back to the direct kill.
                    let containment = stop_process_tree(&mut child);
                    join_capture(stdout_reader);
                    join_capture(stderr_reader);
                    return Err(with_containment(
                        format!("cannot wait for `{cmd}`: {}", err.message),
                        containment,
                    ));
                }
            }
            if self.is_cancelled() {
                let containment = stop_process_tree(&mut child);
                join_capture(stdout_reader);
                join_capture(stderr_reader);
                return Err(with_containment(cancelled_error().message, containment));
            }
            if started.elapsed() >= timeout {
                let containment = stop_process_tree(&mut child);
                join_capture(stdout_reader);
                join_capture(stderr_reader);
                return Err(with_containment(
                    format!(
                        "`{cmd}` timed out after {} ms (the process tree was killed)",
                        timeout.as_millis()
                    ),
                    containment,
                ));
            }
            std::thread::sleep(Duration::from_millis(10));
        };

        // The direct child is gone; kill anything it left behind *before* the
        // capture joins, so a grandchild holding the inherited pipes cannot
        // block the run. The job handle stays open until both readers are done.
        let containment = child.terminate_job().err();
        // Membership is read back after every cleanup attempt. A non-empty job
        // is a containment failure, not a successful command with debris.
        if containment.is_some() {
            child.kill_and_reap();
        }
        let containment = merge_containment(containment, audit_quiet_job(&child));
        if containment.is_some() {
            // The audit (or the kill) failed. Reap the direct child so the
            // capture readers cannot block on its handles.
            child.kill_and_reap();
        }
        let stdout = join_capture(stdout_reader).unwrap_or_default();
        let stderr = join_capture(stderr_reader).unwrap_or_default();
        if let Some(error) = containment {
            // Containment is authoritative: a successful command whose leftover
            // tree could not be killed is a failure, not a success with debris.
            return Err(error);
        }
        Ok(CommandOutput {
            exit_code: status as i32,
            stdout: decode_process_text(&stdout),
            stderr: decode_process_text(&stderr),
        })
    }
}
