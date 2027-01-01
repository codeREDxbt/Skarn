//! Windows containment for one `world.run` process tree.
//!
//! `workflows_host::WorkflowHost::world_run_inner` needs the whole descendant
//! tree of its PowerShell child to die with the run. `std::process::Command`
//! cannot guarantee that: it returns only after `CreateProcessW` has already
//! resumed the child, so a grandchild started in the interval before
//! `AssignProcessToJobObject` escapes the job. This module owns the spawn path
//! instead and closes that window:
//!
//! 1. create the unnamed Job Object and set `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`;
//! 2. create the stdin NUL device, the stdout/stderr pipes and the
//!    handle-inheritance list;
//! 3. `CreateProcessW` with `CREATE_SUSPENDED | CREATE_NO_WINDOW`: the child
//!    exists, owns its pipes, but has not executed one instruction;
//! 4. `AssignProcessToJobObject` while the child is still suspended;
//! 5. `ResumeThread`, and only after the assignment succeeded.
//!
//! Any failure in steps 1-5 terminates the child and closes the job; a child is
//! never resumed uncontained. Windows puts every later descendant into the same
//! job, and the job does not grant `JOB_OBJECT_LIMIT_BREAKAWAY_OK`, so the tree
//! cannot leave it. The caller keeps the returned [`WorldProcess`] alive for the
//! whole wait/capture path and calls [`WorldProcess::terminate_job`] before the
//! direct-child kill and before the capture joins.
//!
//! Handle lifetime is RAII: job, process, thread, pipe and NUL handles all
//! close on every path. `JobHandle`'s `Drop` calls `TerminateJobObject` and then
//! `CloseHandle`, so an early return cannot leak a job handle or leave a
//! descendant behind.
//!
//! The environment block is built only from the caller's allowlist (never the
//! ambient environment), stdin is the NUL device, stdout and stderr are separate
//! pipes, and the command line uses the same quoting rules as
//! `std::process::Command`, so `workflow_command::invocation`'s argument
//! encoding crosses the boundary unchanged.
//!
//! # Failure policy
//!
//! A job that cannot be created, configured, assigned, or resumed is a typed
//! [`HostError`] and `world_run` fails: running the command without containment
//! would silently leave grandchildren behind, which this gate does not allow.
//! `AssignProcessToJobObject` can fail with `ERROR_ACCESS_DENIED` when the
//! Skarn process already sits in a restrictive Job Object that rejects nested
//! jobs; that case gets its own message instead of a generic one.
//!
//! After the run the caller kills the job and reads its membership back
//! ([`WorldProcess::audit`]): a job that still lists a process fails the run
//! instead of reporting success with debris.
//!
//! # What the job does not cover
//!
//! A process created by an out-of-process Windows broker is not a
//! `CreateProcess` descendant of the child, is never a job member, and cannot
//! be seen by the job audit. This is reproduced by the `wmi` test below: the
//! WMI service creates the process outside the job and it survives the job
//! kill. The same shape applies to Task Scheduler and Explorer. Two limits
//! remain, stated exactly:
//!
//! * `workflow_broker::refusal` refuses the known broker launch forms in the
//!   confirmed command text before PowerShell is spawned, so those commands do
//!   not run at all. That scan is a policy, not a security boundary: it does
//!   not inspect `world.run` arguments (data), so a confirmed interpreter
//!   (`powershell`, `pwsh`, `cmd`) can carry broker code as an argument, and
//!   obfuscated PowerShell can spell a broker token differently. Such a
//!   process still escapes.
//! * `Start-Process` without `-NoNewWindow` uses `ShellExecuteEx`. For an
//!   executable that path is still a `CreateProcess` descendant and stays in
//!   the job (test-covered); a document association handled by a shell broker
//!   may not be. Use `-NoNewWindow` or a direct executable command when the
//!   distinction matters.

#[cfg(not(windows))]
mod fallback;
#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
mod windows_handles;

#[cfg(windows)]
pub use windows::WorldProcess;

#[cfg(not(windows))]
pub use fallback::WorldProcess;

/// One read-back of the Job Object's membership after a run.
///
/// `active` is the process id list Windows still reports as assigned to the
/// job. `total_created` is the job's lifetime process count. A stopped tree
/// must leave `active` empty; [`crate::workflows_host`] fails the run when it
/// does not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobAudit {
    /// Process ids still assigned to the job.
    pub active: Vec<u32>,
    /// Every process that was ever assigned to the job.
    pub total_created: u32,
}

#[cfg(windows)]
pub(crate) use windows::ProcessTree;

#[cfg(not(windows))]
#[allow(unused_imports)] // the terminal stub needs no job object
pub(crate) use fallback::ProcessTree;
