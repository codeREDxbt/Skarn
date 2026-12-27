//! Workspace, file-buffer, search, and git service for the Tauri shell.
//!
//! The frontend never touches the filesystem directly. This module owns the
//! canonical workspace root, the open-buffer table, and the optional git
//! handle, and it converts every result into the versioned DTOs from
//! skarn-protocol.

use std::{
    collections::BTreeMap,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
};

use skarn_protocol::{
    BufferChangedDto, BufferConflictClearedDto, BufferConflictDto, BufferId, BufferSnapshotDto,
    FileTreeDto, FileTreeNodeDto, FileTreeNodeKind, GitBranchDto, GitBranchesReplyDto,
    GitCommitReplyDto, GitConflictSideDto, GitDiffDto, GitFileDto, GitLogEntryDto, GitLogReplyDto,
    GitStashEntryDto, GitStashesReplyDto, GitStatusDto, SearchHitDto, SearchQueryDto,
    SearchResultsDto, Selection, TextChange, TextPosition, WorkspacePath,
};

/// Maximum size of a file that may be opened in the text editor.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

/// Maximum number of search hits returned to the frontend.
const MAX_SEARCH_HITS: usize = 500;

/// A stable, machine-readable workspace service error.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceError {
    /// Stable error code consumed by the frontend.
    pub code: &'static str,
    /// Human-readable detail (never required for control flow).
    pub message: String,
}

impl WorkspaceError {
    /// Construct an error with a stable code and a human-readable message.
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for WorkspaceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WorkspaceError {}

/// Result type returned by [Workspace] operations.
pub type WsResult<T> = Result<T, WorkspaceError>;

/// One open buffer a disk refresh could not reload.
///
/// The tab stays open: the caller reports the reason, never drops the buffer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SkippedBufferRefresh {
    /// The workspace-relative path that could not be reloaded.
    pub path: WorkspacePath,
    /// Stable reason code (`file_missing`, `binary_file`, `file_too_large`,
    /// `io_error`).
    pub code: &'static str,
    /// Human-readable detail for the toast.
    pub message: String,
}

/// The result of [Workspace::refresh_clean_buffers].
///
/// `updated` holds the bumped snapshots, `dirty` the buffers left untouched
/// because they hold unsaved edits, `conflicts` the dirty buffers whose disk
/// file also changed (the caller must offer a Reload/Keep choice), and
/// `skipped` the buffers whose disk file disappeared or can no longer be read
/// as editor text.
#[derive(Clone, Debug, Default)]
pub struct BufferRefreshOutcome {
    /// Clean buffers whose text changed on disk, each with one version bump.
    pub updated: Vec<BufferSnapshotDto>,
    /// Dirty buffers (local edits preserved) — reported so the user can save.
    pub dirty: Vec<WorkspacePath>,
    /// Dirty buffers that changed on disk; their local text is preserved.
    pub conflicts: Vec<BufferConflictDto>,
    /// Conflicts cleared because the disk change reverted or was reloaded.
    pub cleared: Vec<BufferConflictClearedDto>,
    /// Buffers the refresh could not reload; their tabs stay intact.
    pub skipped: Vec<SkippedBufferRefresh>,
}

/// One open text buffer and its saved baseline.
struct BufferState {
    id: BufferId,
    path: WorkspacePath,
    abs_path: PathBuf,
    language: String,
    text: String,
    saved_text: String,
    version: u64,
    selection: Option<Selection>,
}

impl BufferState {
    fn snapshot(&self) -> BufferSnapshotDto {
        BufferSnapshotDto {
            buffer_id: self.id.clone(),
            path: self.path.clone(),
            language: self.language.clone(),
            text: self.text.clone(),
            version: self.version,
            dirty: self.text != self.saved_text,
            selection: self.selection.clone(),
        }
    }
}

/// One clean buffer captured for a disk refresh, before the read.
///
/// The capture carries the version and text the refresh saw, so the apply
/// phase can detect an edit that landed while the file was being read.
struct RefreshCandidate {
    key: String,
    path: WorkspacePath,
    abs_path: PathBuf,
    version: u64,
    /// The local buffer text at capture time.
    text: String,
}

/// Live workspace trust and privacy state shared between `DesktopState`,
/// `SessionEngine`, and `WorkspaceSnapshot` capture/recheck.
pub struct LiveTrustState {
    trusted: AtomicBool,
    epoch: AtomicU64,
    local_only: AtomicBool,
    workspace_local_only: Mutex<Option<bool>>,
}

impl LiveTrustState {
    pub fn new(trusted: bool, local_only: bool) -> Self {
        Self {
            trusted: AtomicBool::new(trusted),
            epoch: AtomicU64::new(1),
            local_only: AtomicBool::new(local_only),
            workspace_local_only: Mutex::new(None),
        }
    }

    pub fn is_trusted(&self) -> bool {
        self.trusted.load(Ordering::SeqCst)
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    pub fn set_trusted(&self, trusted: bool) -> u64 {
        self.trusted.store(trusted, Ordering::SeqCst);
        self.epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn global_local_only(&self) -> bool {
        self.local_only.load(Ordering::SeqCst)
    }

    pub fn set_global_local_only(&self, local_only: bool) {
        self.local_only.store(local_only, Ordering::SeqCst);
    }

    pub fn workspace_local_only(&self) -> Option<bool> {
        *self
            .workspace_local_only
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn set_workspace_local_only(&self, override_val: Option<bool>) {
        *self
            .workspace_local_only
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = override_val;
    }

    pub fn effective_local_only(&self) -> bool {
        self.workspace_local_only()
            .unwrap_or_else(|| self.global_local_only())
    }
}

/// Live `skarn_decision::WorkspaceStateReader` backed by `Workspace::buffers`
/// and `LiveTrustState`.
pub struct DesktopWorkspaceReader {
    root: PathBuf,
    workspace: Arc<Mutex<Option<Workspace>>>,
    trust: Arc<LiveTrustState>,
}

impl DesktopWorkspaceReader {
    pub fn new(
        root: PathBuf,
        workspace: Arc<Mutex<Option<Workspace>>>,
        trust: Arc<LiveTrustState>,
    ) -> Self {
        Self {
            root: skarn_decision::canonical_root(&root),
            workspace,
            trust,
        }
    }
}

impl skarn_decision::WorkspaceStateReader for DesktopWorkspaceReader {
    fn workspace_root(&self) -> &Path {
        &self.root
    }

    fn git_head(&self) -> Option<String> {
        None
    }

    fn workspace_trusted(&self) -> bool {
        self.trust.is_trusted()
    }

    fn trust_epoch(&self) -> u64 {
        self.trust.epoch()
    }

    fn local_only(&self) -> bool {
        self.trust.effective_local_only()
    }

    fn buffer_state(&self, rel_path: &str) -> Option<skarn_decision::BufferSnapshotState> {
        let guard = self
            .workspace
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let workspace = guard.as_ref()?;
        if !skarn_decision::same_path(workspace.root(), &self.root) {
            return None;
        }
        workspace.buffer_snapshot_for_path(rel_path)
    }
}

/// The workspace service behind the Tauri command layer.
pub struct Workspace {
    root: PathBuf,
    buffers: Mutex<BTreeMap<String, BufferState>>,
    /// P2 gap 3: in-memory external-change markers, keyed by the buffer path.
    /// Nothing here is persisted; a restart simply has no conflict.
    conflicts: Mutex<BTreeMap<String, BufferConflictDto>>,
    /// The buffer the user most recently opened or selected. Bootstrap
    /// reports this instead of the first path-sorted buffer, so a tab switch
    /// or a close never jumps to an unrelated tab. Lock order is always
    /// `buffers` then `active`; no path takes them in the other order.
    active: Mutex<Option<BufferId>>,
    git: Arc<Mutex<Option<skarn_git::GitRepo>>>,
}

impl Workspace {
    /// Open a canonical workspace root.
    ///
    /// The path must exist and be a directory. A git repository is opened
    /// when one is discoverable; a plain folder is a valid workspace.
    pub fn open(root: PathBuf) -> WsResult<Self> {
        let metadata = fs::metadata(&root).map_err(|err| {
            let code = if err.kind() == io::ErrorKind::NotFound {
                "not_a_directory"
            } else {
                "io_error"
            };
            WorkspaceError::new(
                code,
                format!(
                    "cannot open workspace root '{}': {err}",
                    skarn_fs::display_path(&root)
                ),
            )
        })?;
        if !metadata.is_dir() {
            return Err(WorkspaceError::new(
                "not_a_directory",
                format!(
                    "workspace root '{}' is not a directory",
                    skarn_fs::display_path(&root)
                ),
            ));
        }
        let root = fs::canonicalize(&root).map_err(|err| {
            WorkspaceError::new(
                "io_error",
                format!(
                    "cannot canonicalize workspace root '{}': {err}",
                    skarn_fs::display_path(&root)
                ),
            )
        })?;
        let git = skarn_git::GitRepo::open(&root).ok();
        Ok(Self {
            root,
            buffers: Mutex::new(BTreeMap::new()),
            conflicts: Mutex::new(BTreeMap::new()),
            active: Mutex::new(None),
            git: Arc::new(Mutex::new(git)),
        })
    }

    /// The canonical workspace root.
    pub fn root(&self) -> &std::path::Path {
        &self.root
    }

    /// Stage 3: look up open buffer revision/dirty state by workspace-relative path.
    pub fn buffer_snapshot_for_path(
        &self,
        rel_path: &str,
    ) -> Option<skarn_decision::BufferSnapshotState> {
        let trimmed = rel_path.trim().replace('\\', "/");
        let normalized = trimmed.strip_prefix("./").unwrap_or(&trimmed);
        let key = Self::normalize_relative(normalized).ok()?;
        let buffers = self.buffers_lock();
        buffers
            .get(&key)
            .map(|state| skarn_decision::BufferSnapshotState {
                revision: state.version,
                dirty: state.text != state.saved_text,
            })
    }

    /// Stage 3: whether `rel_path` currently has an open dirty editor buffer.
    #[allow(dead_code)]
    pub fn has_dirty_buffer(&self, rel_path: &str) -> bool {
        self.buffer_snapshot_for_path(rel_path)
            .is_some_and(|b| b.dirty)
    }

    /// Perform an Explorer mutation while preventing concurrent buffer edits.
    pub fn explorer_mutate(
        &self,
        paths: &[PathBuf],
        action: impl FnOnce() -> Result<(), String>,
    ) -> Result<Vec<BufferSnapshotDto>, String> {
        let buffers = self.buffers_lock();
        if buffers
            .values()
            .any(|buffer| paths.iter().any(|path| buffer.abs_path.starts_with(path)))
        {
            return Err("Close open files in this entry before renaming or deleting it. Save any unsaved changes first.".into());
        }
        action()?;
        Ok(Vec::new())
    }

    /// The workspace folder name, or the full path when it has no file name.
    pub fn display_name(&self) -> String {
        let plain = skarn_fs::strip_verbatim_path(&self.root);
        plain
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| skarn_fs::display_path(&plain))
    }

    /// Build the workspace tree, with relative slash-separated paths.
    pub fn tree(&self) -> WsResult<FileTreeDto> {
        let tree = skarn_fs::tree::build_tree(&self.root);
        Ok(FileTreeDto {
            root: Some(self.tree_node_to_dto(&tree, true)?),
        })
    }

    /// Open a workspace-relative file as a text buffer.
    ///
    /// Re-opening an already open file returns its current buffer without
    /// touching the disk, so unsaved edits are preserved.
    pub fn open_file(&self, rel: &str) -> WsResult<BufferSnapshotDto> {
        let rel = Self::normalize_relative(rel)?;
        let mut buffers = self.buffers_lock();
        if let Some(snapshot) = buffers.get(&rel).map(BufferState::snapshot) {
            // Re-selecting an already-open file made it active in the old
            // single-buffer day; keep that behavior for bootstrap.
            *self
                .active
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = Some(snapshot.buffer_id.clone());
            return Ok(snapshot);
        }

        let abs_path = self.resolve_relative(&rel, false)?;
        let text = Self::read_editor_text(&abs_path, &rel)?;

        let id = Self::buffer_id_for(&rel)?;
        let path = WorkspacePath::new(&rel).map_err(invalid_path_error)?;
        let state = BufferState {
            id: id.clone(),
            path,
            abs_path,
            language: language_for(Path::new(&rel)).to_owned(),
            text: text.clone(),
            saved_text: text,
            version: 1,
            selection: None,
        };
        let snapshot = state.snapshot();
        buffers.insert(rel, state);
        *self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(id);
        Ok(snapshot)
    }

    /// Every open buffer, sorted by workspace-relative path.
    pub fn buffers(&self) -> Vec<BufferSnapshotDto> {
        self.buffers_lock()
            .values()
            .map(BufferState::snapshot)
            .collect()
    }

    /// The buffer bootstrap should report as active. `None` only when no
    /// buffer is open (or the recorded id somehow is not in the table).
    pub fn active_buffer_id(&self) -> Option<skarn_protocol::BufferId> {
        let buffers = self.buffers_lock();
        let active = self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        active
            .as_ref()
            .filter(|id| buffers.values().any(|state| &state.id == *id))
            .cloned()
            .or_else(|| buffers.values().next().map(|state| state.id.clone()))
    }

    /// Record the user's tab selection. Unknown ids are rejected, so a stale
    /// frontend cannot make bootstrap point at a closed buffer.
    pub fn set_active_buffer(&self, id: &skarn_protocol::BufferId) -> WsResult<()> {
        {
            let buffers = self.buffers_lock();
            if !buffers.values().any(|state| &state.id == id) {
                return Err(unknown_buffer_error(id));
            }
        }
        *self
            .active
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(id.clone());
        Ok(())
    }

    /// Return one open buffer by id.
    #[allow(dead_code)]
    pub fn buffer(&self, id: &skarn_protocol::BufferId) -> WsResult<BufferSnapshotDto> {
        self.buffers_lock()
            .values()
            .find(|state| &state.id == id)
            .map(BufferState::snapshot)
            .ok_or_else(|| unknown_buffer_error(id))
    }

    /// Close an open buffer without saving it.
    ///
    /// When the closed buffer was active, selection moves to its nearest
    /// remaining neighbor (the previous path, else the next), never to the
    /// alphabetically first tab.
    pub fn close_buffer(&self, id: &skarn_protocol::BufferId) -> WsResult<()> {
        let mut buffers = self.buffers_lock();
        let key = buffers
            .iter()
            .find(|(_, state)| &state.id == id)
            .map(|(key, _)| key.clone())
            .ok_or_else(|| unknown_buffer_error(id))?;

        let was_active = {
            let active = self
                .active
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            active.as_ref() == Some(id)
        };
        buffers.remove(&key);

        if was_active {
            let next = buffers
                .range(..key.clone())
                .next_back()
                .or_else(|| buffers.range(key..).next())
                .map(|(_, state)| state.id.clone());
            drop(buffers);
            *self
                .active
                .lock()
                .unwrap_or_else(|poison| poison.into_inner()) = next;
        }
        Ok(())
    }

    /// Save a buffer atomically and clear its dirty flag.
    pub fn save_buffer(
        &self,
        id: &skarn_protocol::BufferId,
    ) -> WsResult<skarn_protocol::BufferSnapshotDto> {
        let mut buffers = self.buffers_lock();
        let state = buffers
            .values_mut()
            .find(|state| &state.id == id)
            .ok_or_else(|| unknown_buffer_error(id))?;
        atomic_write(&state.abs_path, state.text.as_bytes()).map_err(|err| {
            WorkspaceError::new(
                "io_error",
                format!("cannot save '{}': {err}", state.path.as_str()),
            )
        })?;
        state.saved_text.clone_from(&state.text);
        Ok(state.snapshot())
    }

    /// Remove and return one buffer's external-change marker.
    ///
    /// Saving the local text makes it the disk text, so the conflict is
    /// resolved: the command layer emits `BufferConflictCleared` when this
    /// returns `Some`.
    pub fn take_conflict(&self, id: &skarn_protocol::BufferId) -> Option<BufferConflictClearedDto> {
        let buffers = self.buffers_lock();
        let (key, path) = buffers
            .iter()
            .find(|(_, state)| &state.id == id)
            .map(|(key, state)| (key.clone(), state.path.clone()))?;
        drop(buffers);
        self.conflicts_lock()
            .remove(&key)
            .map(|conflict| BufferConflictClearedDto {
                buffer_id: conflict.buffer_id,
                path,
            })
    }

    /// Apply one versioned batch of UTF-16 text edits.
    pub fn apply_change(
        &self,
        id: &skarn_protocol::BufferId,
        version: u64,
        changes: &[skarn_protocol::TextChange],
    ) -> WsResult<skarn_protocol::BufferChangedDto> {
        let mut buffers = self.buffers_lock();
        let state = buffers
            .values_mut()
            .find(|state| &state.id == id)
            .ok_or_else(|| unknown_buffer_error(id))?;
        if state.version != version {
            return Err(WorkspaceError::new(
                "stale_buffer_version",
                format!(
                    "buffer version {version} does not match current version {}",
                    state.version
                ),
            ));
        }

        let mut text = state.text.clone();
        apply_changes_to_text(&mut text, changes)?;
        let next_version = state
            .version
            .checked_add(1)
            .ok_or_else(|| WorkspaceError::new("io_error", "buffer version counter overflowed"))?;
        state.text = text;
        state.version = next_version;
        Ok(BufferChangedDto {
            buffer_id: state.id.clone(),
            version: state.version,
            changes: changes.to_vec(),
        })
    }

    /// Store the last known selection for a buffer.
    pub fn set_selection(
        &self,
        id: &skarn_protocol::BufferId,
        selection: skarn_protocol::Selection,
    ) -> WsResult<()> {
        let mut buffers = self.buffers_lock();
        let state = buffers
            .values_mut()
            .find(|state| &state.id == id)
            .ok_or_else(|| unknown_buffer_error(id))?;
        state.selection = Some(selection);
        Ok(())
    }

    /// Reload every **clean** open buffer from disk, leaving dirty buffers
    /// untouched.
    ///
    /// This is the post-run refresh: a workflow (or any external writer) may
    /// have rewritten files while their tabs were open. A clean buffer whose
    /// disk text differs is replaced and its version bumps exactly once; a
    /// buffer with unsaved local edits keeps that text. When such a dirty
    /// buffer's disk text also changed since its saved baseline, a
    /// [`BufferConflictDto`] is reported so the UI can offer Reload/Keep.
    /// A file that disappeared or can no longer be read as editor text is
    /// reported in [`BufferRefreshOutcome::skipped`] and its tab stays open,
    /// so the user can still save, close, or inspect it.
    ///
    /// Disk reads happen outside the buffer lock; the second phase re-checks
    /// that each candidate is still at the version and text it was captured
    /// at, so an edit racing the refresh is never overwritten.
    pub fn refresh_clean_buffers(&self) -> BufferRefreshOutcome {
        let candidates = {
            let buffers = self.buffers_lock();
            buffers
                .iter()
                .map(|(key, state)| RefreshCandidate {
                    key: key.clone(),
                    path: state.path.clone(),
                    abs_path: state.abs_path.clone(),
                    version: state.version,
                    text: state.text.clone(),
                })
                .collect::<Vec<_>>()
        };

        let mut outcome = BufferRefreshOutcome::default();
        let mut reloaded = Vec::new();
        for candidate in candidates {
            let rel = candidate.path.as_str().to_owned();
            match fs::metadata(&candidate.abs_path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    outcome.skipped.push(SkippedBufferRefresh {
                        path: candidate.path,
                        code: "file_missing",
                        message: format!("'{rel}' no longer exists on disk"),
                    });
                    continue;
                }
                Err(err) => {
                    outcome.skipped.push(SkippedBufferRefresh {
                        path: candidate.path,
                        code: "io_error",
                        message: format!("cannot stat '{rel}': {err}"),
                    });
                    continue;
                }
                Ok(metadata) if !metadata.is_file() => {
                    outcome.skipped.push(SkippedBufferRefresh {
                        path: candidate.path,
                        code: "io_error",
                        message: format!("'{rel}' is no longer a regular file"),
                    });
                    continue;
                }
                Ok(_) => {}
            }
            match Self::read_editor_text(&candidate.abs_path, &rel) {
                Ok(text) => reloaded.push((candidate, text)),
                Err(error) => outcome.skipped.push(SkippedBufferRefresh {
                    path: candidate.path,
                    code: error.code,
                    message: error.message,
                }),
            }
        }

        let mut buffers = self.buffers_lock();
        let mut conflicts = self.conflicts_lock();
        for (candidate, text) in reloaded {
            let Some(state) = buffers.get_mut(&candidate.key) else {
                // The tab was closed while the disk read ran; nothing to update.
                continue;
            };
            if state.version != candidate.version || state.text != candidate.text {
                // Edited (or already refreshed) while the disk read ran: leave
                // the current text and version alone. The next refresh sees it.
                continue;
            }
            let dirty = state.text != state.saved_text;
            if dirty {
                outcome.dirty.push(state.path.clone());
                if text == state.saved_text {
                    // The disk still matches the saved baseline: the local
                    // edits are the only difference. Any old marker is stale.
                    if conflicts.remove(&candidate.key).is_some() {
                        outcome.cleared.push(BufferConflictClearedDto {
                            buffer_id: state.id.clone(),
                            path: state.path.clone(),
                        });
                    }
                    continue;
                }
                let conflict = BufferConflictDto {
                    buffer_id: state.id.clone(),
                    path: state.path.clone(),
                };
                conflicts.insert(candidate.key.clone(), conflict.clone());
                outcome.conflicts.push(conflict);
                continue;
            }
            let cleared = conflicts
                .remove(&candidate.key)
                .map(|_| BufferConflictClearedDto {
                    buffer_id: state.id.clone(),
                    path: state.path.clone(),
                });
            if let Some(cleared) = cleared {
                outcome.cleared.push(cleared);
            }
            if state.text == text {
                continue;
            }
            let Some(next_version) = state.version.checked_add(1) else {
                outcome.skipped.push(SkippedBufferRefresh {
                    path: state.path.clone(),
                    code: "io_error",
                    message: format!(
                        "buffer version counter overflowed for '{}'",
                        state.path.as_str()
                    ),
                });
                continue;
            };
            state.text = text.clone();
            state.saved_text = text;
            state.version = next_version;
            outcome.updated.push(state.snapshot());
        }
        outcome
    }

    /// Reload one conflicting buffer from disk, discarding the local edits.
    ///
    /// The caller only offers this while a conflict is stored; asking for a
    /// buffer with no conflict is a typed error rather than a silent reload,
    /// so a stale banner cannot throw away edits.
    pub fn reload_buffer_from_disk(
        &self,
        id: &skarn_protocol::BufferId,
    ) -> WsResult<BufferSnapshotDto> {
        self.reload_buffer_with_reader(id, Self::read_editor_text)
    }

    fn reload_buffer_with_reader(
        &self,
        id: &skarn_protocol::BufferId,
        read: impl FnOnce(&Path, &str) -> WsResult<String>,
    ) -> WsResult<BufferSnapshotDto> {
        let (key, path, abs_path, version) = {
            let buffers = self.buffers_lock();
            let (key, state) = buffers
                .iter()
                .find(|(_, state)| &state.id == id)
                .ok_or_else(|| unknown_buffer_error(id))?;
            (
                key.clone(),
                state.path.clone(),
                state.abs_path.clone(),
                state.version,
            )
        };
        {
            let conflicts = self.conflicts_lock();
            if !conflicts.contains_key(&key) {
                return Err(WorkspaceError::new(
                    "no_buffer_conflict",
                    format!("'{}' has no external change to reload", path.as_str()),
                ));
            }
        }

        let text = read(&abs_path, path.as_str())?;
        let mut buffers = self.buffers_lock();
        let mut conflicts = self.conflicts_lock();
        // Keep wins if the two decisions race: never discard text after the
        // user cleared the marker while the disk read was in flight.
        if !conflicts.contains_key(&key) {
            return Err(WorkspaceError::new(
                "no_buffer_conflict",
                format!("'{}' has no external change to reload", path.as_str()),
            ));
        }
        let state = buffers
            .get_mut(&key)
            .ok_or_else(|| unknown_buffer_error(id))?;
        if state.version != version {
            return Err(WorkspaceError::new(
                "stale_buffer_version",
                "The buffer changed while disk text was loading. Review the conflict again.",
            ));
        }
        // Keep the conflict until the disk read succeeds; a failed read leaves
        // the banner up so the user can retry or keep the local edits.
        let next_version = state
            .version
            .checked_add(1)
            .ok_or_else(|| WorkspaceError::new("io_error", "buffer version counter overflowed"))?;
        state.text = text.clone();
        state.saved_text = text;
        state.version = next_version;
        let snapshot = state.snapshot();
        conflicts.remove(&key);
        Ok(snapshot)
    }

    /// Keep the local edits for a conflicting buffer and clear the marker.
    pub fn keep_buffer_edits(&self, id: &skarn_protocol::BufferId) -> WsResult<BufferSnapshotDto> {
        let (key, path, absolute) = {
            let buffers = self.buffers_lock();
            buffers
                .iter()
                .find(|(_, state)| &state.id == id)
                .map(|(key, state)| (key.clone(), state.path.clone(), state.abs_path.clone()))
                .ok_or_else(|| unknown_buffer_error(id))?
        };
        let disk_text = Self::read_editor_text(&absolute, path.as_str())?;
        let mut buffers = self.buffers_lock();
        let mut conflicts = self.conflicts_lock();
        if conflicts.remove(&key).is_none() {
            return Err(WorkspaceError::new(
                "no_buffer_conflict",
                format!("'{}' has no external change to keep", path.as_str()),
            ));
        }
        let state = buffers
            .get_mut(&key)
            .ok_or_else(|| unknown_buffer_error(id))?;
        state.saved_text = disk_text;
        Ok(state.snapshot())
    }

    /// This buffer's external-change marker, if any (test/diagnostic seam).
    #[cfg(test)]
    pub fn conflict_for(&self, id: &skarn_protocol::BufferId) -> Option<BufferConflictDto> {
        self.conflicts_lock()
            .values()
            .find(|conflict| &conflict.buffer_id == id)
            .cloned()
    }

    /// Search workspace files, literal or regular-expression per the query.
    /// The interactive entry points supersede the previous search on this
    /// root, so a new query never waits behind a stale monorepo scan.
    ///
    /// The desktop now scans through [`search_root`] off the workspace lock;
    /// this in-place entry point stays for the workspace tests.
    #[cfg(test)]
    pub fn search(&self, query: &SearchQueryDto) -> WsResult<skarn_protocol::SearchResultsDto> {
        search_root(&self.root, query)
    }

    /// Snapshot git status; a non-repository workspace is empty, not an error.
    pub fn git_status(&self) -> WsResult<skarn_protocol::GitStatusDto> {
        let git = self.git_lock();
        match git.as_ref() {
            Some(repo) => {
                let status = repo.status().map_err(git_error)?;
                Ok(self.git_status_to_dto(status))
            }
            None => Ok(GitStatusDto {
                branch: None,
                changed_paths: Vec::new(),
                staged_paths: Vec::new(),
                files: Vec::new(),
                conflicts: Vec::new(),
            }),
        }
    }

    /// Stage one workspace-relative path and return fresh status.
    pub fn git_stage(&self, rel: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stage(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Unstage one workspace-relative path and return fresh status.
    pub fn git_unstage(&self, rel: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.unstage(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Commit the index and return fresh status.
    pub fn git_commit(&self, message: &str) -> WsResult<skarn_protocol::GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.commit(message).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Return the unified diff for one workspace-relative path.
    ///
    /// A staged row shows the HEAD→index side; an unstaged row shows the
    /// index→worktree side. A file with both (git `MM`) shows both, staged
    /// first, so the panel never presents an empty diff for a staged row.
    pub fn git_diff(&self, rel: &str) -> WsResult<skarn_protocol::GitDiffDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let status = repo.status().map_err(git_error)?;
        let entry = status
            .entries
            .iter()
            .find(|entry| self.workspace_relative(&entry.abs_path).as_deref() == Some(&rel));

        let mut parts = Vec::new();
        if let Some(entry) = entry {
            if entry.is_staged() {
                let diff = repo.diff_index(&abs_path).map_err(git_error)?;
                parts.push(diff.to_unified());
            }
            if entry.has_worktree_changes() {
                let diff = repo.diff_workdir(&abs_path).map_err(git_error)?;
                parts.push(diff.to_unified());
            }
        }
        if parts.iter().all(|part| part.is_empty()) {
            // Not in status (a stale row or a path outside the repo): keep
            // the old worktree behavior rather than returning nothing.
            let diff = repo.diff_workdir(&abs_path).map_err(git_error)?;
            parts.push(diff.to_unified());
        }
        let unified_diff = parts
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n");

        let path = WorkspacePath::new(&rel).map_err(invalid_path_error)?;
        Ok(GitDiffDto { path, unified_diff })
    }

    /// Every local branch, with the checked-out one marked `current`.
    pub fn git_branches(&self) -> WsResult<GitBranchesReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let branches = repo.branches().map_err(git_error)?;
        Ok(GitBranchesReplyDto {
            branches: branches
                .into_iter()
                .map(|branch| GitBranchDto {
                    name: branch.name,
                    current: branch.is_current,
                })
                .collect(),
        })
    }

    /// Create a local branch at HEAD, optionally switching to it. If the
    /// switch fails the new branch is removed again, so the repository never
    /// keeps a branch the user did not get to use.
    pub fn git_create_branch(&self, name: &str, checkout: bool) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.create_branch(name, None).map_err(git_error)?;
        if checkout {
            if let Err(err) = repo.switch_branch(name) {
                let _ = repo.delete_branch(name);
                return Err(git_error(err));
            }
        }
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Check out a local branch (safe: local edits that would be overwritten
    /// abort the switch) and return fresh status.
    pub fn git_switch_branch(&self, name: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.switch_branch(name).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Delete a local branch. The checked-out branch and an unmerged branch
    /// are refused, so the command can never orphan commits.
    pub fn git_delete_branch(&self, name: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.delete_branch(name).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// The newest `count` commits reachable from HEAD, newest first. With
    /// `rel`, only commits that touched that workspace-relative path.
    pub fn git_log(&self, count: u32, rel: Option<&str>) -> WsResult<GitLogReplyDto> {
        let path = match rel {
            Some(rel) => {
                let rel = Self::normalize_relative(rel)?;
                Some(self.resolve_relative(&rel, true)?)
            }
            None => None,
        };
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let commits = repo
            .log(count as usize, path.as_deref())
            .map_err(git_error)?;
        Ok(GitLogReplyDto {
            commits: commits
                .into_iter()
                .map(|commit| GitLogEntryDto {
                    sha: commit.id,
                    summary: commit.summary,
                    author: commit.author_name,
                    timestamp: commit.time_unix,
                })
                .collect(),
        })
    }

    /// One commit's metadata, message, and bounded unified patch.
    pub fn git_show_commit(&self, sha: &str) -> WsResult<GitCommitReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let detail = repo.show_commit(sha).map_err(git_error)?;
        let info = detail.info;
        // The panel needs a non-empty message to render the detail; a commit
        // with an empty message falls back to its summary, then its short id.
        let message = if !info.message.is_empty() {
            info.message
        } else if !info.summary.is_empty() {
            info.summary.clone()
        } else {
            info.short_id.clone()
        };
        Ok(GitCommitReplyDto {
            sha: info.id,
            summary: info.summary,
            author: info.author_name,
            timestamp: info.time_unix,
            message,
            unified_diff: detail.patch,
        })
    }

    /// Discard every local change to one path (working tree and index). An
    /// untracked or newly staged file is deleted; a conflicted path is refused.
    pub fn git_discard(&self, rel: &str) -> WsResult<GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.discard_all(&abs_path).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Stage every working-tree change (adds, edits, deletions; never a
    /// conflicted entry, which needs an explicit resolution).
    pub fn git_stage_all(&self) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stage_all().map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Reset the whole index to HEAD.
    pub fn git_unstage_all(&self) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.unstage_all().map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Park the working tree + index in a new stash.
    pub fn git_stash_save(&self, message: Option<&str>) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_push(message).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Every stash entry, newest first.
    pub fn git_stash_list(&self) -> WsResult<GitStashesReplyDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        let stashes = repo.stash_list().map_err(git_error)?;
        Ok(GitStashesReplyDto {
            stashes: stashes
                .into_iter()
                .map(|entry| GitStashEntryDto {
                    index: u32::try_from(entry.index).unwrap_or(u32::MAX),
                    message: entry.message,
                })
                .collect(),
        })
    }

    /// Apply `stash@{index}` and keep the entry.
    pub fn git_stash_apply(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_apply(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Apply `stash@{index}` and drop it.
    pub fn git_stash_pop(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_pop(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Drop `stash@{index}` without applying it.
    pub fn git_stash_drop(&self, index: u32) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.stash_drop(index as usize).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Merge one local branch into the current HEAD. A fast-forward moves the
    /// branch; a true merge leaves the index staged (and reports conflicts in
    /// the returned status) for a later `git_commit`.
    pub fn git_merge(&self, branch: &str) -> WsResult<GitStatusDto> {
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.merge_branch(branch).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    /// Keep one side of a conflicted path and stage it as resolved.
    pub fn git_resolve_conflict(
        &self,
        rel: &str,
        side: GitConflictSideDto,
    ) -> WsResult<GitStatusDto> {
        let rel = Self::normalize_relative(rel)?;
        let abs_path = self.resolve_relative(&rel, true)?;
        let side = match side {
            GitConflictSideDto::Ours => skarn_git::ConflictSide::Ours,
            GitConflictSideDto::Theirs => skarn_git::ConflictSide::Theirs,
        };
        let git = self.git_lock();
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        repo.resolve_conflict(&abs_path, side).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(self.git_status_to_dto(status))
    }

    // Fetch, pull and push deliberately live on [`GitNetwork`]: the desktop
    // captures this handle, drops the workspace guard, and only then runs the
    // bounded network call, so save/tree/search never queue behind it.
    /// Capture an owned handle to this workspace's repository for a network
    /// operation run outside the workspace mutex.
    pub fn git_network(&self) -> GitNetwork {
        GitNetwork {
            root: self.root.clone(),
            git: Arc::clone(&self.git),
        }
    }

    fn buffers_lock(&self) -> MutexGuard<'_, BTreeMap<String, BufferState>> {
        self.buffers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn conflicts_lock(&self) -> MutexGuard<'_, BTreeMap<String, BufferConflictDto>> {
        self.conflicts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn git_lock(&self) -> MutexGuard<'_, Option<skarn_git::GitRepo>> {
        self.git
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn normalize_relative(rel: &str) -> WsResult<String> {
        if rel.is_empty()
            || rel.chars().any(char::is_control)
            || rel.starts_with(['/', '\\'])
            || rel.as_bytes().get(1).is_some_and(|byte| *byte == b':')
        {
            return Err(invalid_rel(rel));
        }
        let normalized = rel.replace('\\', "/");
        if Path::new(&normalized).is_absolute()
            || normalized.split('/').any(|segment| {
                segment.is_empty() || segment == "." || segment == ".." || segment.contains(':')
            })
        {
            return Err(invalid_rel(rel));
        }
        Ok(normalized)
    }

    fn resolve_relative(&self, normalized: &str, allow_missing: bool) -> WsResult<PathBuf> {
        let candidate = self.root.join(normalized);
        if allow_missing {
            match fs::canonicalize(&candidate) {
                Ok(path) => return self.ensure_inside(path),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    let parent = candidate.parent().ok_or_else(|| invalid_rel(normalized))?;
                    let name = candidate
                        .file_name()
                        .ok_or_else(|| invalid_rel(normalized))?;
                    let parent = fs::canonicalize(parent).map_err(|err| {
                        WorkspaceError::new(
                            "io_error",
                            format!("cannot resolve '{normalized}': {err}"),
                        )
                    })?;
                    let parent = self.ensure_inside(parent)?;
                    let joined = parent.join(name);
                    if joined.starts_with(&self.root) {
                        return Ok(joined);
                    }
                    return Err(path_escape_error(normalized));
                }
                Err(err) => {
                    return Err(WorkspaceError::new(
                        "io_error",
                        format!("cannot resolve '{normalized}': {err}"),
                    ));
                }
            }
        }
        let path = fs::canonicalize(&candidate).map_err(|err| {
            WorkspaceError::new("io_error", format!("cannot resolve '{normalized}': {err}"))
        })?;
        self.ensure_inside(path)
    }

    fn ensure_inside(&self, path: PathBuf) -> WsResult<PathBuf> {
        if path.starts_with(&self.root) {
            Ok(path)
        } else {
            Err(path_escape_error(&path.to_string_lossy()))
        }
    }

    /// Read a file as editor text, applying the same size and text checks as
    /// [`Workspace::open_file`]. Shared so a reload can never accept a file the
    /// editor would have refused.
    fn read_editor_text(abs_path: &Path, rel: &str) -> WsResult<String> {
        let metadata = fs::metadata(abs_path).map_err(|err| {
            WorkspaceError::new("io_error", format!("cannot stat '{rel}': {err}"))
        })?;
        if !metadata.is_file() {
            return Err(WorkspaceError::new(
                "io_error",
                format!("'{rel}' is not a regular file"),
            ));
        }
        if metadata.len() > MAX_FILE_BYTES {
            return Err(WorkspaceError::new(
                "file_too_large",
                format!("'{rel}' exceeds the {MAX_FILE_BYTES} byte editor limit"),
            ));
        }
        let bytes = fs::read(abs_path).map_err(|err| {
            WorkspaceError::new("io_error", format!("cannot read '{rel}': {err}"))
        })?;
        if bytes.len() as u64 > MAX_FILE_BYTES {
            return Err(WorkspaceError::new(
                "file_too_large",
                format!("'{rel}' exceeds the {MAX_FILE_BYTES} byte editor limit"),
            ));
        }
        if bytes.contains(&0) {
            return Err(WorkspaceError::new(
                "binary_file",
                format!("'{rel}' contains NUL bytes and cannot be edited as text"),
            ));
        }
        String::from_utf8(bytes).map_err(|_| {
            WorkspaceError::new("binary_file", format!("'{rel}' is not valid UTF-8 text"))
        })
    }

    fn buffer_id_for(rel: &str) -> WsResult<BufferId> {
        let mut hash = 0xcbf2_9ce4_8422_2325_u64;
        for byte in rel.as_bytes() {
            hash ^= u64::from(*byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        BufferId::new(format!("buf_{hash:016x}")).map_err(|err| {
            WorkspaceError::new(
                "io_error",
                format!("generated invalid buffer id for '{rel}': {err}"),
            )
        })
    }

    fn workspace_relative(&self, path: &Path) -> Option<String> {
        workspace_relative_to(&self.root, path)
    }

    fn tree_node_to_dto(
        &self,
        node: &skarn_fs::tree::FileTreeNode,
        is_root: bool,
    ) -> WsResult<FileTreeNodeDto> {
        let rel = if is_root {
            let name = self.display_name();
            if WorkspacePath::new(&name).is_ok() {
                name
            } else {
                "workspace".to_owned()
            }
        } else {
            self.workspace_relative(&node.path).ok_or_else(|| {
                WorkspaceError::new(
                    "io_error",
                    format!("tree node '{}' escaped the workspace", node.path.display()),
                )
            })?
        };
        let path = WorkspacePath::new(&rel).map_err(invalid_path_error)?;
        let children = node
            .children
            .iter()
            .map(|child| self.tree_node_to_dto(child, false))
            .collect::<WsResult<Vec<_>>>()?;
        Ok(FileTreeNodeDto {
            path,
            name: node.name.clone(),
            kind: if node.is_dir {
                FileTreeNodeKind::Directory
            } else {
                FileTreeNodeKind::File
            },
            children,
        })
    }

    fn git_status_to_dto(&self, status: skarn_git::GitStatus) -> GitStatusDto {
        git_status_to_dto_at(&self.root, status)
    }
}

/// The root with the Windows verbatim prefix removed, so a path returned by
/// git can be matched against the workspace root.
fn plain_root_of(root: &Path) -> PathBuf {
    skarn_fs::strip_verbatim_path(root)
}

/// `path` relative to `root`, in the forward-slash form the protocol uses.
fn workspace_relative_to(root: &Path, path: &Path) -> Option<String> {
    let plain_root = plain_root_of(root);
    let relative = path
        .strip_prefix(root)
        .or_else(|_| path.strip_prefix(&plain_root))
        .ok()?;
    Some(path_to_forward_slashes(relative))
}

fn git_status_to_dto_at(root: &Path, status: skarn_git::GitStatus) -> GitStatusDto {
    let mut changed_paths = Vec::new();
    let mut staged_paths = Vec::new();
    let mut files = Vec::new();
    for entry in status.entries {
        let Some(rel) = workspace_relative_to(root, &entry.abs_path) else {
            continue;
        };
        let Ok(path) = WorkspacePath::new(rel) else {
            continue;
        };
        // P2: the two slots are independent — a file can be staged *and*
        // carry further working-tree edits. Record both facts per file so
        // the panel can render (and act on) each side separately.
        let staged = entry.staged != skarn_git::Slot::Unmodified;
        let worktree = entry.has_worktree_changes();
        if staged {
            staged_paths.push(path.clone());
        }
        changed_paths.push(path.clone());
        files.push(GitFileDto {
            path,
            staged,
            worktree,
        });
    }
    let conflicts = status
        .conflicts
        .iter()
        .filter_map(|path| {
            workspace_relative_to(root, path).and_then(|rel| WorkspacePath::new(rel).ok())
        })
        .collect();
    GitStatusDto {
        branch: status.branch,
        changed_paths,
        staged_paths,
        files,
        conflicts,
    }
}

/// Apply one batch of UTF-16 text edits.
///
/// The wire contract resolves every change against the document *before* the
/// batch, so all ranges are converted to byte offsets against a snapshot of
/// the original text first. Changes must be sorted and non-overlapping; the
/// result is then produced in a single pass. Applying each change against the
/// already-mutated text (the previous behaviour) shifted later ranges and
/// corrupted documents with more than one selection.
fn apply_changes_to_text(text: &mut String, changes: &[TextChange]) -> WsResult<()> {
    let mut resolved: Vec<(usize, usize, &str)> = Vec::with_capacity(changes.len());
    for change in changes {
        let start = byte_offset_for(text, change.start)?;
        let end = byte_offset_for(text, change.end)?;
        if start > end {
            return Err(WorkspaceError::new(
                "invalid_change",
                "text change start is after its end",
            ));
        }
        resolved.push((start, end, change.replacement.as_str()));
    }

    for pair in resolved.windows(2) {
        if pair[1].0 < pair[0].1 {
            return Err(WorkspaceError::new(
                "invalid_change",
                "text changes overlap or are out of order",
            ));
        }
    }

    if resolved.is_empty() {
        return Ok(());
    }

    let mut output = String::with_capacity(text.len());
    let mut cursor = 0;
    for (start, end, replacement) in resolved {
        output.push_str(&text[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&text[cursor..]);
    *text = output;
    Ok(())
}

fn byte_offset_for(text: &str, position: TextPosition) -> WsResult<usize> {
    let mut line_start = 0;
    for _ in 0..position.line {
        let Some(newline) = text[line_start..].find('\n') else {
            return Err(out_of_bounds_change(position));
        };
        line_start += newline + 1;
    }
    let line_end = text[line_start..]
        .find('\n')
        .map(|offset| line_start + offset)
        .unwrap_or(text.len());
    let content_end = if line_end > line_start && text.as_bytes()[line_end - 1] == b'\r' {
        line_end - 1
    } else {
        line_end
    };
    if position.utf16_column == 0 {
        return Ok(line_start);
    }

    let line = &text[line_start..content_end];
    let mut units = 0_u32;
    for (byte_offset, character) in line.char_indices() {
        let next = units + character.len_utf16() as u32;
        if next == position.utf16_column {
            return Ok(line_start + byte_offset + character.len_utf8());
        }
        if position.utf16_column < next {
            return Err(out_of_bounds_change(position));
        }
        units = next;
    }
    if units == position.utf16_column {
        Ok(content_end)
    } else {
        Err(out_of_bounds_change(position))
    }
}

fn language_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("rs") => "rust",
        Some("ts" | "tsx") => "typescript",
        Some("js" | "jsx") => "javascript",
        Some("css") => "css",
        Some("json") => "json",
        Some("md") => "markdown",
        Some("toml") => "toml",
        _ => "text",
    }
}

fn path_to_forward_slashes(path: &Path) -> String {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no parent"))?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no name"))?;

    for _ in 0..100 {
        let sequence = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
        let temporary = parent.join(format!(
            ".{}.skarn-{}-{sequence}.tmp",
            file_name.to_string_lossy(),
            std::process::id()
        ));
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)
        {
            Ok(mut file) => {
                if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
                    drop(file);
                    let _ = fs::remove_file(&temporary);
                    return Err(err);
                }
                drop(file);
                if let Err(err) = fs::rename(&temporary, path) {
                    let _ = fs::remove_file(&temporary);
                    return Err(err);
                }
                return Ok(());
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not allocate a temporary save file",
    ))
}

fn invalid_rel(rel: &str) -> WorkspaceError {
    WorkspaceError::new(
        "invalid_path",
        format!("'{rel}' is not a safe workspace-relative path"),
    )
}

fn invalid_path_error(err: skarn_protocol::ProtocolValidationError) -> WorkspaceError {
    WorkspaceError::new("invalid_path", err.to_string())
}

/// Search `root` without holding the workspace mutex.
///
/// The desktop state calls this after it has issued the cancel for the
/// previous interactive search, so a long scan never blocks the command
/// thread's workspace lock or a newer search.
pub fn search_root(root: &Path, query: &SearchQueryDto) -> WsResult<SearchResultsDto> {
    let fs_query = skarn_fs::search::SearchQuery {
        pattern: query.query.clone(),
        case_sensitive: query.case_sensitive,
        whole_word: query.whole_word,
    };
    let hits = if query.use_regex {
        skarn_fs::search::search_in_files_regex_interactive(root, &fs_query)
    } else {
        skarn_fs::search::search_in_files_interactive(root, &fs_query)
    }
    .map_err(search_error)?;
    let mut mapped = Vec::new();
    for hit in hits.into_iter().take(MAX_SEARCH_HITS) {
        let Some(rel) = workspace_relative_to(root, &hit.path) else {
            continue;
        };
        let Ok(path) = WorkspacePath::new(&rel) else {
            continue;
        };
        let line = u32::try_from(hit.line_number).unwrap_or(u32::MAX);
        let column = hit
            .spans
            .first()
            .map(|span| u32::try_from(span.start.saturating_add(1)).unwrap_or(u32::MAX))
            .unwrap_or(1);
        mapped.push(SearchHitDto {
            path,
            line,
            column,
            preview: hit.line_text,
        });
    }
    Ok(SearchResultsDto {
        request_id: None,
        query: query.clone(),
        hits: mapped,
    })
}

/// A cheap, owned handle to the workspace's git repository.
///
/// It clones the shared `Arc<Mutex<Option<GitRepo>>>`, so the desktop can drop
/// the workspace guard and still run a bounded fetch/pull/push against the
/// *same* repository handle. The inner mutex keeps every git operation on one
/// repository serialized exactly as before, without the workspace mutex.
pub struct GitNetwork {
    root: PathBuf,
    git: Arc<Mutex<Option<skarn_git::GitRepo>>>,
}

impl GitNetwork {
    /// The canonical workspace root this handle was captured from.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Fetch from the branch's remote (or `origin`); output is redacted.
    pub fn fetch(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.fetch(None))
    }

    /// Pull the checked-out branch from its remote. A conflicted pull leaves
    /// the index and merge state in place for explicit resolution.
    pub fn pull(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.pull(None, None))
    }

    /// Push the checked-out branch to its remote, never forced.
    pub fn push(&self) -> WsResult<GitStatusDto> {
        self.run(|repo| repo.push(None, None))
    }

    /// Run one network operation on the captured repository, then map its
    /// fresh authoritative status. The workspace guard is not involved.
    fn run(
        &self,
        action: impl FnOnce(
            &skarn_git::GitRepo,
        ) -> Result<skarn_git::RemoteOutcome, skarn_git::GitError>,
    ) -> WsResult<GitStatusDto> {
        let git = self
            .git
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let repo = git.as_ref().ok_or_else(not_a_git_repo)?;
        action(repo).map_err(git_error)?;
        let status = repo.status().map_err(git_error)?;
        Ok(git_status_to_dto_at(&self.root, status))
    }
}

/// Map a search-engine failure: a bad regex is the user's typo
/// (`invalid_query`), a superseded search is not an error to retry
/// (`search_cancelled`), everything else is I/O.
fn search_error(err: skarn_fs::search::SearchError) -> WorkspaceError {
    let code = match &err {
        skarn_fs::search::SearchError::InvalidPattern(_) => "invalid_query",
        skarn_fs::search::SearchError::Cancelled => "search_cancelled",
        _ => "io_error",
    };
    WorkspaceError::new(code, err.to_string())
}

fn path_escape_error(path: &str) -> WorkspaceError {
    WorkspaceError::new(
        "path_escape",
        format!("'{path}' resolves outside the workspace root"),
    )
}

fn unknown_buffer_error(id: &BufferId) -> WorkspaceError {
    WorkspaceError::new(
        "unknown_buffer",
        format!("buffer '{}' is not open", id.as_str()),
    )
}

fn out_of_bounds_change(position: TextPosition) -> WorkspaceError {
    WorkspaceError::new(
        "invalid_change",
        format!(
            "text position {}:{} is outside the buffer",
            position.line, position.utf16_column
        ),
    )
}

fn not_a_git_repo() -> WorkspaceError {
    WorkspaceError::new(
        "not_a_git_repo",
        "the current workspace is not inside a git repository",
    )
}

fn git_error(err: skarn_git::GitError) -> WorkspaceError {
    let code = match &err {
        skarn_git::GitError::Timeout { .. } => "network_timeout",
        skarn_git::GitError::DirtyWorktree { .. } => "dirty_worktree",
        skarn_git::GitError::NotAGitRepo { .. } => "not_a_git_repo",
        skarn_git::GitError::EmptyRepo { .. } => "empty_repo",
        _ => "git_error",
    };
    WorkspaceError::new(code, err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::{tempdir, TempDir};

    struct Fixture {
        _directory: TempDir,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().expect("tempdir");
            let root = directory.path().join("project");
            fs::create_dir_all(root.join("src/nested")).expect("nested dirs");
            fs::write(
                root.join("src/main.rs"),
                "fn main() {\n    let needle = 1;\n}\n",
            )
            .expect("main.rs");
            fs::write(root.join("src/nested/note.txt"), "nested\n").expect("note");
            fs::write(root.join("README.md"), "# Project\n").expect("readme");
            Self {
                _directory: directory,
                root,
            }
        }

        fn workspace(&self) -> Workspace {
            Workspace::open(self.root.clone()).expect("workspace")
        }
    }

    fn position(line: u32, utf16_column: u32) -> TextPosition {
        TextPosition { line, utf16_column }
    }

    fn change(start: TextPosition, end: TextPosition, replacement: &str) -> TextChange {
        TextChange {
            start,
            end,
            replacement: replacement.to_owned(),
        }
    }

    #[test]
    fn open_rejects_files_and_missing_directories() {
        let fixture = Fixture::new();
        let file_error = Workspace::open(fixture.root.join("README.md"))
            .err()
            .expect("file error");
        assert_eq!(file_error.code, "not_a_directory");
        let missing_error = Workspace::open(fixture.root.join("missing"))
            .err()
            .expect("missing error");
        assert_eq!(missing_error.code, "not_a_directory");
    }

    #[test]
    fn tree_is_relative_and_directories_come_first() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let tree = workspace.tree().expect("tree");
        let root = tree.root.expect("root node");
        assert_eq!(root.path.as_str(), "project");
        assert_eq!(root.kind, FileTreeNodeKind::Directory);
        assert_eq!(root.children[0].path.as_str(), "src");
        assert_eq!(root.children[0].kind, FileTreeNodeKind::Directory);
        let src = &root.children[0];
        assert_eq!(src.children[0].path.as_str(), "src/nested");
        assert_eq!(src.children[1].path.as_str(), "src/main.rs");
        assert_eq!(src.children[1].kind, FileTreeNodeKind::File);
        assert!(src.children[1].children.is_empty());
        assert!(root
            .children
            .iter()
            .any(|child| child.path.as_str() == "README.md"));
    }

    #[test]
    fn open_file_sets_language_and_stable_buffer_id() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let snapshot = workspace.open_file("src\\main.rs").expect("open");
        assert_eq!(snapshot.path.as_str(), "src/main.rs");
        assert_eq!(snapshot.language, "rust");
        assert_eq!(snapshot.version, 1);
        assert!(!snapshot.dirty);
        assert!(snapshot.selection.is_none());
        assert!(snapshot.buffer_id.as_str().starts_with("buf_"));
        assert_eq!(snapshot.buffer_id.as_str().len(), 20);

        let again = workspace.open_file("src/main.rs").expect("reopen");
        assert_eq!(again.buffer_id, snapshot.buffer_id);
    }

    #[test]
    fn language_mapping_covers_common_extensions() {
        assert_eq!(language_for(Path::new("a.tsx")), "typescript");
        assert_eq!(language_for(Path::new("a.jsx")), "javascript");
        assert_eq!(language_for(Path::new("a.css")), "css");
        assert_eq!(language_for(Path::new("a.json")), "json");
        assert_eq!(language_for(Path::new("a.md")), "markdown");
        assert_eq!(language_for(Path::new("a.toml")), "toml");
        assert_eq!(language_for(Path::new("a.unknown")), "text");
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        for path in [
            "",
            "/etc/passwd",
            "\\windows\\system32",
            "C:\\secret.txt",
            "../outside.txt",
            "./README.md",
            "src/../README.md",
            "src//main.rs",
        ] {
            let error = workspace.open_file(path).unwrap_err();
            assert_eq!(error.code, "invalid_path", "path {path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn symlink_escapes_are_rejected_when_symlinks_are_available() {
        use std::os::windows::fs::symlink_file;

        let fixture = Fixture::new();
        let outside = fixture._directory.path().join("outside.txt");
        fs::write(&outside, "outside\n").expect("outside file");
        let link = fixture.root.join("escape.txt");
        if symlink_file(&outside, &link).is_err() {
            return;
        }
        let error = fixture.workspace().open_file("escape.txt").unwrap_err();
        assert_eq!(error.code, "path_escape");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escapes_are_rejected() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let outside = fixture._directory.path().join("outside.txt");
        fs::write(&outside, "outside\n").expect("outside file");
        symlink(&outside, fixture.root.join("escape.txt")).expect("symlink");
        let error = fixture.workspace().open_file("escape.txt").unwrap_err();
        assert_eq!(error.code, "path_escape");
    }

    #[test]
    fn binary_and_oversized_files_are_rejected() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("binary.dat"), [0_u8, 1, 2, 3]).expect("binary");
        fs::write(fixture.root.join("invalid.txt"), [0xff_u8, 0xfe]).expect("invalid");
        let large = fs::File::create(fixture.root.join("large.txt")).expect("large file");
        large
            .set_len(MAX_FILE_BYTES + 1)
            .expect("resize large file");

        let workspace = fixture.workspace();
        assert_eq!(
            workspace.open_file("binary.dat").unwrap_err().code,
            "binary_file"
        );
        assert_eq!(
            workspace.open_file("invalid.txt").unwrap_err().code,
            "binary_file"
        );
        assert_eq!(
            workspace.open_file("large.txt").unwrap_err().code,
            "file_too_large"
        );
    }

    #[test]
    fn apply_change_updates_single_and_multiline_ranges() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("edit.txt"), "alpha\nbeta\ngamma\n").expect("edit file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("edit.txt").expect("open");

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 5), "ALPHA")],
            )
            .expect("single line change");
        assert_eq!(changed.version, 2);
        assert_eq!(changed.changes.len(), 1);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "ALPHA\nbeta\ngamma\n");
        assert!(buffer.dirty);

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(0, 0), position(2, 0), "one\ntwo\n")],
            )
            .expect("multiline change");
        assert_eq!(changed.version, 3);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "one\ntwo\ngamma\n");
        assert!(buffer.dirty);
    }

    #[test]
    fn apply_change_resolves_every_change_against_the_pre_edit_text() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("multi.txt"), "alpha\nbeta\ngamma").expect("multi file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("multi.txt").expect("open");

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(0, 0), position(0, 5), "one\ntwo"),
                    change(position(2, 0), position(2, 5), "omega"),
                ],
            )
            .expect("multi selection change");
        assert_eq!(changed.version, 2);
        assert_eq!(changed.changes.len(), 2);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "one\ntwo\nbeta\nomega");
        assert!(buffer.dirty);
    }

    #[test]
    fn apply_change_rejects_overlapping_or_unsorted_changes_without_mutation() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("overlap.txt"), "alpha\nbeta\ngamma").expect("overlap file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("overlap.txt").expect("open");

        let overlapping = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(0, 0), position(1, 2), "x"),
                    change(position(1, 0), position(1, 4), "y"),
                ],
            )
            .unwrap_err();
        assert_eq!(overlapping.code, "invalid_change");

        let unsorted = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(2, 0), position(2, 5), "y"),
                    change(position(0, 0), position(0, 5), "x"),
                ],
            )
            .unwrap_err();
        assert_eq!(unsorted.code, "invalid_change");

        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "alpha\nbeta\ngamma");
        assert_eq!(buffer.version, 1);
        assert!(!buffer.dirty);
    }

    #[test]
    fn apply_change_counts_utf16_columns_and_handles_crlf() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("astral.txt"), "a😀b\r\nsecond\n").expect("astral file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("astral.txt").expect("open");

        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 3), position(0, 4), "X")],
            )
            .expect("astral change");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "a😀X\r\nsecond\n");
        assert_eq!(buffer.version, 2);

        workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(1, 0), position(1, 0), "> ")],
            )
            .expect("crlf line insert");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "a😀X\r\n> second\n");
    }

    #[test]
    fn stale_versions_and_invalid_columns_are_rejected_without_mutation() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 0), "x")],
            )
            .expect("first change");

        let stale = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 0), "y")],
            )
            .unwrap_err();
        assert_eq!(stale.code, "stale_buffer_version");

        let bad_column = workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(0, 999), position(0, 999), "z")],
            )
            .unwrap_err();
        assert_eq!(bad_column.code, "invalid_change");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "x# Project\n");
        assert_eq!(buffer.version, 2);
    }

    #[test]
    fn save_writes_disk_and_clears_dirty_without_bumping_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Saved")],
            )
            .expect("change");

        let saved = workspace.save_buffer(&buffer.buffer_id).expect("save");
        assert_eq!(saved.version, 2);
        assert!(!saved.dirty);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).expect("disk read"),
            "# Saved\n"
        );
        let reopened = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert!(!reopened.dirty);
        assert_eq!(reopened.text, "# Saved\n");
    }

    #[test]
    fn close_buffer_forgets_it_and_buffers_are_sorted() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("readme");
        let main = workspace.open_file("src/main.rs").expect("main");
        let paths: Vec<_> = workspace
            .buffers()
            .into_iter()
            .map(|buffer| buffer.path.as_str().to_owned())
            .collect();
        assert_eq!(
            paths,
            vec!["README.md".to_owned(), "src/main.rs".to_owned()]
        );

        workspace.close_buffer(&main.buffer_id).expect("close");
        assert_eq!(
            workspace.buffer(&main.buffer_id).unwrap_err().code,
            "unknown_buffer"
        );
        assert_eq!(
            workspace.close_buffer(&main.buffer_id).unwrap_err().code,
            "unknown_buffer"
        );
        assert_eq!(workspace.buffers().len(), 1);
        assert_eq!(workspace.buffers()[0].buffer_id, readme.buffer_id);
    }

    #[test]
    fn active_buffer_tracks_switches_and_nearest_neighbor_on_close() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("readme");
        let main = workspace.open_file("src/main.rs").expect("main");
        let note = workspace.open_file("src/nested/note.txt").expect("note");

        // The last open is active, not the first path.
        assert_eq!(workspace.active_buffer_id(), Some(note.buffer_id.clone()));

        // Switching tabs records the choice for the next bootstrap.
        workspace
            .set_active_buffer(&main.buffer_id)
            .expect("select main");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));

        // Closing the active last tab moves to its previous neighbor, not to
        // the alphabetically first README buffer.
        workspace
            .set_active_buffer(&note.buffer_id)
            .expect("select note");
        workspace.close_buffer(&note.buffer_id).expect("close note");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));
        assert_ne!(workspace.active_buffer_id(), Some(readme.buffer_id.clone()));

        // Closing a non-active tab leaves the active one alone.
        workspace
            .set_active_buffer(&main.buffer_id)
            .expect("select main");
        workspace
            .close_buffer(&readme.buffer_id)
            .expect("close readme");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));

        // A stale id is rejected and never becomes the active buffer.
        assert_eq!(
            workspace
                .set_active_buffer(&readme.buffer_id)
                .unwrap_err()
                .code,
            "unknown_buffer"
        );
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id));
    }

    #[test]
    fn selection_is_kept_on_the_buffer_snapshot() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        let selection = Selection {
            anchor: position(0, 0),
            active: position(0, 2),
            version: 1,
        };
        workspace
            .set_selection(&buffer.buffer_id, selection.clone())
            .expect("selection");
        assert_eq!(
            workspace
                .buffer(&buffer.buffer_id)
                .expect("buffer")
                .selection,
            Some(selection)
        );
    }

    #[test]
    fn search_maps_literal_hits_to_relative_paths_and_one_based_columns() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let results = workspace
            .search(&SearchQueryDto {
                query: "needle".to_owned(),
                case_sensitive: true,
                whole_word: true,
                use_regex: false,
            })
            .expect("search");
        assert!(results.request_id.is_none());
        assert_eq!(results.hits.len(), 1);
        let hit = &results.hits[0];
        assert_eq!(hit.path.as_str(), "src/main.rs");
        assert_eq!(hit.line, 2);
        assert_eq!(hit.column, 9);
        assert!(hit.preview.contains("needle"));
    }

    #[test]
    fn search_maps_regex_hits_to_relative_paths_and_one_based_columns() {
        let fixture = Fixture::new();
        let results = fixture
            .workspace()
            .search(&SearchQueryDto {
                query: r"need\w+".to_owned(),
                case_sensitive: true,
                whole_word: true,
                use_regex: true,
            })
            .expect("regex search");
        assert!(results.request_id.is_none());
        assert_eq!(results.hits.len(), 1);
        let hit = &results.hits[0];
        assert_eq!(hit.path.as_str(), "src/main.rs");
        assert_eq!(hit.line, 2);
        assert_eq!(hit.column, 9);
        assert!(hit.preview.contains("needle"));
    }

    #[test]
    fn regex_search_reports_an_invalid_pattern_as_invalid_query() {
        let fixture = Fixture::new();
        let error = fixture
            .workspace()
            .search(&SearchQueryDto {
                query: "(unclosed".to_owned(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
            })
            .unwrap_err();
        assert_eq!(error.code, "invalid_query");
        assert!(error.message.contains("invalid regular expression"));
    }

    /// Init a repo at `root` whose initial commit holds the fixture files.
    fn init_repo_with_fixture_commit(root: &Path) {
        let repo = git2::Repository::init(root).expect("init repo");
        {
            let mut config = repo.config().expect("config");
            config
                .set_str("user.name", "Skarn Test")
                .expect("user.name");
            config
                .set_str("user.email", "test@skarn.invalid")
                .expect("user.email");
        }
        {
            let mut index = repo.index().expect("index");
            for path in ["README.md", "src/main.rs", "src/nested/note.txt"] {
                index.add_path(Path::new(path)).expect("add fixture file");
            }
            index.write().expect("write index");
            let tree_id = index.write_tree().expect("write tree");
            let tree = repo.find_tree(tree_id).expect("find tree");
            let signature =
                git2::Signature::now("Skarn Test", "test@skarn.invalid").expect("signature");
            repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
                .expect("initial commit");
        }
    }

    #[test]
    fn staged_git_diff_shows_the_head_to_index_side() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);

        fs::write(fixture.root.join("README.md"), "# Project\nchanged\n").expect("edit readme");
        let workspace = fixture.workspace();
        let staged = workspace.git_stage("README.md").expect("stage");
        assert_eq!(staged.staged_paths.len(), 1);

        // A staged-only row must show the HEAD→index diff, not an empty
        // index→worktree diff.
        let diff = workspace.git_diff("README.md").expect("staged diff");
        assert!(
            diff.unified_diff.contains("+changed"),
            "staged diff was empty: {}",
            diff.unified_diff
        );
    }

    #[test]
    fn git_status_keeps_a_partially_staged_file_in_both_slots() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        let workspace = fixture.workspace();

        // Stage one edit, then layer a *further* unstaged edit on top — the
        // `MM` case the flattened arrays cannot describe.
        fs::write(fixture.root.join("README.md"), "# Project\nstaged\n").expect("staged edit");
        workspace.git_stage("README.md").expect("stage");
        fs::write(
            fixture.root.join("README.md"),
            "# Project\nstaged\nunstaged\n",
        )
        .expect("unstaged edit");

        let status = workspace.git_status().expect("status");
        let file = status
            .files
            .iter()
            .find(|file| file.path.as_str() == "README.md")
            .expect("README.md in files");
        assert!(file.staged, "index side must stay dirty");
        assert!(file.worktree, "worktree side must stay dirty");
        // The legacy arrays keep their old (flattened) meaning.
        assert!(status
            .staged_paths
            .iter()
            .any(|path| path.as_str() == "README.md"));
        assert!(status
            .changed_paths
            .iter()
            .any(|path| path.as_str() == "README.md"));

        // The unstaged delta is reachable: staging again clears the worktree
        // slot while the staged slot stays set.
        let restaged = workspace.git_stage("README.md").expect("restage");
        let file = restaged
            .files
            .iter()
            .find(|file| file.path.as_str() == "README.md")
            .expect("README.md in files");
        assert!(file.staged);
        assert!(!file.worktree, "the unstaged delta has been staged");
    }

    #[test]
    fn git_status_separates_staged_only_and_untracked_files() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        fs::write(fixture.root.join("src/untracked.rs"), "fn new() {}\n").expect("untracked");
        let workspace = fixture.workspace();

        fs::write(fixture.root.join("README.md"), "# Project\nstaged only\n").expect("staged edit");
        let status = workspace.git_stage("README.md").expect("stage");
        assert_eq!(status.files.len(), 2, "{:?}", status.files);

        let file = |path: &str| {
            status
                .files
                .iter()
                .find(|file| file.path.as_str() == path)
                .cloned()
        };
        let readme = file("README.md").expect("README.md");
        assert!(readme.staged);
        assert!(!readme.worktree, "a fully staged file has no worktree side");
        let untracked = file("src/untracked.rs").expect("untracked file");
        assert!(!untracked.staged, "untracked files are not staged");
        assert!(untracked.worktree, "untracked files are worktree-only");
        assert_eq!(
            status
                .staged_paths
                .iter()
                .map(WorkspacePath::as_str)
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert!(status
            .changed_paths
            .iter()
            .any(|path| path.as_str() == "src/untracked.rs"));
    }

    #[test]
    fn daily_git_workspace_surface_covers_the_panel_commands() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        let workspace = fixture.workspace();
        let main = workspace
            .git_status()
            .expect("status")
            .branch
            .expect("checked-out branch");

        // Branches: list, create + checkout, log, show.
        let branches = workspace.git_branches().expect("branches");
        assert_eq!(branches.branches.len(), 1);
        assert_eq!(branches.branches[0].name, main);
        assert!(branches.branches[0].current);

        let created = workspace
            .git_create_branch("feature/git", true)
            .expect("create branch");
        assert_eq!(created.branch.as_deref(), Some("feature/git"));
        let branches = workspace.git_branches().expect("branches");
        assert_eq!(
            branches
                .branches
                .iter()
                .map(|branch| (branch.name.as_str(), branch.current))
                .collect::<Vec<_>>(),
            vec![("feature/git", true), (main.as_str(), false)]
        );

        let log = workspace.git_log(10, None).expect("log");
        assert_eq!(log.commits.len(), 1);
        assert_eq!(log.commits[0].summary, "init");
        assert_eq!(log.commits[0].sha.len(), 40);
        let detail = workspace
            .git_show_commit(&log.commits[0].sha)
            .expect("show commit");
        assert_eq!(detail.sha, log.commits[0].sha);
        assert_eq!(detail.message.trim(), "init");
        assert!(
            detail.unified_diff.contains("README.md"),
            "{}",
            detail.unified_diff
        );
        assert!(
            workspace
                .git_log(10, Some("README.md"))
                .expect("log path")
                .commits
                .len()
                == 1
        );

        // Discard one path (both sides) and delete an untracked file.
        fs::write(fixture.root.join("README.md"), "# Project\nedited\n").expect("edit");
        workspace.git_stage("README.md").expect("stage");
        fs::write(fixture.root.join("README.md"), "# Project\nedited again\n").expect("edit");
        let discarded = workspace.git_discard("README.md").expect("discard");
        assert!(discarded.files.is_empty(), "{:?}", discarded.files);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md"))
                .expect("read")
                .replace("\r\n", "\n"),
            "# Project\n"
        );
        fs::write(fixture.root.join("untracked.txt"), "temporary\n").expect("untracked");
        assert!(workspace
            .git_stage_all()
            .expect("stage all")
            .staged_paths
            .iter()
            .any(|path| path.as_str() == "untracked.txt"));
        assert!(workspace
            .git_unstage_all()
            .expect("unstage all")
            .staged_paths
            .is_empty());
        workspace
            .git_discard("untracked.txt")
            .expect("discard untracked");
        assert!(!fixture.root.join("untracked.txt").exists());

        // Stash: save, list, apply (keeps the entry), drop.
        fs::write(fixture.root.join("README.md"), "# Project\nparked\n").expect("parked edit");
        let stashed = workspace
            .git_stash_save(Some("park it"))
            .expect("stash save");
        assert!(stashed.files.is_empty(), "{:?}", stashed.files);
        let stashes = workspace.git_stash_list().expect("stash list");
        assert_eq!(stashes.stashes.len(), 1);
        assert_eq!(stashes.stashes[0].index, 0);
        assert!(stashes.stashes[0].message.contains("park it"));
        let applied = workspace.git_stash_apply(0).expect("stash apply");
        assert!(applied
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md" && file.worktree));
        assert_eq!(workspace.git_stash_list().expect("list").stashes.len(), 1);
        workspace.git_stash_drop(0).expect("stash drop");
        assert!(workspace.git_stash_list().expect("list").stashes.is_empty());
        workspace
            .git_discard("README.md")
            .expect("clean after stash");

        // Commit on the feature branch.
        fs::write(fixture.root.join("README.md"), "# Project\nfeature\n").expect("feature edit");
        workspace.git_stage("README.md").expect("stage feature");
        workspace
            .git_commit("feature edit")
            .expect("feature commit");

        // Diverge on the main branch.
        let switched = workspace.git_switch_branch(&main).expect("switch main");
        assert_eq!(
            switched.branch.as_deref(),
            Some(main.as_str()),
            "switch must move HEAD to main"
        );
        fs::write(fixture.root.join("README.md"), "# Project\nmain\n").expect("main edit");
        workspace.git_stage("README.md").expect("stage main");
        workspace.git_commit("main edit").expect("main commit");
        assert_eq!(
            workspace.git_status().expect("status").branch.as_deref(),
            Some(main.as_str())
        );
        let feature_status = workspace.git_status().expect("status");
        assert!(
            feature_status.files.is_empty(),
            "the main edit must be committed clean: {:?}",
            feature_status.files
        );
        assert_eq!(
            workspace.git_log(10, None).expect("log").commits.len(),
            2,
            "main sees init + the main edit; the feature commit stays off-branch"
        );

        // Merge reports the conflict as data, not an opaque error.
        let merged = workspace.git_merge("feature/git").expect("merge");
        assert_eq!(
            merged
                .conflicts
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert!(merged.files.is_empty(), "{:?}", merged.files);

        let resolved = workspace
            .git_resolve_conflict("README.md", GitConflictSideDto::Ours)
            .expect("resolve ours");
        assert!(resolved.conflicts.is_empty());
        // Keeping our side leaves the tree identical to HEAD, so no row is
        // staged — but the merge state is still committed below.
        assert!(resolved.files.is_empty(), "{:?}", resolved.files);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md"))
                .expect("read")
                .replace("\r\n", "\n"),
            "# Project\nmain\n"
        );
        workspace
            .git_commit("merge feature/git")
            .expect("merge commit");
        let clean = workspace.git_status().expect("status");
        assert!(clean.conflicts.is_empty());
        assert!(clean.files.is_empty(), "{:?}", clean.files);

        // The feature branch is merged now, so the safe delete succeeds.
        workspace
            .git_delete_branch("feature/git")
            .expect("delete merged branch");

        // Network commands fail with a typed, readable error and no remote.
        let push = workspace.git_network().push().expect_err("no remote");
        assert_eq!(push.code, "git_error", "{push:?}");
        assert!(push.message.contains("no git remote"), "{push:?}");
    }

    #[test]
    fn git_timeout_maps_to_the_typed_network_timeout_code() {
        let error = git_error(skarn_git::GitError::Timeout {
            operation: "fetch",
            seconds: 180,
            detail: "remote did not answer".into(),
        });
        assert_eq!(error.code, "network_timeout");
        assert!(error.message.contains("timed out"), "{error:?}");
    }

    #[test]
    fn git_network_handle_is_typed_outside_a_repository() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        assert_eq!(
            workspace.git_network().fetch().unwrap_err().code,
            "not_a_git_repo"
        );
    }

    #[test]
    fn git_is_empty_without_a_repository() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let status = workspace.git_status().expect("status");
        assert!(status.branch.is_none());
        assert!(status.changed_paths.is_empty());
        assert!(status.staged_paths.is_empty());
        assert!(status.files.is_empty());
        assert_eq!(
            workspace.git_diff("README.md").unwrap_err().code,
            "not_a_git_repo"
        );
        assert_eq!(
            workspace.git_stage("README.md").unwrap_err().code,
            "not_a_git_repo"
        );
        assert_eq!(
            workspace.git_commit("message").unwrap_err().code,
            "not_a_git_repo"
        );
    }

    #[test]
    fn refresh_reloads_a_clean_buffer_once_and_keeps_its_identity() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        let selection = Selection {
            anchor: position(0, 0),
            active: position(0, 4),
            version: 1,
        };
        workspace
            .set_selection(&buffer.buffer_id, selection.clone())
            .expect("selection");
        fs::write(fixture.root.join("README.md"), "# Changed on disk\n").expect("external write");

        let outcome = workspace.refresh_clean_buffers();
        assert_eq!(outcome.updated.len(), 1, "{outcome:#?}");
        assert!(outcome.dirty.is_empty(), "{outcome:#?}");
        assert!(outcome.skipped.is_empty(), "{outcome:#?}");
        let snapshot = &outcome.updated[0];
        assert_eq!(snapshot.buffer_id, buffer.buffer_id);
        assert_eq!(snapshot.path.as_str(), "README.md");
        assert_eq!(snapshot.language, "markdown");
        assert_eq!(snapshot.text, "# Changed on disk\n");
        assert_eq!(
            snapshot.version, 2,
            "a reload bumps the version exactly once"
        );
        assert!(!snapshot.dirty);
        assert_eq!(
            snapshot.selection,
            Some(selection),
            "selection is preserved"
        );

        let stored = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(stored.text, "# Changed on disk\n");
        assert_eq!(stored.version, 2);

        // Nothing changed since the reload: no second bump, no snapshot.
        let again = workspace.refresh_clean_buffers();
        assert!(again.updated.is_empty(), "{again:#?}");
        assert_eq!(workspace.buffer(&buffer.buffer_id).unwrap().version, 2);
    }

    #[test]
    fn refresh_leaves_a_dirty_buffer_alone_and_reports_a_conflict() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert_eq!(
            outcome
                .dirty
                .iter()
                .map(WorkspacePath::as_str)
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert_eq!(outcome.conflicts.len(), 1, "{outcome:#?}");
        assert_eq!(outcome.conflicts[0].buffer_id, buffer.buffer_id);
        assert_eq!(outcome.conflicts[0].path.as_str(), "README.md");
        assert!(outcome.skipped.is_empty(), "{outcome:#?}");
        let stored = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(stored.text, "# Local\n", "unsaved local edits survive");
        assert_eq!(stored.version, 2, "a dirty buffer is not reloaded");
        assert!(stored.dirty);
        assert!(
            workspace.conflict_for(&buffer.buffer_id).is_some(),
            "the conflict is tracked in memory"
        );
    }

    #[test]
    fn refresh_does_not_flag_a_dirty_buffer_whose_disk_baseline_is_unchanged() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert!(outcome.conflicts.is_empty(), "{outcome:#?}");
        assert_eq!(outcome.dirty.len(), 1, "{outcome:#?}");
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            workspace.buffer(&buffer.buffer_id).unwrap().text,
            "# Local\n"
        );
    }

    #[test]
    fn reload_from_disk_discards_the_conflict_and_bumps_the_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let reloaded = workspace
            .reload_buffer_from_disk(&buffer.buffer_id)
            .expect("reload");
        assert_eq!(reloaded.text, "# Workflow won\n");
        assert_eq!(reloaded.version, 3);
        assert!(!reloaded.dirty);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Workflow won\n",
            "reload never writes the discarded local text to disk"
        );
        assert_eq!(
            workspace
                .reload_buffer_from_disk(&buffer.buffer_id)
                .unwrap_err()
                .code,
            "no_buffer_conflict",
            "a second reload cannot discard edits after the decision"
        );
    }

    #[test]
    fn keep_edits_clears_the_conflict_and_preserves_text_and_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let kept = workspace
            .keep_buffer_edits(&buffer.buffer_id)
            .expect("keep edits");
        assert_eq!(kept.text, "# Local\n", "local text survives");
        assert_eq!(kept.version, 2, "keep does not bump the version");
        assert!(kept.dirty);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Workflow won\n",
            "keep never overwrites the disk"
        );
        assert_eq!(
            workspace
                .keep_buffer_edits(&buffer.buffer_id)
                .unwrap_err()
                .code,
            "no_buffer_conflict"
        );
        assert!(
            workspace.refresh_clean_buffers().conflicts.is_empty(),
            "the acknowledged disk text must not raise the same conflict again"
        );
        fs::write(
            fixture.root.join("README.md"),
            "# Another external change\n",
        )
        .unwrap();
        assert_eq!(workspace.refresh_clean_buffers().conflicts.len(), 1);
    }

    #[test]
    fn reload_never_discards_an_edit_made_while_the_disk_read_is_in_flight() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").unwrap();
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .unwrap();
        fs::write(fixture.root.join("README.md"), "# External\n").unwrap();
        workspace.refresh_clean_buffers();
        let error = workspace
            .reload_buffer_with_reader(&buffer.buffer_id, |path, relative| {
                let text = Workspace::read_editor_text(path, relative)?;
                workspace.apply_change(
                    &buffer.buffer_id,
                    2,
                    &[change(position(0, 0), position(0, 7), "# New local")],
                )?;
                Ok(text)
            })
            .unwrap_err();
        assert_eq!(error.code, "stale_buffer_version");
        assert_eq!(
            workspace.buffer(&buffer.buffer_id).unwrap().text,
            "# New local\n"
        );
        assert!(workspace.conflict_for(&buffer.buffer_id).is_some());
    }

    #[test]
    fn save_after_a_conflict_clears_the_marker_and_writes_local_text() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let saved = workspace.save_buffer(&buffer.buffer_id).expect("save");
        assert_eq!(saved.text, "# Local\n");
        assert!(!saved.dirty);
        let cleared = workspace
            .take_conflict(&buffer.buffer_id)
            .expect("save leaves the marker for the command layer to clear");
        assert_eq!(cleared.buffer_id, buffer.buffer_id);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Local\n",
        );
    }

    #[test]
    fn refresh_keeps_a_tab_whose_file_was_deleted() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        fs::remove_file(fixture.root.join("README.md")).expect("delete");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert!(outcome.dirty.is_empty(), "{outcome:#?}");
        assert_eq!(outcome.skipped.len(), 1, "{outcome:#?}");
        let skipped = &outcome.skipped[0];
        assert_eq!(skipped.path.as_str(), "README.md");
        assert_eq!(skipped.code, "file_missing");
        assert!(skipped.message.contains("no longer exists"), "{skipped:#?}");
        let stored = workspace.buffer(&buffer.buffer_id).expect("tab stays open");
        assert_eq!(stored.text, "# Project\n");
        assert_eq!(stored.version, 1);
        assert_eq!(workspace.buffers().len(), 1);
    }

    #[test]
    fn refresh_skips_binary_and_oversized_files_with_a_reason() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("open readme");
        let main = workspace.open_file("src/main.rs").expect("open main");
        fs::write(fixture.root.join("README.md"), [0xff_u8, 0xfe]).expect("invalid utf8");
        fs::File::create(fixture.root.join("src/main.rs"))
            .expect("large file")
            .set_len(MAX_FILE_BYTES + 1)
            .expect("resize");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        let codes: Vec<_> = outcome
            .skipped
            .iter()
            .map(|skipped| (skipped.path.as_str(), skipped.code))
            .collect();
        assert_eq!(
            codes,
            vec![
                ("README.md", "binary_file"),
                ("src/main.rs", "file_too_large"),
            ]
        );
        // Both tabs stay open with their last known text.
        assert_eq!(
            workspace.buffer(&readme.buffer_id).unwrap().text,
            "# Project\n"
        );
        assert_eq!(
            workspace.buffer(&main.buffer_id).unwrap().text,
            "fn main() {\n    let needle = 1;\n}\n"
        );
    }
}
