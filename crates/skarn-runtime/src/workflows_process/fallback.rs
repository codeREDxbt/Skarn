use super::JobAudit;
use skarn_workflow::HostError;
use std::{ffi::OsString, path::Path};

/// Placeholder that keeps `world.run` fail-closed on every other host.
pub struct WorldProcess(());

impl WorldProcess {
    /// Always fails: this host cannot contain a descendant process tree.
    pub fn spawn(
        _program: &str,
        _args: &[String],
        _cwd: &Path,
        _environment: &[(&str, OsString)],
    ) -> Result<Self, HostError> {
        Err(HostError::new(
            "`world.run` process containment needs a Windows Job Object; this host cannot \
             guarantee that descendant processes are killed, so the command was stopped",
        ))
    }

    pub(crate) fn capture_available(
        &mut self,
        _stdout: &mut Vec<u8>,
        _stderr: &mut Vec<u8>,
        _budget: &mut usize,
    ) -> Result<bool, HostError> {
        Ok(false)
    }

    pub fn try_wait(&mut self) -> Result<Option<u32>, HostError> {
        Err(HostError::new(
            "`world.run` process containment needs a Windows Job Object",
        ))
    }

    pub fn terminate_job(&self) -> Result<(), HostError> {
        Ok(())
    }

    /// Always fails: this host never spawned a job.
    pub fn audit(&self) -> Result<JobAudit, HostError> {
        Err(HostError::new(
            "`world.run` process containment needs a Windows Job Object",
        ))
    }

    pub fn kill_and_reap(&mut self) {}
}
