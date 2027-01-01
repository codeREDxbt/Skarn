use crate::ids::{BufferId, CoreInstanceId, RequestId, WorkspaceId, WorkspacePath};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextPosition {
    pub line: u32,
    pub utf16_column: u32,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextChange {
    pub start: TextPosition,
    pub end: TextPosition,
    pub replacement: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Selection {
    pub anchor: TextPosition,
    pub active: TextPosition,
    pub version: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchQueryDto {
    pub query: String,
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct FindOptionsDto {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub use_regex: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceDto {
    pub id: WorkspaceId,
    pub core_instance_id: CoreInstanceId,
    pub root: Option<String>,
    pub display_name: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferSnapshotDto {
    pub buffer_id: BufferId,
    pub path: WorkspacePath,
    pub language: String,
    pub text: String,
    pub version: u64,
    pub dirty: bool,
    pub selection: Option<Selection>,
}
/// P2 gap 3: an open dirty buffer also changed on disk. The local text is
/// still the buffer's text; the banner offers Reload or Keep.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferConflictDto {
    pub buffer_id: BufferId,
    pub path: WorkspacePath,
}
/// P2 gap 3: the conflict for this buffer was resolved (reload or keep).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferConflictClearedDto {
    pub buffer_id: BufferId,
    pub path: WorkspacePath,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileTreeDto {
    pub root: Option<FileTreeNodeDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FileTreeNodeDto {
    pub path: WorkspacePath,
    pub name: String,
    pub kind: FileTreeNodeKind,
    pub children: Vec<FileTreeNodeDto>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileTreeNodeKind {
    Directory,
    File,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RecentProjectDto {
    pub path: String,
    pub name: String,
    pub last_opened_at: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DiagnosticDto {
    pub path: WorkspacePath,
    pub line: u32,
    pub column: u32,
    pub severity: DiagnosticSeverity,
    pub message: String,
}
/// Phase Z4b — an LSP range in wire coordinates (0-based line, UTF-16
/// column).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TextRangeDto {
    pub start: TextPosition,
    pub end: TextPosition,
}
/// The lifecycle of one language server as the bridge observes it.
///
/// `failed` carries the truthful reason in [`LspServerStateDto::error`] (a
/// spawn failure, a dead process, or an unresolvable command). There is no
/// "unknown" state: a server that has not started yet is absent from the
/// bootstrap list rather than reported healthy.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LspServerHealth {
    Starting,
    Ready,
    Failed,
}
/// One language server's live state (bootstrap and `LspServerStateChanged`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LspServerStateDto {
    /// Wire language id (`rust`, `typescript`, `javascript`).
    pub language: String,
    /// Display/server name (`rust-analyzer`, `typescript-language-server`).
    pub server: String,
    pub state: LspServerHealth,
    /// Why the server failed; `None` for starting/ready.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
/// The answer to `HoverAt`; `contents: None` means the server had nothing.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HoverResultDto {
    pub buffer_id: BufferId,
    pub contents: Option<String>,
    pub range: Option<TextRangeDto>,
}
/// One completion candidate, flattened for the editor.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompletionItemDto {
    pub label: String,
    pub detail: Option<String>,
    pub insert_text: Option<String>,
    pub kind: Option<String>,
}
/// The answer to `CompletionAt`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CompletionResultDto {
    pub buffer_id: BufferId,
    pub items: Vec<CompletionItemDto>,
}
/// One definition target (possibly another file).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DefinitionLocationDto {
    pub path: WorkspacePath,
    pub line: u32,
    pub utf16_column: u32,
}
/// The answer to `DefinitionAt`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DefinitionResultDto {
    pub buffer_id: BufferId,
    pub locations: Vec<DefinitionLocationDto>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Info,
    Hint,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct FeatureFlagsDto {
    pub agent: bool,
    pub git: bool,
    pub search: bool,
    pub editor: bool,
    pub later_slices: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferChangedDto {
    pub buffer_id: BufferId,
    pub version: u64,
    pub changes: Vec<TextChange>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchHitDto {
    pub path: WorkspacePath,
    pub line: u32,
    pub column: u32,
    pub preview: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SearchResultsDto {
    pub request_id: Option<RequestId>,
    pub query: SearchQueryDto,
    pub hits: Vec<SearchHitDto>,
}

// ---------------------------------------------------------------------------
// Phase 10 — the embedded terminal's payloads.
//
// `terminal_id` is the backend-minted session id (a UUID, never a path or a
// pid) carried by every command and event for one live ConPTY. `shell` is the
// resolved executable's file name (`pwsh` when present, else `powershell`) and
// `cwd` is the canonical workspace root the session was started in.
// ---------------------------------------------------------------------------

/// A live terminal was started. Emitted before the first `TerminalOutput`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalCreatedDto {
    pub terminal_id: String,
    pub shell: String,
    pub cwd: String,
}

/// One batch of terminal output. `data` is complete UTF-8 text, at most the
/// backend's batch cap; escape sequences pass through unchanged for xterm.js.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalOutputDto {
    pub terminal_id: String,
    pub data: String,
}

/// The session's shell exited (or was killed). `code` is the process's exit
/// code, or `-1` when the backend could not read one.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TerminalExitedDto {
    pub terminal_id: String,
    pub code: i32,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferVersions(pub BTreeMap<BufferId, u64>);
