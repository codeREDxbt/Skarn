use super::JobAudit;
use skarn_workflow::HostError;
use std::{ffi::OsString, fs::File, path::Path};

/// Placeholder that keeps `world.run` fail-closed on every other host.
#[allow(dead_code)] // constructed only by the Windows path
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

    pub fn take_stdout(&mut self) -> Option<File> {
        None
    }

    pub fn take_stderr(&mut self) -> Option<File> {
        None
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

/// No Job Object exists on this host, so the terminal backend refuses to
/// start a session it cannot contain.
#[allow(dead_code)] // constructed only by the Windows path
pub(crate) struct ProcessTree(());

#[allow(dead_code)] // used only by the Windows path
impl ProcessTree {
    pub(crate) fn create() -> Result<Self, HostError> {
        Err(HostError::new(
            "terminal process containment needs a Windows Job Object; this host cannot \
             guarantee that descendant processes are killed, so no session was started",
        ))
    }

    pub(crate) fn assign(&self, _process: *mut std::ffi::c_void) -> Result<(), HostError> {
        Err(HostError::new(
            "terminal process containment needs a Windows Job Object",
        ))
    }

    pub(crate) fn terminate(&self) -> Result<(), HostError> {
        Ok(())
    }
}
