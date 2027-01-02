use super::{workspace_changed, Emit};
use skarn_protocol::{ProtocolErrorDto, TerminalCreatedDto};
use std::{
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

/// Placeholder on targets without ConPTY or Unix PTY support.
#[derive(Clone, Default)]
pub(crate) struct TerminalManager {
    workspace_generation: Arc<AtomicU64>,
}

impl TerminalManager {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_limit(_max_sessions: usize) -> Self {
        Self::default()
    }

    pub(crate) fn workspace_generation(&self) -> u64 {
        self.workspace_generation.load(Ordering::SeqCst)
    }

    pub(crate) fn create_for_generation(
        &self,
        _emit: &Emit,
        _root: &Path,
        _cols: u16,
        _rows: u16,
        expected_generation: u64,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
        if self.workspace_generation() != expected_generation {
            return Err(workspace_changed());
        }
        Err(unsupported())
    }

    pub(crate) fn input(&self, _terminal_id: &str, _data: &str) -> Result<(), ProtocolErrorDto> {
        Err(unsupported())
    }

    pub(crate) fn resize(
        &self,
        _terminal_id: &str,
        _cols: u16,
        _rows: u16,
    ) -> Result<(), ProtocolErrorDto> {
        Err(unsupported())
    }

    pub(crate) fn close(&self, _terminal_id: &str) -> Result<(), ProtocolErrorDto> {
        Err(unsupported())
    }

    pub(crate) fn close_all(&self) -> usize {
        self.workspace_generation.fetch_add(1, Ordering::SeqCst);
        0
    }

    pub(crate) fn len(&self) -> usize {
        0
    }
}

fn unsupported() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "terminal_unsupported".into(),
        message: "The embedded terminal is not supported on this platform.".into(),
        retryable: false,
        ..Default::default()
    }
}
