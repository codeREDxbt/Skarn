//! Workspace, file-buffer, search, and git service for the Tauri shell.
//!
//! The frontend never touches the filesystem directly. This module owns the
//! canonical workspace root, the open-buffer table, and the optional git
//! handle, and it converts every result into the versioned DTOs from
//! skarn-protocol.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use skarn_protocol::{
    BufferConflictDto, BufferId, BufferSnapshotDto, FileTreeDto, FileTreeNodeDto, FileTreeNodeKind,
    Selection, WorkspacePath,
};

mod buffers;
mod edits;
mod errors;
mod git;
mod paths;
mod refresh;
mod search;
mod trust;

#[cfg(test)]
mod tests;

pub use buffers::{BufferRefreshOutcome, SkippedBufferRefresh};
pub use errors::{WorkspaceError, WsResult};
pub use git::GitNetwork;
pub use search::search_root;
pub use trust::{DesktopWorkspaceReader, LiveTrustState};

use errors::invalid_path_error;
use paths::workspace_relative_to;

/// Maximum size of a file that may be opened in the text editor.
const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;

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
}
