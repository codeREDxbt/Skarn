//! Live workspace trust/privacy state and decision-engine state reader.

use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use super::Workspace;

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
