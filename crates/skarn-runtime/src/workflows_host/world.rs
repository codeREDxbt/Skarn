//! `world.run` execution under job-object containment for [`WorkflowHost`].

use std::{
    ffi::OsString,
    time::{Duration, Instant},
};

use skarn_workflow::{CommandOutput, HostError};

use crate::workflows_process::WorldProcess;

use super::{
    cancelled_error,
    config::ALLOWED_ENV_VARS,
    process::{
        audit_quiet_job, decode_process_text, merge_containment, powershell_program,
        stop_process_tree, with_containment,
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
        let mut budget = self.config.max_output_bytes;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();

        let timeout = Duration::from_millis(timeout_ms.unwrap_or(self.config.default_timeout_ms));
        let started = Instant::now();
        let status = loop {
            // An unrelated Windows process may have inherited a writer.
            // Drain a snapshot of both pipes without waiting for EOF.
            let drained = child
                .capture_available(&mut stdout, &mut stderr, &mut budget)
                .map_err(|err| with_containment(err.message, stop_process_tree(&mut child)))?;
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => {}
                Err(err) => {
                    // The wait itself failed, so the child's state is unknown:
                    // terminate the job, then fall back to the direct kill.
                    let containment = stop_process_tree(&mut child);
                    return Err(with_containment(
                        format!("cannot wait for `{cmd}`: {}", err.message),
                        containment,
                    ));
                }
            }
            if self.is_cancelled() {
                let containment = stop_process_tree(&mut child);
                return Err(with_containment(cancelled_error().message, containment));
            }
            if started.elapsed() >= timeout {
                let containment = stop_process_tree(&mut child);
                return Err(with_containment(
                    format!(
                        "`{cmd}` timed out after {} ms (the process tree was killed)",
                        timeout.as_millis()
                    ),
                    containment,
                ));
            }
            if !drained {
                std::thread::sleep(Duration::from_millis(10));
            }
        };

        // Stop descendants before collecting the final buffered bytes.
        let containment = child.terminate_job().err();
        if let Some(error) = merge_containment(containment, audit_quiet_job(&child)) {
            return Err(error);
        }
        child.capture_available(&mut stdout, &mut stderr, &mut budget)?;
        Ok(CommandOutput {
            exit_code: status as i32,
            stdout: decode_process_text(&stdout),
            stderr: decode_process_text(&stderr),
        })
    }
}
