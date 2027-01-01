use super::Emit;
use skarn_protocol::{ProtocolErrorDto, TerminalCreatedDto};
use std::path::Path;

/// Placeholder on targets without ConPTY or Unix PTY support.
#[derive(Clone, Default)]
pub(crate) struct TerminalManager;

impl TerminalManager {
    pub(crate) fn new() -> Self {
        Self
    }

    pub(crate) fn with_limit(_max_sessions: usize) -> Self {
        Self
    }

    pub(crate) fn create(
        &self,
        _emit: &Emit,
        _root: &Path,
        _cols: u16,
        _rows: u16,
    ) -> Result<TerminalCreatedDto, ProtocolErrorDto> {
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
