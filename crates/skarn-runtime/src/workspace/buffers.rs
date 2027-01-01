//! Open-buffer lifecycle, editing, selection, and atomic save operations.

use std::{
    fs,
    path::{Path, PathBuf},
};

use skarn_protocol::{
    BufferChangedDto, BufferConflictClearedDto, BufferConflictDto, BufferId, BufferSnapshotDto,
    WorkspacePath,
};

use super::{
    edits::apply_changes_to_text,
    errors::{invalid_path_error, unknown_buffer_error, WorkspaceError, WsResult},
    paths::{atomic_write, language_for},
    BufferState, Workspace, MAX_FILE_BYTES,
};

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

impl Workspace {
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

    /// This buffer's external-change marker, if any (test/diagnostic seam).
    #[cfg(test)]
    pub fn conflict_for(&self, id: &skarn_protocol::BufferId) -> Option<BufferConflictDto> {
        self.conflicts_lock()
            .values()
            .find(|conflict| &conflict.buffer_id == id)
            .cloned()
    }

    /// Read a file as editor text, applying the same size and text checks as
    /// [`Workspace::open_file`]. Shared so a reload can never accept a file the
    /// editor would have refused.
    pub(super) fn read_editor_text(abs_path: &Path, rel: &str) -> WsResult<String> {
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
}
