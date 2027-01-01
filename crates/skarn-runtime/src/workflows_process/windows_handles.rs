//! RAII kernel handle wrappers, stdio pipe setup, and process attribute
//! list management backing [`super::windows::WorldProcess`] and
//! [`super::windows::ProcessTree`].

use super::JobAudit;
use skarn_workflow::HostError;
use std::{
    fs::File,
    io,
    os::windows::io::{FromRawHandle, RawHandle},
    ptr,
};
use windows_sys::Win32::{
    Foundation::{
        CloseHandle, SetHandleInformation, GENERIC_READ, HANDLE, HANDLE_FLAG_INHERIT,
        INVALID_HANDLE_VALUE,
    },
    Security::SECURITY_ATTRIBUTES,
    Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    },
    System::{
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
            JobObjectBasicProcessIdList, JobObjectExtendedLimitInformation,
            QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
            JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_BASIC_PROCESS_ID_LIST,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        },
        Pipes::CreatePipe,
        Threading::{
            DeleteProcThreadAttributeList, InitializeProcThreadAttributeList,
            UpdateProcThreadAttribute, LPPROC_THREAD_ATTRIBUTE_LIST,
            PROC_THREAD_ATTRIBUTE_HANDLE_LIST,
        },
    },
};

#[cfg(test)]
use windows_sys::Win32::System::Threading::GetProcessId;

/// `ERROR_ACCESS_DENIED`: the child is already in a job that rejects nesting.
const ERROR_ACCESS_DENIED: i32 = 5;

/// Exit code the OS reports for processes this module terminates. They are
/// discarded: the caller either already read the direct child's own status
/// or returns a timeout/cancel error.
pub(super) const JOB_EXIT_CODE: u32 = 1;

/// Sole owner of one unnamed Job Object handle. Closing it is a tree kill
/// because the job carries `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`.
pub(super) struct JobHandle(HANDLE);

impl JobHandle {
    pub(super) fn create() -> Result<Self, HostError> {
        // SAFETY: a null security-attribute pointer and a null name ask the
        // OS for a fresh, unnamed job with default security; the returned
        // handle is the only reference and this struct takes ownership.
        let handle = unsafe { CreateJobObjectW(ptr::null(), ptr::null()) };
        if !valid(handle) {
            return Err(job_error(
                "cannot create the process Job Object",
                io::Error::last_os_error(),
            ));
        }
        let job = Self(handle);
        job.enable_kill_on_close()?;
        Ok(job)
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.0
    }

    fn enable_kill_on_close(&self) -> Result<(), HostError> {
        // SAFETY: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION` is a plain C struct
        // of integers and nested plain C structs; all-zero bits is its
        // documented "no limits" value, so `zeroed` is a valid value.
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: `self.0` is a live job handle owned by this struct,
        // `limits` outlives the call, the information class matches the
        // struct type, and the byte length is exactly that struct's size.
        let ok = unsafe {
            SetInformationJobObject(
                self.0,
                JobObjectExtendedLimitInformation,
                ptr::from_ref(&limits).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return Err(job_error(
                "cannot set JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE on the process Job Object",
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    /// Add one process to `job`. The process may be suspended: the kernel
    /// job link is what `ResumeThread` is gated on.
    pub(super) fn assign_raw(job: HANDLE, process: HANDLE) -> Result<(), HostError> {
        // SAFETY: both handles are live and borrowed for the call — the job
        // handle is owned by the caller, and the process handle belongs to
        // the just-created suspended child. Neither is closed here.
        let ok = unsafe { AssignProcessToJobObject(job, process) };
        if ok == 0 {
            let error = io::Error::last_os_error();
            return Err(if error.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
                HostError::new(format!(
                    "cannot contain the child process: Windows refused the Job Object \
                     assignment ({error}). Skarn is itself running inside a restrictive \
                     Job Object that does not allow nested jobs, so descendant processes \
                     would survive"
                ))
            } else {
                HostError::new(format!(
                    "cannot add the child process to the Job Object ({error}); descendant \
                     processes could not be contained"
                ))
            });
        }
        Ok(())
    }

    pub(super) fn terminate(&self) -> Result<(), HostError> {
        // SAFETY: `self.0` is the live job handle owned by this struct and
        // the exit code is passed by value.
        if unsafe { TerminateJobObject(self.0, JOB_EXIT_CODE) } == 0 {
            return Err(job_error(
                "cannot terminate the process Job Object; a descendant process may survive",
                io::Error::last_os_error(),
            ));
        }
        Ok(())
    }

    /// Query the job's lifetime process count and its current pid list.
    pub(super) fn audit(&self) -> Result<JobAudit, HostError> {
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION =
            // SAFETY: the struct is a plain C struct of integers; all-zero
            // bits is a valid value that the call overwrites.
            unsafe { std::mem::zeroed() };
        let mut returned = 0u32;
        // SAFETY: `self.0` is a live job handle; `accounting` is a live,
        // correctly sized out-parameter for the basic accounting class.
        if unsafe {
            QueryInformationJobObject(
                self.0,
                JobObjectBasicAccountingInformation,
                ptr::from_mut(&mut accounting).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                &mut returned,
            )
        } == 0
        {
            return Err(job_error(
                "cannot read the `world.run` Job Object accounting",
                io::Error::last_os_error(),
            ));
        }

        // `NumberOfAssignedProcesses` can exceed the buffer, in which case
        // the call succeeds with a truncated list. Grow to the reported
        // size until the list is complete.
        let mut capacity = 64usize;
        loop {
            let header = std::mem::size_of::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let extra = capacity.saturating_sub(1) * std::mem::size_of::<usize>();
            let bytes = header + extra;
            // `ProcessIdList` is a one-element array; a `usize` buffer keeps
            // the allocation pointer-aligned for the pid array.
            let mut storage = vec![0usize; bytes.div_ceil(std::mem::size_of::<usize>())];
            let list = storage
                .as_mut_ptr()
                .cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
            let mut returned = 0u32;
            // SAFETY: `self.0` is a live job handle; `list` points at
            // `bytes` writable bytes of aligned storage; the class matches
            // the struct and `returned` is a live out-parameter.
            if unsafe {
                QueryInformationJobObject(
                    self.0,
                    JobObjectBasicProcessIdList,
                    list.cast(),
                    bytes as u32,
                    &mut returned,
                )
            } == 0
            {
                return Err(job_error(
                    "cannot read the `world.run` Job Object process list",
                    io::Error::last_os_error(),
                ));
            }
            // SAFETY: the successful call initialized the header and at
            // most `capacity` pid entries inside `storage`.
            let (assigned, listed) = unsafe {
                (
                    (*list).NumberOfAssignedProcesses as usize,
                    (*list).NumberOfProcessIdsInList as usize,
                )
            };
            if assigned > capacity {
                capacity = assigned;
                continue;
            }
            // SAFETY: `listed` is at most the requested `capacity`, and the
            // entries follow the struct header inside `storage`.
            let active = unsafe {
                std::slice::from_raw_parts((*list).ProcessIdList.as_ptr(), listed)
                    .iter()
                    .map(|pid| *pid as u32)
                    .collect()
            };
            return Ok(JobAudit {
                active,
                total_created: accounting.TotalProcesses,
            });
        }
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        if !valid(self.0) {
            return;
        }
        // SAFETY: `self.0` is the handle this struct owns and has not yet
        // closed: the job is terminated first (ignoring a failure — the
        // close below still kills it through KILL_ON_JOB_CLOSE), then the
        // handle is released exactly once and the field is nulled so a
        // second drop path cannot double-close it.
        unsafe {
            TerminateJobObject(self.0, JOB_EXIT_CODE);
            CloseHandle(self.0);
        }
        self.0 = ptr::null_mut();
    }
}

/// Owned process handle; `Drop` closes it once.
pub(super) struct ProcessHandle(pub(super) HANDLE);

impl ProcessHandle {
    pub(super) fn raw(&self) -> HANDLE {
        self.0
    }

    #[cfg(test)]
    pub(super) fn id(&self) -> u32 {
        // SAFETY: the handle is a live process handle owned by this struct.
        unsafe { GetProcessId(self.0) }
    }
}

impl Drop for ProcessHandle {
    fn drop(&mut self) {
        if valid(self.0) {
            // SAFETY: this struct owns the handle and closes it once.
            unsafe { CloseHandle(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

/// Owned non-process kernel handle (thread, pipe end, NUL device).
pub(super) struct OwnedHandle(pub(super) HANDLE);

impl OwnedHandle {
    fn new(handle: HANDLE) -> Option<Self> {
        valid(handle).then_some(Self(handle))
    }

    pub(super) fn raw(&self) -> HANDLE {
        self.0
    }

    /// Hand the handle to [`File`] so the capture readers can use it.
    pub(super) fn into_file(mut self) -> File {
        let handle = self.0;
        self.0 = ptr::null_mut();
        // SAFETY: `handle` was owned by this value and is forgotten here, so
        // the returned `File` is its only owner. It is a pipe read end,
        // which `File::read` accepts.
        unsafe { File::from_raw_handle(handle as RawHandle) }
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if valid(self.0) {
            // SAFETY: this struct owns the handle and closes it once.
            unsafe { CloseHandle(self.0) };
            self.0 = ptr::null_mut();
        }
    }
}

pub(super) struct StdioHandles {
    pub(super) nul: OwnedHandle,
    pub(super) out_write: OwnedHandle,
    pub(super) err_write: OwnedHandle,
    pub(super) out_read: OwnedHandle,
    pub(super) err_read: OwnedHandle,
}

impl StdioHandles {
    pub(super) fn create() -> Result<Self, HostError> {
        let attributes = inheritable_security_attributes();
        let nul = create_nul(&attributes)?;
        let (out_read, out_write) = create_pipe(&attributes)?;
        let (err_read, err_write) = create_pipe(&attributes)?;
        // The parent keeps the read ends across later spawns; they must not
        // become inherited by an unrelated child.
        for handle in [out_read.raw(), err_read.raw()] {
            // SAFETY: both handles are live and owned by the locals above.
            if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) } == 0 {
                return Err(HostError::new(format!(
                    "cannot make the `world.run` capture pipe private: {}",
                    io::Error::last_os_error()
                )));
            }
        }
        Ok(Self {
            nul,
            out_write,
            err_write,
            out_read,
            err_read,
        })
    }

    /// The handles the child inherits, in stdin/stdout/stderr order.
    pub(super) fn child_handles(&self) -> [HANDLE; 3] {
        [self.nul.raw(), self.out_write.raw(), self.err_write.raw()]
    }
}

/// A `SECURITY_ATTRIBUTES` that makes a created handle inheritable.
fn inheritable_security_attributes() -> SECURITY_ATTRIBUTES {
    SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: ptr::null_mut(),
        bInheritHandle: 1,
    }
}

fn create_nul(attributes: &SECURITY_ATTRIBUTES) -> Result<OwnedHandle, HostError> {
    let name: Vec<u16> = "NUL\0".encode_utf16().collect();
    // SAFETY: `name` is a NUL-terminated UTF-16 path that outlives the
    // call, and `attributes` is a valid struct for the call. `NUL` opens
    // the null device, so the child's stdin is always at EOF.
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            attributes,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            ptr::null_mut(),
        )
    };
    OwnedHandle::new(handle).ok_or_else(|| {
        HostError::new(format!(
            "cannot open the `world.run` child's stdin NUL device: {}",
            io::Error::last_os_error()
        ))
    })
}

fn create_pipe(attributes: &SECURITY_ATTRIBUTES) -> Result<(OwnedHandle, OwnedHandle), HostError> {
    let mut read = ptr::null_mut();
    let mut write = ptr::null_mut();
    // SAFETY: both out-parameters are live `HANDLE` slots, and `attributes`
    // marks the new handles inheritable. A zero size asks for the default
    // buffer size.
    if unsafe { CreatePipe(&mut read, &mut write, attributes, 0) } == 0 {
        return Err(HostError::new(format!(
            "cannot create a `world.run` capture pipe: {}",
            io::Error::last_os_error()
        )));
    }
    let read = OwnedHandle::new(read);
    let write = OwnedHandle::new(write);
    match (read, write) {
        (Some(read), Some(write)) => Ok((read, write)),
        _ => Err(HostError::new(
            "Windows returned an invalid `world.run` capture pipe handle",
        )),
    }
}

/// `InitializeProcThreadAttributeList` output kept alive for the spawn.
///
/// The list records a pointer to the caller's handle array, so the caller
/// keeps that array (`child_handles`) alive until `CreateProcessW` returns.
pub(super) struct AttributeList {
    // Backing storage for the opaque list; it must stay pointer-aligned and
    // must outlive `ptr`.
    _storage: Vec<usize>,
    ptr: LPPROC_THREAD_ATTRIBUTE_LIST,
}

impl AttributeList {
    pub(super) fn new(handles: &[HANDLE]) -> Result<Self, HostError> {
        let mut size = 0usize;
        // SAFETY: a null list with a valid size out-parameter is the
        // documented sizing probe; it fails with ERROR_INSUFFICIENT_BUFFER.
        unsafe { InitializeProcThreadAttributeList(ptr::null_mut(), 1, 0, &mut size) };
        if size == 0 {
            return Err(attribute_error(io::Error::last_os_error()));
        }
        let words = size.div_ceil(std::mem::size_of::<usize>());
        let mut storage = vec![0usize; words];
        let ptr: LPPROC_THREAD_ATTRIBUTE_LIST = storage.as_mut_ptr().cast();
        // SAFETY: `ptr` points at `storage`, which is at least `size` bytes
        // and pointer-aligned (Vec<usize>), and one attribute slot was
        // requested in the probe above. A failure here leaves the list
        // uninitialized, so it is not wrapped in `AttributeList` and no
        // delete runs.
        if unsafe { InitializeProcThreadAttributeList(ptr, 1, 0, &mut size) } == 0 {
            return Err(attribute_error(io::Error::last_os_error()));
        }
        let list = Self {
            _storage: storage,
            ptr,
        };
        // SAFETY: the list is initialized with one slot reserved. The value
        // points at `handles`, which the caller keeps alive through
        // `CreateProcessW`, and its byte length is exact. No previous value
        // or return size is needed.
        let ok = unsafe {
            UpdateProcThreadAttribute(
                list.ptr,
                0,
                PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize,
                handles.as_ptr().cast(),
                std::mem::size_of_val(handles),
                ptr::null_mut(),
                ptr::null(),
            )
        };
        if ok == 0 {
            return Err(attribute_error(io::Error::last_os_error()));
        }
        Ok(list)
    }

    pub(super) fn raw(&self) -> LPPROC_THREAD_ATTRIBUTE_LIST {
        self.ptr
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            // SAFETY: `ptr` was initialized by `Self::new` and has not been
            // deleted yet; `_storage` still backs it and is dropped after
            // this call.
            unsafe { DeleteProcThreadAttributeList(self.ptr) };
            self.ptr = ptr::null_mut();
        }
    }
}

fn attribute_error(error: io::Error) -> HostError {
    HostError::new(format!(
        "cannot restrict `world.run` handle inheritance: {error}"
    ))
}

pub(super) fn valid(handle: HANDLE) -> bool {
    !handle.is_null() && handle != INVALID_HANDLE_VALUE
}

fn job_error(message: &str, error: io::Error) -> HostError {
    HostError::new(format!("{message}: {error}"))
}
