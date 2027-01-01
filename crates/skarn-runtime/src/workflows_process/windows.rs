//! The raw Win32 calls. Every `unsafe` block here is a documented FFI call
//! whose handle and pointer preconditions are established by the owning
//! struct or by the enclosing spawn step.

use super::windows_handles::{
    AttributeList, JobHandle, OwnedHandle, ProcessHandle, StdioHandles, JOB_EXIT_CODE,
};
use super::JobAudit;
use skarn_workflow::HostError;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, RawHandle},
    },
    path::{Path, PathBuf},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{ERROR_BROKEN_PIPE, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Pipes::PeekNamedPipe,
    System::Threading::{
        CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject,
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
        EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION, STARTF_USESTDHANDLES, STARTUPINFOEXW,
    },
};

// Only the containment assertions in tests query another process's job.
#[cfg(test)]
use windows_sys::Win32::{
    System::JobObjects::IsProcessInJob,
    System::Threading::{GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
};

/// The spawn-time assignment hook. Production passes
/// [`JobHandle::assign_raw`]; tests pass a failing call to prove the child
/// is terminated without ever being resumed.
type AssignFn<'a> = dyn Fn(HANDLE, HANDLE) -> Result<(), HostError> + 'a;

/// One contained `world.run` child plus the job that owns its tree.
///
/// `spawn` creates the job first, starts the child suspended, assigns it to
/// the job, and resumes it only after the assignment. The job handle stays
/// open while this value is alive, so descendants cannot outlive it.
pub struct WorldProcess {
    job: JobHandle,
    process: ProcessHandle,
    stdout: File,
    stderr: File,
}

impl WorldProcess {
    /// Spawn `program` suspended, contain it in a kill-on-close job, then
    /// resume it. `args` are passed as separate argv entries; `cwd` and
    /// `environment` replace the child's inherited values completely.
    pub fn spawn(
        program: &str,
        args: &[String],
        cwd: &Path,
        environment: &[(&str, OsString)],
    ) -> Result<Self, HostError> {
        spawn_with_assign(program, args, cwd, environment, &JobHandle::assign_raw)
    }

    pub(crate) fn capture_available(
        &mut self,
        stdout: &mut Vec<u8>,
        stderr: &mut Vec<u8>,
        budget: &mut usize,
    ) -> Result<bool, HostError> {
        let out = drain_pipe(&mut self.stdout, stdout, budget)?;
        let err = drain_pipe(&mut self.stderr, stderr, budget)?;
        Ok(out || err)
    }

    /// Poll for exit without blocking. `Ok(Some(code))` is the child's own
    /// exit code; it is never the job's synthetic code.
    pub fn try_wait(&mut self) -> Result<Option<u32>, HostError> {
        // SAFETY: `self.process` is a live process handle owned by this
        // value; a zero timeout polls without blocking.
        match unsafe { WaitForSingleObject(self.process.raw(), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0u32;
                // SAFETY: the process handle is valid and `code` is a live
                // `u32` out-parameter.
                if unsafe { GetExitCodeProcess(self.process.raw(), &mut code) } == 0 {
                    return Err(HostError::new(format!(
                        "cannot read the `world.run` child's exit code: {}",
                        io::Error::last_os_error()
                    )));
                }
                Ok(Some(code))
            }
            _ => Err(HostError::new(format!(
                "cannot wait for the `world.run` child: {}",
                io::Error::last_os_error()
            ))),
        }
    }

    /// Terminate every process still in the job.
    ///
    /// Call this on every exit path — normal exit, timeout, cancellation and
    /// a failed wait — before [`Self::kill_and_reap`] and before the capture
    /// joins. Calling it on an empty job succeeds.
    pub fn terminate_job(&self) -> Result<(), HostError> {
        self.job.terminate()
    }

    /// Read the job's current membership back.
    ///
    /// Call after [`Self::terminate_job`]. `active` must be empty before
    /// the run can be reported as successful; a non-empty list means at
    /// least one process the job owns is still alive.
    ///
    /// This sees job members only. A process a Windows broker created
    /// outside the job is not a member and cannot appear here; that is the
    /// documented residual, and why the host also refuses known broker
    /// launch forms before spawning.
    pub fn audit(&self) -> Result<JobAudit, HostError> {
        self.job.audit()
    }

    /// Kill and reap the direct child as the belt-and-braces fallback.
    ///
    /// The job kill above is authoritative; this only guarantees the direct
    /// handle is reaped even when the job termination call failed.
    pub fn kill_and_reap(&mut self) {
        terminate_and_wait(self.process.raw());
    }

    /// The Windows process id of the contained child.
    #[cfg(test)]
    pub(super) fn pid(&self) -> u32 {
        self.process.id()
    }

    /// Whether `pid` is currently a member of this child's job.
    ///
    /// Test-only proof that a grandchild spawned by the child itself was
    /// contained at creation time rather than killed after the fact.
    #[cfg(test)]
    pub(super) fn job_contains(&self, pid: u32) -> bool {
        // SAFETY: `OpenProcess` takes a plain access mask and process id;
        // the returned handle is checked before use. The job handle is the
        // live handle owned by this value.
        let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !super::windows_handles::valid(process) {
            return false;
        }
        let process = ProcessHandle(process);
        let mut member = 0i32;
        // SAFETY: both handles are valid for the call and `member` is a
        // live `BOOL` out-parameter.
        let ok = unsafe { IsProcessInJob(process.raw(), self.job.raw(), &mut member) };
        ok != 0 && member != 0
    }
}

/// One standalone kill-on-close Job Object for a child another module
/// spawned (the ConPTY terminal). It owns only the job, not the child
/// handle: the terminal keeps its own `portable-pty` child handle for
/// waiting, and the job is what makes a close a *tree* kill.
///
/// `assign` must run immediately after the spawn so the shell is a member
/// before it can start a descendant. A failed assignment fails the whole
/// create: the terminal backend kills the child instead of running it
/// uncontained, the same fail-closed rule `WorldProcess::spawn` follows.
pub(crate) struct ProcessTree {
    job: JobHandle,
}

impl ProcessTree {
    /// A fresh unnamed job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` set.
    pub(crate) fn create() -> Result<Self, HostError> {
        Ok(Self {
            job: JobHandle::create()?,
        })
    }

    /// Add a live child process (its process handle) to the job.
    pub(crate) fn assign(&self, process: RawHandle) -> Result<(), HostError> {
        JobHandle::assign_raw(self.job.raw(), process as HANDLE)
    }

    /// Terminate every process still in the job; an empty job succeeds.
    pub(crate) fn terminate(&self) -> Result<(), HostError> {
        self.job.terminate()
    }
}

// SAFETY: a Job Object handle is a kernel object handle, not thread-bound
// state. `AssignProcessToJobObject`, `TerminateJobObject` and `CloseHandle`
// are valid from any thread, the job is immutable after `create`, and the
// only mutable access is the handle release in `JobHandle::drop` (which
// runs exactly once, when the last owner is dropped). Sharing `&self`
// across threads only ever issues those documented, serialize-in-the-OS
// calls.
unsafe impl Send for ProcessTree {}
unsafe impl Sync for ProcessTree {}

/// The read end has one owner. Only read bytes already in the pipe, so an
/// inherited writer cannot stall teardown. A fixed snapshot lets a continuous
/// writer reach the next timeout check even after exhausting the shared cap.
pub(super) fn drain_pipe(
    pipe: &mut File,
    captured: &mut Vec<u8>,
    budget: &mut usize,
) -> Result<bool, HostError> {
    let mut available = 0;
    // SAFETY: the pipe is live, available is writable, and no buffer is requested.
    if unsafe {
        PeekNamedPipe(
            pipe.as_raw_handle(),
            ptr::null_mut(),
            0,
            ptr::null_mut(),
            &mut available,
            ptr::null_mut(),
        )
    } == 0
    {
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(ERROR_BROKEN_PIPE as i32) {
            return Ok(false);
        }
        return Err(HostError::new(format!(
            "cannot inspect command output: {error}"
        )));
    }
    let mut remaining = available as usize;
    let mut chunk = [0; 8192];
    while remaining > 0 {
        let size = remaining.min(chunk.len());
        pipe.read_exact(&mut chunk[..size])
            .map_err(|error| HostError::new(format!("cannot read command output: {error}")))?;
        let take = size.min(*budget);
        captured.extend_from_slice(&chunk[..take]);
        *budget -= take;
        remaining -= size;
    }
    Ok(available != 0)
}

/// The real spawn path; `assign` exists so a test can force the assignment
/// step to fail without weakening the production call.
pub(super) fn spawn_with_assign(
    program: &str,
    args: &[String],
    cwd: &Path,
    environment: &[(&str, OsString)],
    assign: &AssignFn<'_>,
) -> Result<WorldProcess, HostError> {
    let application = resolve_program(program)?;
    // The job exists before the process does, so there is no instant at
    // which a live child has no job to be assigned to.
    let job = JobHandle::create()?;
    let stdio = StdioHandles::create()?;

    let mut command_line = command_line(application.as_os_str(), args);
    let environment_block = environment_block(environment);
    let current_directory = current_directory(cwd);
    let application: Vec<u16> = application
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    // The handle values must outlive both `UpdateProcThreadAttribute` and
    // `CreateProcessW`, so keep the array in this frame.
    let child_handles = stdio.child_handles();
    let attributes = AttributeList::new(&child_handles)?;

    let mut startup = STARTUPINFOEXW::default();
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = stdio.nul.raw();
    startup.StartupInfo.hStdOutput = stdio.out_write.raw();
    startup.StartupInfo.hStdError = stdio.err_write.raw();
    startup.lpAttributeList = attributes.raw();

    let mut process_info = PROCESS_INFORMATION::default();
    // SAFETY: every pointer is valid for the duration of the call and lives
    // in this frame: the mutable command-line, NUL-terminated application,
    // environment and current-directory buffers, the extended startup info
    // with its initialized attribute list, and the writable process-info
    // out-parameter. The attribute list restricts inheritance to the three
    // standard handles above, so no other inheritable handle leaks in.
    let created = unsafe {
        CreateProcessW(
            application.as_ptr(),
            command_line.as_mut_ptr(),
            ptr::null(),
            ptr::null(),
            1,
            CREATE_SUSPENDED
                | CREATE_NO_WINDOW
                | EXTENDED_STARTUPINFO_PRESENT
                | CREATE_UNICODE_ENVIRONMENT,
            environment_block.as_ptr().cast(),
            current_directory.as_ptr(),
            &startup.StartupInfo,
            &mut process_info,
        )
    };
    if created == 0 {
        return Err(HostError::new(format!(
            "cannot create the suspended `world.run` PowerShell child (`{program}`): {}",
            io::Error::last_os_error()
        )));
    }
    // SAFETY: on success `CreateProcessW` returned two distinct owned
    // handles. Each wrapper below takes one and closes it exactly once.
    let process = ProcessHandle(process_info.hProcess);
    let thread = OwnedHandle(process_info.hThread);

    // The child is suspended, so no descendant can exist yet. Assignment is
    // therefore atomic with respect to "before the child executes".
    if let Err(error) = assign(job.raw(), process.raw()) {
        // Never resume an uncontained child: terminate and reap it, then
        // let the job and pipe handles close on the way out.
        terminate_and_wait(process.raw());
        return Err(error);
    }

    // SAFETY: `thread` is the live primary thread handle returned by
    // CreateProcessW for the suspended child.
    if unsafe { ResumeThread(thread.raw()) } == u32::MAX {
        let error = io::Error::last_os_error();
        terminate_and_wait(process.raw());
        return Err(HostError::new(format!(
            "cannot resume the contained `world.run` child: {error}; the child was \
             terminated without running"
        )));
    }
    drop(thread);

    let stdout = stdio.out_read.into_file();
    let stderr = stdio.err_read.into_file();
    // `stdio` now drops its write and NUL ends, so the capture readers see
    // EOF when the last descendant holding an inherited pipe exits.
    Ok(WorldProcess {
        job,
        process,
        stdout,
        stderr,
    })
}

/// Resolve a bare program name against `PATH` before `CreateProcessW`.
///
/// Passing the resolved path as `lpApplicationName` keeps the search order
/// identical to `std::process::Command` (which does not search the current
/// directory); leaving it null would add the parent's working directory to
/// the search and let a planted `pwsh.exe` win.
fn resolve_program(program: &str) -> Result<PathBuf, HostError> {
    let path = Path::new(program);
    if path.is_absolute() || program.contains(['\\', '/']) {
        return Ok(path.to_path_buf());
    }
    let mut searched = false;
    if let Some(directories) = std::env::var_os("PATH") {
        for directory in std::env::split_paths(&directories) {
            let candidate = directory.join(program);
            if candidate.is_file() {
                return Ok(candidate);
            }
            let candidate = directory.join(format!("{program}.exe"));
            if candidate.is_file() {
                return Ok(candidate);
            }
            searched = true;
        }
    }
    Err(HostError::new(if searched {
        format!("cannot find `{program}` on PATH")
    } else {
        format!("cannot find `{program}` because PATH is not set")
    }))
}

/// The child's NUL-terminated working directory.
///
/// `Path::canonicalize` (and therefore the host's workspace root) returns
/// the `\\?\` verbatim form on Windows. Passing that form to
/// `CreateProcessW` makes PowerShell report `Microsoft.PowerShell.Core\
/// FileSystem::\\?\…` from `(Get-Location).Path`, whereas
/// `std::process::Command` passes the plain form. Strip the prefix (and map
/// `\\?\UNC\` back to `\\`) so `world.run` keeps the previous behaviour.
pub(super) fn current_directory(cwd: &Path) -> Vec<u16> {
    const BACKSLASH: u16 = b'\\' as u16;
    let mut units: Vec<u16> = cwd.as_os_str().encode_wide().collect();
    let verbatim = [BACKSLASH, BACKSLASH, u16::from(b'?'), BACKSLASH];
    if units.starts_with(&verbatim) {
        let unc = [u16::from(b'U'), u16::from(b'N'), u16::from(b'C'), BACKSLASH];
        if units[verbatim.len()..].starts_with(&unc) {
            let mut normalized = vec![BACKSLASH; 2];
            normalized.extend_from_slice(&units[verbatim.len() + unc.len()..]);
            units = normalized;
        } else {
            units.drain(..verbatim.len());
        }
    }
    units.push(0);
    units
}

/// Terminate a suspended (or just-failed) child and wait for it to be gone.
fn terminate_and_wait(process: HANDLE) {
    // SAFETY: `process` is a live process handle owned by the caller for
    // this call. Failures are possible when the process already exited and
    // are intentionally ignored; the caller reports its own error.
    unsafe {
        TerminateProcess(process, JOB_EXIT_CODE);
        // The caller audits job membership. Bound this fallback even if termination fails.
        WaitForSingleObject(process, 2_000);
    }
}

/// A Windows command line that round-trips through `CommandLineToArgvW`,
/// using the same quoting rules as `std::process::Command`.
fn command_line(program: &OsStr, args: &[String]) -> Vec<u16> {
    let mut line = Vec::new();
    push_quoted(&mut line, program);
    for argument in args {
        line.push(u16::from(b' '));
        push_quoted(&mut line, OsStr::new(argument));
    }
    line.push(0);
    line
}

fn push_quoted(line: &mut Vec<u16>, argument: &OsStr) {
    const SPACE: u16 = b' ' as u16;
    const TAB: u16 = b'\t' as u16;
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;

    let units: Vec<u16> = argument.encode_wide().collect();
    let needs_quotes = units.is_empty()
        || units
            .iter()
            .any(|unit| matches!(*unit, SPACE | TAB | QUOTE | 10 | 11 | 13));
    if !needs_quotes {
        line.extend_from_slice(&units);
        return;
    }
    line.push(QUOTE);
    let mut backslashes = 0usize;
    for unit in units {
        if unit == BACKSLASH {
            backslashes += 1;
            continue;
        }
        if unit == QUOTE {
            // 2n+1 backslashes: n literal ones plus one escaping the quote.
            line.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2 + 1));
        } else {
            line.extend(std::iter::repeat_n(BACKSLASH, backslashes));
        }
        line.push(unit);
        backslashes = 0;
    }
    // Trailing backslashes precede the closing quote and must be doubled.
    line.extend(std::iter::repeat_n(BACKSLASH, backslashes * 2));
    line.push(QUOTE);
}

/// A UTF-16, NUL-terminated, case-insensitively sorted environment block.
///
/// Only `environment` entries are present: the child never inherits the
/// parent's ambient environment (and therefore never the gateway key).
fn environment_block(environment: &[(&str, OsString)]) -> Vec<u16> {
    let mut entries: Vec<(&str, &OsString)> = environment.iter().map(|(n, v)| (*n, v)).collect();
    entries.sort_by_key(|(name, _value)| name.to_ascii_uppercase());
    let mut block = Vec::new();
    for (name, value) in entries {
        block.extend(name.encode_utf16());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// Test-only: `AssignProcessToJobObject` against a deliberately invalid job
/// handle, so the failure test drives the real Win32 error path.
#[cfg(test)]
pub(super) fn assign_against_invalid_job(process: HANDLE) -> Result<(), HostError> {
    JobHandle::assign_raw(ptr::null_mut(), process)
}

/// Test-only: the pid behind a raw process handle.
#[cfg(test)]
pub(super) fn raw_process_id(process: HANDLE) -> u32 {
    // SAFETY: the caller passes the live handle of a process it just
    // spawned; `GetProcessId` does not take ownership.
    unsafe { GetProcessId(process) }
}
