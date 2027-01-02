use super::{
    allowed_environment, env::resolve_shell, flush_pending, limit_reached, not_found, read_output,
    validate_size, workspace_changed, workspace_cwd, Emit, OutputBatcher, CLOSE_EXIT_TIMEOUT,
    MAX_INPUT_BYTES, MAX_TERMINAL_SESSIONS, OUTPUT_FLUSH_INTERVAL,
};
use crate::workflows_process::ProcessTree;
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use skarn_protocol::{FrontendEvent, ProtocolErrorDto, TerminalCreatedDto, TerminalExitedDto};
use skarn_workflow::HostError;
use std::{collections::HashMap, io::Write, thread};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};

struct Session {
    /// Kept behind a lock so a resize owns the pty while other commands run.
    master: Mutex<Box<dyn MasterPty + Send>>,
    writer: Mutex<Box<dyn Write + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    /// The job that makes `close` a tree kill. Dropping it is a tree kill
    /// too (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
    tree: ProcessTree,
    /// Set on close or exit; the reader/flusher stop emitting.
    stop: Arc<AtomicBool>,
    /// Set by the waiter once the child has been reaped and the registry
    /// entry removed. `close` waits on it (bounded) so a returned close
    /// means the tree is really gone, not merely signalled.
    exited: Arc<AtomicBool>,
}

impl Drop for Session {
    fn drop(&mut self) {
        // The job must be stopped before the master closes, including when
        // the last manager goes away without an explicit close.
        self.stop.store(true, Ordering::SeqCst);
        let _ = self.tree.terminate();
    }
}

/// The live-session registry. Waiters hold only weak references.
#[derive(Clone)]
pub(crate) struct TerminalManager {
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
    workspace_generation: Arc<AtomicU64>,
    max_sessions: usize,
}

impl Default for TerminalManager {
    fn default() -> Self {
        Self::new()
    }
}

impl TerminalManager {
    pub(crate) fn new() -> Self {
        Self::with_limit(MAX_TERMINAL_SESSIONS)
    }

    /// Tests use a smaller cap so the limit path does not need eight
    /// PowerShell processes; production always uses
    /// [`MAX_TERMINAL_SESSIONS`].
    pub(crate) fn with_limit(max_sessions: usize) -> Self {
        Self {
            sessions: Arc::new(Mutex::new(HashMap::new())),
            workspace_generation: Arc::new(AtomicU64::new(0)),
            max_sessions: max_sessions.max(1),
        }
    }

    /// Monotonic generation bumped whenever `close_all` runs (workspace switch
    /// or close). Callers capture it before reading the workspace root and
    /// spawning, so a stale create never registers into a new workspace.
    pub(crate) fn workspace_generation(&self) -> u64 {
        self.workspace_generation.load(Ordering::SeqCst)
    }

    /// Start one session at `root` (the open workspace root) bound to the
    /// current workspace generation.
    #[cfg(test)]
    pub(crate) fn create(
        &self,
        emit: &Emit,
        root: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
        self.create_for_generation(emit, root, cols, rows, self.workspace_generation())
    }

    /// Start one session at `root`, rejecting and tearing down the child if
    /// `expected_generation` is superseded before registration.
    pub(crate) fn create_for_generation(
        &self,
        emit: &Emit,
        root: &Path,
        cols: u16,
        rows: u16,
        expected_generation: u64,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
        self.create_inner(emit, root, cols, rows, expected_generation, None)
    }

    #[cfg(test)]
    pub(crate) fn create_for_generation_with_hook(
        &self,
        emit: &Emit,
        root: &Path,
        cols: u16,
        rows: u16,
        expected_generation: u64,
        before_register: impl FnOnce() + 'static,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
        self.create_inner(
            emit,
            root,
            cols,
            rows,
            expected_generation,
            Some(Box::new(before_register)),
        )
    }

    /// Start one session at `root` (the open workspace root).
    ///
    /// The returned DTO is what `TerminalCreated` carried; emitting it is
    /// the manager's job, so the event always precedes output.
    fn create_inner(
        &self,
        emit: &Emit,
        root: &Path,
        cols: u16,
        rows: u16,
        expected_generation: u64,
        before_register: Option<Box<dyn FnOnce()>>,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
        validate_size(cols, rows)?;
        let cwd = workspace_cwd(root)?;
        {
            let sessions = self.lock_sessions();
            if self.workspace_generation.load(Ordering::SeqCst) != expected_generation {
                return Err(workspace_changed());
            }
            if sessions.len() >= self.max_sessions {
                return Err(limit_reached(self.max_sessions));
            }
        }

        let (shell, program) = resolve_shell();
        let pty_system = native_pty_system();
        let pair = pty_system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|error| spawn_failed(&error.to_string()))?;

        let mut command = CommandBuilder::new(program.as_os_str());
        command.cwd(&cwd);
        command.env_clear();
        for (name, value) in allowed_environment() {
            command.env(name, value);
        }
        // No profile: the workspace root must stay the shell's cwd, and a
        // user profile must not be able to move it or print secrets.
        if shell == "pwsh" || shell == "powershell" {
            command.arg("-NoLogo");
            command.arg("-NoProfile");
        }

        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|error| spawn_failed(&error.to_string()))?;
        // The slave end is not needed after the spawn; closing it lets the
        // ConPTY report EOF when the shell exits.
        drop(pair.slave);

        let tree = match ProcessTree::create() {
            Ok(tree) => tree,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(spawn_failed(&error.message));
            }
        };
        let raw_handle = child.as_raw_handle();
        let assigned = match raw_handle {
            Some(handle) => tree.assign(handle),
            None => Err(HostError::new(
                "the PTY child exposed no process handle, so its tree could not be contained",
            )),
        };
        if let Err(error) = assigned {
            // Fail closed: a shell that might escape its job never runs.
            let _ = child.kill();
            let _ = child.wait();
            return Err(spawn_failed(&error.message));
        }

        let reader = match pair.master.try_clone_reader() {
            Ok(reader) => reader,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(spawn_failed(&error.to_string()));
            }
        };
        let writer = match pair.master.take_writer() {
            Ok(writer) => writer,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(spawn_failed(&error.to_string()));
            }
        };
        let killer = child.clone_killer();

        let terminal_id = uuid::Uuid::new_v4().to_string();
        let created = TerminalCreatedDto {
            terminal_id: terminal_id.clone(),
            shell,
            cwd: cwd.to_string_lossy().to_string(),
        };
        let stop = Arc::new(AtomicBool::new(false));
        let exited = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(Mutex::new(OutputBatcher::new(Instant::now())));
        let session = Arc::new(Session {
            master: Mutex::new(pair.master),
            writer: Mutex::new(writer),
            killer: Mutex::new(killer),
            tree,
            stop: Arc::clone(&stop),
            exited: Arc::clone(&exited),
        });

        if let Some(hook) = before_register {
            hook();
        }

        // Register before the created event and before any thread can emit,
        // so a frontend that reacts by closing finds the session. Both the
        // workspace generation and the cap are re-checked under the same lock
        // as the insert: a switch/close or concurrent create racing this spawn
        // cannot leak a stale child into the new workspace or exceed the cap.
        {
            let mut sessions = self.lock_sessions();
            if self.workspace_generation.load(Ordering::SeqCst) != expected_generation {
                drop(sessions);
                let _ = child.kill();
                let _ = child.wait();
                return Err(workspace_changed());
            }
            if sessions.len() >= self.max_sessions {
                drop(sessions);
                // Nothing is registered yet, so tear the fresh child down
                // here; dropping the session closes the job as well.
                let _ = child.kill();
                let _ = child.wait();
                return Err(limit_reached(self.max_sessions));
            }
            sessions.insert(terminal_id.clone(), session);
        }

        emit(FrontendEvent::TerminalCreated(created.clone()));

        let reader_emit = Arc::clone(emit);
        let flusher_emit = Arc::clone(emit);
        let waiter_emit = Arc::clone(emit);
        let reader_pending = Arc::clone(&pending);
        let flusher_pending = Arc::clone(&pending);
        let waiter_pending = Arc::clone(&pending);
        let reader_stop = Arc::clone(&stop);
        let flusher_stop = Arc::clone(&stop);
        let waiter_stop = Arc::clone(&stop);
        let waiter_exited = Arc::clone(&exited);
        let waiter_id = terminal_id.clone();
        let reader_id = terminal_id.clone();
        let flusher_id = terminal_id.clone();
        let sessions = Arc::downgrade(&self.sessions);

        let reader_done = Arc::new(AtomicBool::new(false));
        let reader_done_thread = Arc::clone(&reader_done);

        thread::spawn(move || {
            read_output(
                reader,
                reader_id,
                reader_emit,
                reader_pending,
                reader_stop,
                reader_done_thread,
            );
        });

        thread::spawn(move || loop {
            thread::sleep(OUTPUT_FLUSH_INTERVAL);
            flush_pending(&flusher_pending, &flusher_emit, &flusher_id);
            if flusher_stop.load(Ordering::SeqCst) {
                return;
            }
        });

        thread::spawn(move || {
            let code = match child.wait() {
                Ok(status) => status.exit_code() as i32,
                Err(_) => -1,
            };
            // Let the reader drain the ConPTY's buffered bytes first, so
            // the final prompt/error text precedes `TerminalExited`. Only
            // stop it when the pty did not reach EOF on its own.
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline && !reader_done.load(Ordering::SeqCst) {
                thread::sleep(Duration::from_millis(5));
            }
            waiter_stop.store(true, Ordering::SeqCst);
            flush_pending(&waiter_pending, &waiter_emit, &waiter_id);
            // Publish exit only after deregistration. Drop the master/job outside
            // the registry lock, and never keep the manager alive just to wait.
            let removed = sessions.upgrade().and_then(|sessions| {
                sessions
                    .lock()
                    .unwrap_or_else(|poison| poison.into_inner())
                    .remove(&waiter_id)
            });
            waiter_emit(FrontendEvent::TerminalExited(TerminalExitedDto {
                terminal_id: waiter_id,
                code,
            }));
            waiter_exited.store(true, Ordering::SeqCst);
            drop(removed);
        });

        Ok(created)
    }

    /// Write raw input bytes to the shell (keystrokes and pastes alike).
    pub(crate) fn input(&self, terminal_id: &str, data: &str) -> Result<(), ProtocolErrorDto> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(ProtocolErrorDto {
                code: "terminal_input_too_large".into(),
                message: format!("Terminal input is limited to {MAX_INPUT_BYTES} bytes."),
                retryable: false,
                ..Default::default()
            });
        }
        let session = self.session(terminal_id)?;
        let mut writer = session
            .writer
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        writer.write_all(data.as_bytes()).map_err(io_error)?;
        writer.flush().map_err(io_error)
    }

    /// Resize the ConPTY; the shell receives the new window size.
    pub(crate) fn resize(
        &self,
        terminal_id: &str,
        cols: u16,
        rows: u16,
    ) -> Result<(), ProtocolErrorDto> {
        validate_size(cols, rows)?;
        let session = self.session(terminal_id)?;
        let master = session
            .master
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(pty_error)
    }

    /// Close one session: remove it first (so a racing create sees the free
    /// slot), then kill the whole job and the direct child, then wait
    /// (bounded) for the tree to be reaped.
    ///
    /// Idempotent in effect: the kill is safe to repeat, and an id that is
    /// already gone (a natural exit, a workspace switch, an earlier close)
    /// is the typed `terminal_not_found` rather than a second kill or a
    /// panic. A caller that retries close therefore never leaks a process.
    pub(crate) fn close(&self, terminal_id: &str) -> Result<(), ProtocolErrorDto> {
        let session = {
            let mut sessions = self.lock_sessions();
            sessions.remove(terminal_id)
        }
        .ok_or_else(|| not_found(terminal_id))?;
        kill_session(&session);
        wait_for_exit(&session, CLOSE_EXIT_TIMEOUT);
        Ok(())
    }

    /// Kill every live session. Used on workspace switch, close and app
    /// exit; returns how many sessions were stopped.
    pub(crate) fn close_all(&self) -> usize {
        let drained: Vec<Arc<Session>> = {
            let mut sessions = self.lock_sessions();
            self.workspace_generation.fetch_add(1, Ordering::SeqCst);
            sessions.drain().map(|(_, session)| session).collect()
        };
        let count = drained.len();
        for session in &drained {
            kill_session(session);
        }
        // Wait once for every session, not once per session: the kills were
        // all issued before the first wait.
        let deadline = Instant::now() + CLOSE_EXIT_TIMEOUT;
        while Instant::now() < deadline
            && drained
                .iter()
                .any(|session| !session.exited.load(Ordering::SeqCst))
        {
            thread::sleep(Duration::from_millis(5));
        }
        count
    }

    /// How many sessions are registered right now (test and bootstrap use).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.lock_sessions().len()
    }

    /// The pty's current size, read back from ConPTY (tests prove a resize
    /// reached the console rather than only this registry).
    #[cfg(test)]
    pub(crate) fn size(&self, terminal_id: &str) -> Option<(u16, u16)> {
        let session = self.session(terminal_id).ok()?;
        let master = session
            .master
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        master.get_size().ok().map(|size| (size.cols, size.rows))
    }

    fn session(&self, terminal_id: &str) -> Result<Arc<Session>, ProtocolErrorDto> {
        self.lock_sessions()
            .get(terminal_id)
            .cloned()
            .ok_or_else(|| not_found(terminal_id))
    }

    fn lock_sessions(&self) -> std::sync::MutexGuard<'_, HashMap<String, Arc<Session>>> {
        self.sessions
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }
}

fn spawn_failed(message: &str) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_spawn_failed".into(),
        message: format!("Could not start a terminal: {message}"),
        retryable: true,
        ..Default::default()
    }
}

fn io_error(error: std::io::Error) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_io".into(),
        message: format!("Terminal input/output failed: {error}"),
        retryable: true,
        ..Default::default()
    }
}

fn pty_error(error: impl std::fmt::Display) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_io".into(),
        message: format!("Terminal input/output failed: {error}"),
        retryable: true,
        ..Default::default()
    }
}

fn kill_session(session: &Session) {
    session.stop.store(true, Ordering::SeqCst);
    // The job is authoritative for the tree; the direct kill is the
    // belt-and-braces fallback when assignment or termination failed.
    let _ = session.tree.terminate();
    let _ = session
        .killer
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .kill();
}

/// Wait (bounded) for the waiter to reap and deregister the session.
/// A timeout is not an error: the tree was signalled, and the waiter still
/// owns the cleanup.
fn wait_for_exit(session: &Session, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline && !session.exited.load(Ordering::SeqCst) {
        thread::sleep(Duration::from_millis(5));
    }
}
