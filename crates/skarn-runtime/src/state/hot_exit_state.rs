use skarn_protocol::{BufferSnapshotDto, FrontendEvent, ToastDto, ToastSeverity};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, Weak,
    },
    time::{Duration, Instant},
};
#[cfg(any(test, feature = "test-support"))]
use uuid::Uuid;

use crate::hot_exit;

use super::{event_log::EventLog, SkarnRuntime};

/// How long a snapshot for a workspace that is not currently open is kept
/// before the background pruner removes it. Recovery data must survive a
/// weekend; a week also bounds the disk a stale root can occupy after the user
/// stops opening it.
const HOT_EXIT_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// How long the close path waits for an in-flight background snapshot before
/// it writes the final snapshot itself. Bounded so a slow disk can never hold
/// the window open indefinitely.
const HOT_EXIT_QUIESCE_TIMEOUT: Duration = Duration::from_secs(5);

/// An isolated snapshot store for one hermetic test state, so no test ever
/// writes the real `%APPDATA%\skarn\hot-exit` (or legacy `selora-ide\hot-exit`) directory. // skarn-v1-migration-compat
#[cfg(any(test, feature = "test-support"))]
pub(super) fn test_hot_exit_dir() -> PathBuf {
    std::env::temp_dir().join(format!("skarn-hot-exit-state-{}", Uuid::new_v4()))
}

/// Cached digest of a file's saved baseline.
///
/// The length and modification time only decide whether the cached digest can
/// be reused; restore compares the actual content digest. A changed file with
/// an unchanged stat can therefore only make a snapshot be discarded, never
/// silently restore over newer disk text.
pub(super) struct HotExitDigest {
    len: u64,
    modified: Option<std::time::SystemTime>,
    digest: String,
}

/// One unit of background hot-exit work.
enum HotExitJob {
    Snapshot {
        app_data_dir: PathBuf,
        root: PathBuf,
        dirty: Vec<hot_exit::DirtyBuffer>,
    },
    Prune {
        app_data_dir: PathBuf,
    },
}

struct HotExitWriterState {
    /// The latest job only: an older queued snapshot is superseded instead of
    /// building a backlog while the user types.
    pending: Option<HotExitJob>,
    writing: bool,
    closed: bool,
}

/// Serializes hot-exit I/O onto one background thread.
///
/// `submit` only swaps the latest job into a slot, so the UI thread never
/// waits for a snapshot write. A failed write never fails an edit or a close,
/// but logs a warning and emits one deduplicated user-facing warning toast
/// until a subsequent save succeeds.
pub(super) struct HotExitWriter {
    state: Arc<Mutex<HotExitWriterState>>,
    signal: Arc<Condvar>,
    log: Weak<EventLog>,
    save_warned: Arc<AtomicBool>,
    started: std::sync::OnceLock<()>,
}

impl Drop for HotExitWriter {
    fn drop(&mut self) {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).closed = true;
        self.signal.notify_all();
    }
}

impl HotExitWriter {
    pub(super) fn new(log: Weak<EventLog>) -> Arc<Self> {
        Arc::new(Self {
            state: Arc::new(Mutex::new(HotExitWriterState {
                pending: None,
                writing: false,
                closed: false,
            })),
            signal: Arc::new(Condvar::new()),
            log,
            save_warned: Arc::new(AtomicBool::new(false)),
            started: std::sync::OnceLock::new(),
        })
    }

    fn record_save_warning(&self, root: &std::path::Path, error: &impl std::fmt::Display) {
        let log = self.log.upgrade();
        record_hot_exit_save_warning_to(log.as_deref(), &self.save_warned, root, error);
    }

    fn clear_save_warning(&self) {
        self.save_warned.store(false, Ordering::SeqCst);
    }

    /// Queue `job`, replacing any job that has not started yet.
    fn submit(&self, job: HotExitJob) {
        self.ensure_started();
        {
            let mut state = self
                .state
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            state.pending = Some(job);
        }
        self.signal.notify_one();
    }

    fn ensure_started(&self) {
        self.started.get_or_init(|| {
            let state = Arc::clone(&self.state);
            let signal = Arc::clone(&self.signal);
            let log = self.log.clone();
            let save_warned = Arc::clone(&self.save_warned);
            if let Err(err) = std::thread::Builder::new()
                .name("skarn-hot-exit".into())
                .spawn(move || {
                    // Only this worker consults the last successful fingerprint per root.
                    let mut written = HashMap::new();
                    let mut guard = state.lock().unwrap_or_else(|p| p.into_inner());
                    loop {
                        if let Some(job) = guard.pending.take() {
                            guard.writing = true;
                            drop(guard);
                            Self::perform(job, &mut written, &log, &save_warned);
                            guard = state.lock().unwrap_or_else(|p| p.into_inner());
                            guard.writing = false;
                            signal.notify_all();
                        } else if guard.closed {
                            return;
                        } else {
                            guard = signal.wait(guard).unwrap_or_else(|p| p.into_inner());
                        }
                    }
                })
            {
                crate::crash_log::record_warning(
                    "hot_exit_thread_spawn",
                    &format!("Failed to start hot-exit background worker: {err}"),
                );
            }
        });
    }

    fn perform(
        job: HotExitJob,
        written: &mut HashMap<PathBuf, u64>,
        log: &Weak<EventLog>,
        save_warned: &AtomicBool,
    ) {
        match job {
            HotExitJob::Snapshot {
                app_data_dir,
                root,
                dirty,
            } => {
                let fingerprint = hot_exit_fingerprint(&root, &dirty);
                if !dirty.is_empty() && written.get(&root) == Some(&fingerprint) {
                    return;
                }
                match hot_exit::save(&app_data_dir, &root, &dirty) {
                    Ok(report) => {
                        save_warned.store(false, Ordering::SeqCst);
                        if report.saved > 0 {
                            written.insert(root, fingerprint);
                        } else {
                            written.remove(&root);
                        }
                    }
                    Err(error) => {
                        let upgraded = log.upgrade();
                        record_hot_exit_save_warning_to(
                            upgraded.as_deref(),
                            save_warned,
                            &root,
                            &error,
                        );
                    }
                }
            }
            HotExitJob::Prune { app_data_dir } => {
                if let Err(error) =
                    hot_exit::prune_stale(&app_data_dir, HOT_EXIT_MAX_AGE, hot_exit::now_unix_ms())
                {
                    crate::crash_log::record_warning(
                        "hot_exit_prune",
                        &format!("Failed to prune stale hot-exit snapshots: {error}"),
                    );
                }
            }
        }
    }

    /// Drop queued work and wait (bounded) for an in-flight write. The close
    /// and workspace-switch paths then write the final snapshot
    /// synchronously, so an older background write cannot land after it.
    fn quiesce(&self) {
        let deadline = Instant::now() + HOT_EXIT_QUIESCE_TIMEOUT;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        state.pending = None;
        while state.writing {
            if Instant::now() >= deadline {
                return;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(state, Duration::from_millis(25))
                .unwrap_or_else(|poison| poison.into_inner());
            state = guard;
        }
    }

    /// Wait until the latest queued job (and any write it triggers) finishes.
    #[cfg(test)]
    fn flush(&self, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        while state.pending.is_some() || state.writing {
            if Instant::now() >= deadline {
                return;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(state, Duration::from_millis(25))
                .unwrap_or_else(|poison| poison.into_inner());
            state = guard;
        }
    }
}

fn record_hot_exit_save_warning_to(
    log: Option<&EventLog>,
    save_warned: &AtomicBool,
    root: &std::path::Path,
    error: &impl std::fmt::Display,
) {
    crate::crash_log::record_warning(
        "hot_exit_save",
        &format!(
            "Failed to save hot-exit recovery snapshot for '{}': {error}",
            skarn_fs::display_path(root)
        ),
    );
    if let Some(log) = log {
        if !save_warned.swap(true, Ordering::SeqCst) {
            log.push(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: format!("Unsaved-edit recovery backup could not be written: {error}"),
                }),
                None,
                None,
            );
        }
    }
}

/// Stable fingerprint of a dirty set. Buffer versions rise on every text
/// change and the digest covers an external-change rebase, so an identical
/// fingerprint means the snapshot on disk is already current.
fn hot_exit_fingerprint(root: &std::path::Path, dirty: &[hot_exit::DirtyBuffer]) -> u64 {
    fn mix(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }

    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    mix(&mut hash, root.to_string_lossy().as_bytes());
    for buffer in dirty {
        mix(&mut hash, buffer.path.as_bytes());
        mix(&mut hash, &buffer.version.to_le_bytes());
        mix(&mut hash, &(buffer.text.len() as u64).to_le_bytes());
        match buffer.disk_digest.as_deref() {
            Some(digest) => {
                mix(&mut hash, &[1]);
                mix(&mut hash, digest.as_bytes());
            }
            None => mix(&mut hash, &[0]),
        }
    }
    hash
}

/// What restoring mismatched snapshots produced: buffers the UI must publish
/// and the warnings (disk changed, file gone, unreadable) it must show.
#[derive(Default)]
pub(super) struct HotExitRestoreReport {
    pub(super) restored: Vec<BufferSnapshotDto>,
    pub(super) warnings: Vec<String>,
}

/// Replace the whole document with `replacement`. Used only to install a
/// hot-exit snapshot into a freshly opened (clean) buffer, so the saved
/// baseline stays the disk text and the buffer reports dirty.
pub(super) fn hot_exit_replace_all(current: &str, replacement: &str) -> skarn_protocol::TextChange {
    let mut line = 0_u32;
    let mut last_line_start = 0_usize;
    for (index, byte) in current.bytes().enumerate() {
        if byte == b'\n' {
            line = line.saturating_add(1);
            last_line_start = index + 1;
        }
    }
    let last_line = &current[last_line_start..];
    let last_line = last_line.strip_suffix('\r').unwrap_or(last_line);
    let utf16_column = last_line
        .chars()
        .map(|character| character.len_utf16() as u32)
        .sum();
    skarn_protocol::TextChange {
        start: skarn_protocol::TextPosition::default(),
        end: skarn_protocol::TextPosition { line, utf16_column },
        replacement: replacement.to_owned(),
    }
}

impl SkarnRuntime {
    /// The app-data root the hot-exit store lives under.
    pub(super) fn hot_exit_app_data_dir(&self) -> PathBuf {
        self.hot_exit_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .clone()
    }

    /// Point this state's hot-exit store at an isolated directory (tests).
    #[cfg(test)]
    pub(super) fn set_hot_exit_dir(&self, dir: PathBuf) {
        self.sessions.set_app_data_dir(dir.clone());
        self.plane_updater.set_app_data_dir(dir.clone());
        *self
            .hot_exit_dir
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = dir;
    }

    /// Remember the digest of `text` as the saved baseline for `absolute`.
    /// The metadata is captured from disk after the write, so a later stat
    /// can reuse the digest without re-reading the file.
    pub(super) fn hot_exit_record_digest(&self, absolute: &std::path::Path, text: &str) {
        let digest = hot_exit::digest_bytes(text.as_bytes());
        self.hot_exit_store_digest(absolute.to_path_buf(), Some(digest));
    }

    pub(super) fn hot_exit_store_digest(&self, absolute: PathBuf, digest: Option<String>) {
        let mut digests = self
            .hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let Some(digest) = digest else {
            digests.remove(&absolute);
            return;
        };
        // A missing stat only removes the cache entry; the next capture
        // re-reads the file.
        let Ok(metadata) = std::fs::metadata(&absolute) else {
            digests.remove(&absolute);
            return;
        };
        digests.insert(
            absolute,
            HotExitDigest {
                len: metadata.len(),
                modified: metadata.modified().ok(),
                digest,
            },
        );
    }

    /// The saved-baseline digest for `absolute`, reusing the cached value
    /// only while the file's length and modification time are unchanged.
    pub(super) fn hot_exit_digest(&self, absolute: &std::path::Path) -> Option<String> {
        let metadata = std::fs::metadata(absolute).ok()?;
        let modified = metadata.modified().ok();
        {
            let digests = self
                .hot_exit_digests
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            if let Some(cached) = digests.get(absolute) {
                if cached.len == metadata.len() && cached.modified == modified {
                    return Some(cached.digest.clone());
                }
            }
        }
        let bytes = std::fs::read(absolute).ok()?;
        let digest = hot_exit::digest_bytes(&bytes);
        self.hot_exit_digests
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .insert(
                absolute.to_path_buf(),
                HotExitDigest {
                    len: metadata.len(),
                    modified,
                    digest: digest.clone(),
                },
            );
        Some(digest)
    }

    /// The dirty buffers and the root they belong to, with the disk digest of
    /// each saved baseline. The workspace lock is released before the digest
    /// lookups, so a large save cannot stall another workspace command.
    pub(super) fn hot_exit_dirty_buffers(&self) -> Option<(PathBuf, Vec<hot_exit::DirtyBuffer>)> {
        let (root, buffers) = {
            let guard = self
                .workspace
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let workspace = guard.as_ref()?;
            (workspace.root().to_path_buf(), workspace.buffers())
        };
        let dirty = buffers
            .into_iter()
            .filter(|buffer| buffer.dirty)
            .map(|buffer| {
                let absolute = root.join(buffer.path.as_str());
                hot_exit::DirtyBuffer {
                    path: buffer.path.as_str().to_owned(),
                    version: buffer.version,
                    text: buffer.text,
                    selection: buffer.selection,
                    disk_digest: self.hot_exit_digest(&absolute),
                }
            })
            .collect();
        Some((root, dirty))
    }

    /// Queue a snapshot of the current dirty buffers. Called after every edit
    /// and save and by the periodic timer; the background writer coalesces
    /// the queue to the latest snapshot and never blocks the caller.
    pub fn hot_exit_capture(&self) {
        let Some((root, dirty)) = self.hot_exit_dirty_buffers() else {
            return;
        };
        self.hot_exit_writer.submit(HotExitJob::Snapshot {
            app_data_dir: self.hot_exit_app_data_dir(),
            root,
            dirty,
        });
    }

    /// Queue an age-based prune of snapshots for roots that are not open.
    /// Fresh snapshots for other roots stay, so their recovery still works.
    pub fn hot_exit_prune_stale(&self) {
        self.hot_exit_writer.submit(HotExitJob::Prune {
            app_data_dir: self.hot_exit_app_data_dir(),
        });
    }

    /// Write the current dirty set synchronously. Empty means "all clean":
    /// the snapshot is removed instead of being left behind. A close or a
    /// workspace switch never fails because of the recovery file, but failures
    /// are logged and emit one deduplicated warning toast until a save succeeds.
    pub(super) fn hot_exit_save_sync(&self) {
        let Some((root, dirty)) = self.hot_exit_dirty_buffers() else {
            return;
        };
        let app_data_dir = self.hot_exit_app_data_dir();
        // Stop an older background write from landing after this snapshot.
        self.hot_exit_writer.quiesce();
        match hot_exit::save(&app_data_dir, &root, &dirty) {
            Ok(_) => self.hot_exit_writer.clear_save_warning(),
            Err(error) => self.hot_exit_writer.record_save_warning(&root, &error),
        }
    }

    /// Restore snapshots for the freshly opened workspace.
    ///
    /// A buffer is restored only when the disk file still exists and its
    /// content still matches the digest recorded when the snapshot was taken.
    /// The text is installed into the buffer (which reports `dirty` because
    /// the saved baseline stays the disk text); the disk file is never
    /// written. A mismatched snapshot is discarded and reported as a warning.
    pub(super) fn hot_exit_restore_workspace(&self) -> HotExitRestoreReport {
        let mut report = HotExitRestoreReport::default();
        let Some(root) = self.workspace_root_path() else {
            return report;
        };
        let app_data_dir = self.hot_exit_app_data_dir();
        let restore = match hot_exit::restore(&app_data_dir, &root) {
            Ok(Some(restore)) => restore,
            // No snapshot: startup continues normally.
            Ok(None) => return report,
            // Corrupt file, foreign root or I/O failure: log and continue normally.
            Err(error) => {
                crate::crash_log::record_warning(
                    "hot_exit_restore",
                    &format!(
                        "Failed to restore hot-exit snapshot for '{}': {error}",
                        skarn_fs::display_path(&root)
                    ),
                );
                return report;
            }
        };

        for path in restore.missing_files {
            report.warnings.push(format!(
                "Unsaved edits for '{path}' were not restored because the file no longer exists."
            ));
        }
        for buffer in restore.buffers {
            match self.hot_exit_restore_buffer(&root, &buffer) {
                Ok(Some(snapshot)) => report.restored.push(snapshot),
                Ok(None) => {}
                Err(warning) => report.warnings.push(warning),
            }
        }

        if report.restored.is_empty() {
            // Every entry was stale or missing: remove the snapshot so the
            // same warning is not raised on every start.
            if let Err(error) = hot_exit::cleanup_workspace(&app_data_dir, &root) {
                crate::crash_log::record_warning(
                    "hot_exit_cleanup",
                    &format!(
                        "Failed to clean up stale hot-exit snapshot for '{}': {error}",
                        skarn_fs::display_path(&root)
                    ),
                );
            }
        } else {
            // Replace the snapshot with the buffers that actually restored,
            // which also drops discarded entries and refreshes the digests.
            self.hot_exit_save_sync();
        }
        self.hot_exit_prune_stale();
        report
    }

    fn hot_exit_restore_buffer(
        &self,
        root: &std::path::Path,
        buffer: &hot_exit::HotExitBuffer,
    ) -> Result<Option<BufferSnapshotDto>, String> {
        let changed = format!(
            "Unsaved edits for '{}' were discarded because the file changed on disk.",
            buffer.path
        );
        let changed_since = hot_exit::disk_changed(root, buffer).unwrap_or(true);
        if changed_since {
            return Err(changed);
        }

        let opened = match self.with_workspace(|workspace| workspace.open_file(&buffer.path)) {
            Ok(opened) => opened,
            Err(_) => {
                return Err(format!(
                    "Unsaved edits for '{}' were discarded because the file could not be reopened.",
                    buffer.path
                ))
            }
        };
        // Never replace a buffer that already holds local edits (for example
        // a restore racing a reopen).
        if opened.dirty {
            return Ok(None);
        }
        self.hot_exit_record_digest(&root.join(opened.path.as_str()), &opened.text);

        // Compare the text that `open_file` actually read with the digest in
        // the snapshot. This closes the window between `disk_changed` and the
        // read: a file rewritten in that gap is discarded, not overlaid.
        let disk_matches = buffer
            .disk_digest
            .as_deref()
            .is_some_and(|expected| hot_exit::digest_bytes(opened.text.as_bytes()) == expected);
        if !disk_matches {
            if let Err(err) =
                self.with_workspace(|workspace| workspace.close_buffer(&opened.buffer_id))
            {
                crate::crash_log::record_warning(
                    "hot_exit_close_stale_buffer",
                    &format!(
                        "Failed to close stale hot-exit buffer '{}': {}",
                        buffer.path, err.message
                    ),
                );
            }
            return Err(changed);
        }
        if opened.text == buffer.text {
            // Nothing dirty to replay; the snapshot entry was stale.
            return Ok(None);
        }

        let change = hot_exit_replace_all(&opened.text, &buffer.text);
        if self
            .with_workspace(|workspace| {
                workspace.apply_change(&opened.buffer_id, opened.version, &[change])
            })
            .is_err()
        {
            if let Err(err) =
                self.with_workspace(|workspace| workspace.close_buffer(&opened.buffer_id))
            {
                crate::crash_log::record_warning(
                    "hot_exit_close_failed_replay",
                    &format!(
                        "Failed to close unreplayable hot-exit buffer '{}': {}",
                        buffer.path, err.message
                    ),
                );
            }
            return Err(format!(
                "Unsaved edits for '{}' could not be replayed and were discarded.",
                buffer.path
            ));
        }
        if let Some(selection) = buffer.selection.clone() {
            if let Err(err) = self
                .with_workspace(|workspace| workspace.set_selection(&opened.buffer_id, selection))
            {
                crate::crash_log::record_warning(
                    "hot_exit_restore_selection",
                    &format!(
                        "Failed to restore selection for '{}': {}",
                        buffer.path, err.message
                    ),
                );
            }
        }
        match self.with_workspace(|workspace| workspace.buffer(&opened.buffer_id)) {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(_) => Ok(None),
        }
    }

    /// Restore and publish: one `BufferSnapshot` per recovered buffer plus a
    /// warning toast for every snapshot that was discarded.
    pub(super) fn publish_hot_exit_restore(&self, request_id: Option<skarn_protocol::RequestId>) {
        let report = self.hot_exit_restore_workspace();
        for buffer in report.restored {
            self.record_event(FrontendEvent::BufferSnapshot(buffer), request_id.clone());
        }
        for warning in report.warnings {
            self.record_event(
                FrontendEvent::Toast(ToastDto {
                    severity: ToastSeverity::Warning,
                    message: warning,
                }),
                request_id.clone(),
            );
        }
    }

    /// Record the disk digest after a buffer was opened or saved, so the next
    /// snapshot needs no extra disk read.
    pub(super) fn hot_exit_record_buffer_digest(&self, buffer: &BufferSnapshotDto) {
        if let Some(root) = self.workspace_root_path() {
            let absolute = root.join(buffer.path.as_str());
            self.hot_exit_record_digest(&absolute, &buffer.text);
        }
    }

    /// `KeepBufferEdits` makes the current disk text the saved baseline; the
    /// digest must follow it, or a later restore would misjudge the disk.
    pub(super) fn hot_exit_keep_buffer_digest(&self, buffer: &BufferSnapshotDto) {
        let Some(root) = self.workspace_root_path() else {
            return;
        };
        let absolute = root.join(buffer.path.as_str());
        if buffer.dirty {
            match std::fs::read(&absolute) {
                Ok(bytes) => {
                    self.hot_exit_store_digest(absolute, Some(hot_exit::digest_bytes(&bytes)))
                }
                Err(_) => self.hot_exit_store_digest(absolute, None),
            }
        } else {
            self.hot_exit_record_digest(&absolute, &buffer.text);
        }
    }

    #[cfg(test)]
    pub(super) fn hot_exit_flush(&self) {
        self.hot_exit_writer.flush(Duration::from_secs(10));
    }
}

#[test]
fn hot_exit_worker_releases_its_owner_and_observes_shutdown() {
    let core_id = skarn_protocol::CoreInstanceId::new(Uuid::new_v4().to_string()).unwrap();
    let log = Arc::new(EventLog::new(core_id));
    let weak_log = Arc::downgrade(&log);
    let writer = HotExitWriter::new(Arc::downgrade(&log));
    let weak = Arc::downgrade(&writer);
    let state = Arc::clone(&writer.state);
    let dir = tempfile::tempdir().unwrap();
    writer.submit(HotExitJob::Prune {
        app_data_dir: dir.path().to_owned(),
    });
    writer.flush(Duration::from_secs(5));
    // Worker must not keep EventLog alive (prevents foreign-thread broadcast
    // channel closure from waking gpui TestScheduler during teardown).
    drop(log);
    assert!(weak_log.upgrade().is_none());
    drop(writer);
    assert!(weak.upgrade().is_none());
    let guard = state.lock().unwrap();
    assert!(guard.closed && !guard.writing && guard.pending.is_none());
}
