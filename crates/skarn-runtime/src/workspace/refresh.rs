//! External disk refresh and conflict resolution (`Reload` / `Keep`) for open buffers.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use skarn_protocol::{
    BufferConflictClearedDto, BufferConflictDto, BufferSnapshotDto, WorkspacePath,
};

use super::{
    buffers::{BufferRefreshOutcome, SkippedBufferRefresh},
    errors::{unknown_buffer_error, WorkspaceError, WsResult},
    Workspace,
};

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
    dirty: bool,
}

impl Workspace {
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
        self.refresh_with_reader(Self::read_editor_text)
    }

    pub(super) fn refresh_with_reader(
        &self,
        read: impl Fn(&Path, &str) -> WsResult<String>,
    ) -> BufferRefreshOutcome {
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
                    dirty: state.text != state.saved_text,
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
            match read(&candidate.abs_path, &rel) {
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
            // Saving changes the baseline without bumping the edit version.
            let dirty = state.text != state.saved_text;
            if state.version != candidate.version
                || state.text != candidate.text
                || dirty != candidate.dirty
            {
                // Edited (or already refreshed) while the disk read ran: leave
                // the current text and version alone. The next refresh sees it.
                continue;
            }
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

    pub(super) fn reload_buffer_with_reader(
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
}
