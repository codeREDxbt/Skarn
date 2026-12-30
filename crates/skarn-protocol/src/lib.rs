//! Versioned DTOs for the Skarn desktop shell boundary.
//!
//! Rust owns files, buffers, gateway credentials and approvals. A frontend
//! receives a safe snapshot and ordered incremental events through this crate.

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fmt};
use url::Url;

pub const PROTOCOL_VERSION: u32 = 1;
pub const MAX_ID_LENGTH: usize = 128;
pub const NATIVE_SKARN_PLANE_ID: &str = "native_skarn";
pub const CLAUDE_AGENT_PLANE_ID: &str = "claude_agent_cli";
pub const CODEX_APP_SERVER_PLANE_ID: &str = "codex_app_server";
pub const ANTIGRAVITY_ACP_PLANE_ID: &str = "antigravity_acp";
pub const GEMINI_CLI_ACP_PLANE_ID: &str = "gemini_cli_acp";

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct WorkspacePath(String);
impl WorkspacePath {
    pub fn new(value: impl Into<String>) -> Result<Self, ProtocolValidationError> {
        let value = value.into();
        validate_workspace_relative_path(&value)?;
        Ok(Self(value))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl AsRef<str> for WorkspacePath {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}
impl From<WorkspacePath> for String {
    fn from(value: WorkspacePath) -> Self {
        value.0
    }
}
impl<'de> Deserialize<'de> for WorkspacePath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
    }
}

macro_rules! stable_id {
    ($name:ident) => {
        #[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
        #[serde(transparent)]
        pub struct $name(String);
        impl $name {
            pub fn new(value: impl Into<String>) -> Result<Self, ProtocolValidationError> {
                let value = value.into();
                validate_stable_id(&value)?;
                Ok(Self(value))
            }
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                self.as_str()
            }
        }
        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
            where
                D: serde::Deserializer<'de>,
            {
                Self::new(String::deserialize(deserializer)?).map_err(serde::de::Error::custom)
            }
        }
    };
}
stable_id!(WorkspaceId);
stable_id!(CoreInstanceId);
stable_id!(SessionId);
stable_id!(BufferId);
stable_id!(RequestId);
stable_id!(TurnId);
stable_id!(ApprovalId);
stable_id!(MessageId);
stable_id!(PlaneId);

impl PlaneId {
    pub fn native_skarn() -> Self {
        Self(NATIVE_SKARN_PLANE_ID.to_owned())
    }

    pub fn claude_agent_cli() -> Self {
        Self(CLAUDE_AGENT_PLANE_ID.to_owned())
    }

    pub fn codex_app_server() -> Self {
        Self(CODEX_APP_SERVER_PLANE_ID.to_owned())
    }

    pub fn antigravity_acp() -> Self {
        Self(ANTIGRAVITY_ACP_PLANE_ID.to_owned())
    }

    pub fn gemini_cli_acp() -> Self {
        Self(GEMINI_CLI_ACP_PLANE_ID.to_owned())
    }

    pub fn is_native_skarn(&self) -> bool {
        self.0 == NATIVE_SKARN_PLANE_ID
    }
}

impl Default for PlaneId {
    fn default() -> Self {
        Self::native_skarn()
    }
}

impl fmt::Display for PlaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Extensible execution plane kind. Future external CLI / ACP planes can add
/// variants here without breaking deserialization of older or newer payloads.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PlaneKind {
    #[default]
    NativeSkarn,
    ClaudeAgentCli,
    CodexAppServer,
    AntigravityAcp,
    GeminiCliAcp,
    CustomAcp,
    #[serde(other)]
    Unknown,
}

/// Feature flags advertised by an execution plane so the shell and composer
/// can gate capabilities truthfully without hardcoding plane identities.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneCapabilities {
    #[serde(default)]
    pub streaming: bool,
    #[serde(default)]
    pub checkpoints: bool,
    #[serde(default)]
    pub approvals: bool,
    #[serde(default)]
    pub vision: bool,
    #[serde(default)]
    pub worktrees: bool,
    #[serde(default)]
    pub steering: bool,
}

/// Execution isolation mode for a session's workspace.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceIsolation {
    /// Operate directly against the open repository / project root (default, v0.1.x behavior).
    #[default]
    Direct,
    /// Operate inside an isolated, Skarn-managed linked Git worktree.
    Worktree,
}

impl PlaneCapabilities {
    pub const fn native_skarn() -> Self {
        Self {
            streaming: true,
            checkpoints: true,
            approvals: true,
            vision: true,
            worktrees: true,
            steering: true,
        }
    }
}

/// Live local authentication state probed for an external execution plane.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneAuthState {
    #[default]
    Unknown,
    Authenticated,
    AuthRequired,
    NotInstalled,
}

/// Live model option discovered from an external execution plane CLI or ACP server.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneModelOptionDto {
    pub id: String,
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional base family slug (e.g. `"gemini-4-hydrogen"`) for grouping effort variants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_id: Option<String>,
    /// Optional thinking/reasoning effort tier (e.g. `"low"`, `"medium"`, `"high"`, `"xhigh"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Exact reasoning/effort tiers supported directly by this model (e.g. Codex
    /// `supportedReasoningEfforts` or Claude CLI `--effort` levels). Empty when the
    /// model uses effort-suffixed slugs or does not advertise effort control.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub supported_efforts: Vec<String>,
    /// Default reasoning/effort tier advertised by this model (e.g. Codex `defaultReasoningEffort`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_effort: Option<String>,
}

/// Shell-safe slash command advertised by an external execution plane (e.g. ACP `available_commands_update`).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneSlashCommand {
    /// Plain command name without leading `/` (e.g. `"swarm"`).
    pub name: String,
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_hint: Option<String>,
}

/// Shell-safe description of a registered execution plane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneDescriptor {
    pub id: PlaneId,
    #[serde(default)]
    pub kind: PlaneKind,
    pub display_name: String,
    #[serde(default)]
    pub capabilities: PlaneCapabilities,
    #[serde(default)]
    pub available: bool,
    /// Resolved executable path when discovered on `PATH`, standard user-local
    /// install directories, or a configured binary path override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<String>,
    /// Honest live local authentication state (never marks `Authenticated` purely from binary existence).
    #[serde(default)]
    pub auth_state: PlaneAuthState,
    /// Live models discovered from the plane CLI or ACP `availableModels`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<PlaneModelOptionDto>,
    /// Live slash commands advertised by the plane (e.g. ACP `available_commands_update`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slash_commands: Vec<PlaneSlashCommand>,
    /// Safe, non-secret display identity of the signed-in account (email, org/tier, or auth mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
}

impl PlaneDescriptor {
    pub fn native_skarn() -> Self {
        Self {
            id: PlaneId::native_skarn(),
            kind: PlaneKind::NativeSkarn,
            display_name: "Native Skarn".to_owned(),
            capabilities: PlaneCapabilities::native_skarn(),
            available: true,
            resolved_path: None,
            auth_state: PlaneAuthState::Authenticated,
            models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
        }
    }
}

/// Cold-start handshake stage for an execution plane before the first live response event.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneLaunchStage {
    Spawning,
    Initializing,
    OpeningSession,
    Connecting,
}

impl PlaneLaunchStage {
    /// Human-readable status label for the active launch stage.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Spawning => "Spawning…",
            Self::Initializing => "Initializing…",
            Self::OpeningSession => "Opening session…",
            Self::Connecting => "Connecting…",
        }
    }
}

/// Active cold-start launch telemetry attached to a session strictly while launching.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneLaunchStateDto {
    pub plane_id: PlaneId,
    pub stage: PlaneLaunchStage,
    pub started_at_ms: u64,
}

/// Duration window kind for an execution plane's structured usage quota.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageWindowKind {
    FiveHour,
    Weekly,
    Other { duration_mins: u32 },
}

/// A single remaining-quota window (e.g. 5-hour or weekly rolling limit).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageWindowDto {
    pub kind: UsageWindowKind,
    pub label: String,
    /// Remaining quota percentage clamped to `0.0..=100.0`.
    pub remaining_percent: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resets_at_epoch_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

impl UsageWindowDto {
    /// Construct a usage window while guaranteeing `remaining_percent` is finite and clamped to `0.0..=100.0`.
    pub fn new(
        kind: UsageWindowKind,
        label: impl Into<String>,
        remaining_percent: f32,
        resets_at_epoch_secs: Option<i64>,
        status: Option<String>,
    ) -> Self {
        let clamped = if remaining_percent.is_finite() {
            remaining_percent.clamp(0.0, 100.0)
        } else {
            0.0
        };
        Self {
            kind,
            label: label.into(),
            remaining_percent: clamped,
            resets_at_epoch_secs,
            status,
        }
    }
}

/// Logical grouping of quota windows (`name: None` for single-group planes; model group name for Antigravity).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct UsageGroupDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub windows: Vec<UsageWindowDto>,
}

/// Availability status of a plane's structured usage snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneUsageStatus {
    Available,
    #[default]
    Unavailable,
    Unsupported,
    AuthRequired,
    Error,
}

/// Shell-safe, secret-free snapshot of an execution plane's structured subscription usage windows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlaneUsageSnapshotDto {
    pub plane_id: PlaneId,
    #[serde(default)]
    pub status: PlaneUsageStatus,
    #[serde(default)]
    pub groups: Vec<UsageGroupDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credits_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at_epoch_secs: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

impl PlaneUsageSnapshotDto {
    pub fn unsupported(plane_id: PlaneId, note: impl Into<String>) -> Self {
        Self {
            plane_id,
            status: PlaneUsageStatus::Unsupported,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: None,
            note: Some(note.into()),
        }
    }

    pub fn unavailable(plane_id: PlaneId, note: impl Into<String>) -> Self {
        Self {
            plane_id,
            status: PlaneUsageStatus::Unavailable,
            groups: Vec::new(),
            credits_label: None,
            plan_label: None,
            updated_at_epoch_secs: None,
            note: Some(note.into()),
        }
    }

    /// Return the window with the lowest remaining percentage across all groups.
    pub fn lowest_window(&self) -> Option<&UsageWindowDto> {
        self.groups
            .iter()
            .flat_map(|g| g.windows.iter())
            .min_by(|a, b| a.remaining_percent.total_cmp(&b.remaining_percent))
    }
}

/// Lifecycle state of an installed external execution plane's CLI version check or upgrade.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaneUpdateState {
    #[default]
    Unknown,
    Checking,
    UpToDate,
    UpdateAvailable,
    Updating,
    Updated,
    ManualRequired,
    Failed,
}

/// Shell-safe, secret-free version check and in-place CLI update status for an external plane.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneUpdateInfoDto {
    pub plane_id: PlaneId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub state: PlaneUpdateState,
    #[serde(default)]
    pub can_self_update: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manual_command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at_epoch_secs: Option<i64>,
    #[serde(default)]
    pub auth_state: PlaneAuthState,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_models: Vec<PlaneModelOptionDto>,
    /// Live slash commands advertised by the plane (e.g. ACP `available_commands_update`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub slash_commands: Vec<PlaneSlashCommand>,
    /// Safe, non-secret display identity of the signed-in account (email, org/tier, or auth mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_label: Option<String>,
    /// True strictly while an off-thread auth/model refresh probe is in flight for this plane.
    #[serde(default)]
    pub models_refreshing: bool,
    /// Honest outcome of the latest model refresh (`"Loaded 8 models"`, `"Model refresh timed out after 20s"`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_refresh_status: Option<String>,
    /// Active interactive in-app sign-in flow state, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub login_flow: Option<PlaneLoginFlowState>,
}

/// Lifecycle state of an interactive in-app sign-in flow for an external execution plane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlaneLoginFlowState {
    #[default]
    Idle,
    Starting {
        message: String,
    },
    AwaitingCode {
        auth_url: String,
        message: String,
    },
    Verifying {
        message: String,
    },
    Failed {
        message: String,
    },
}

/// Lifecycle state of an explicit user-triggered one-click CLI install or uninstall for an external plane.
#[derive(Clone, Debug, Default, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PlaneInstallState {
    #[default]
    Idle,
    Installing {
        message: String,
    },
    Uninstalling {
        message: String,
    },
    Failed {
        error: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        output_snippet: Option<String>,
    },
    Installed {
        resolved_path: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProtocolValidationError {
    EmptyId,
    IdTooLong {
        max: usize,
    },
    IdContainsControlCharacter,
    InvalidExternalUrl,
    InvalidWorkspacePath,
    /// A region size that is not a finite number (Phase Z2, ARCHITECTURE
    /// §1.1). Unreachable from the wire — JSON has no NaN/±Inf spelling and
    /// serde_json rejects out-of-range number literals at the parse boundary —
    /// so the check stands as a Rust-internal invariant for non-wire callers.
    InvalidRegionSize,
}
impl fmt::Display for ProtocolValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::EmptyId => f.write_str("stable id must not be empty"),
            Self::IdTooLong { max } => write!(f, "stable id exceeds {max} characters"),
            Self::IdContainsControlCharacter => {
                f.write_str("stable id contains a control character")
            }
            Self::InvalidExternalUrl => f.write_str("external URL must be an absolute HTTPS URL"),
            Self::InvalidWorkspacePath => f.write_str("path must be workspace-relative and safe"),
            Self::InvalidRegionSize => f.write_str("region size must be a finite number"),
        }
    }
}
impl std::error::Error for ProtocolValidationError {}
pub fn validate_stable_id(value: &str) -> Result<(), ProtocolValidationError> {
    if value.is_empty() {
        return Err(ProtocolValidationError::EmptyId);
    }
    if value.chars().count() > MAX_ID_LENGTH {
        return Err(ProtocolValidationError::IdTooLong { max: MAX_ID_LENGTH });
    }
    if value.chars().any(char::is_control) {
        return Err(ProtocolValidationError::IdContainsControlCharacter);
    }
    Ok(())
}
pub fn validate_external_url(value: &str) -> Result<(), ProtocolValidationError> {
    // WHATWG URL parsing normalizes `https:///host`; require an explicit
    // authority in the original spelling before accepting that parse.
    if !value.starts_with("https://") || value[8..].starts_with(['/', '\\']) {
        return Err(ProtocolValidationError::InvalidExternalUrl);
    }
    if value.chars().any(char::is_whitespace) || value.chars().any(char::is_control) {
        return Err(ProtocolValidationError::InvalidExternalUrl);
    }
    let url = Url::parse(value).map_err(|_| ProtocolValidationError::InvalidExternalUrl)?;
    if url.scheme() != "https"
        || url.host_str().filter(|host| !host.is_empty()).is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(ProtocolValidationError::InvalidExternalUrl);
    }
    Ok(())
}
pub fn validate_workspace_relative_path(value: &str) -> Result<(), ProtocolValidationError> {
    if value.is_empty()
        || value.chars().any(char::is_control)
        || value.starts_with(['/', '\\'])
        || value.starts_with("//")
        || value.starts_with("\\\\")
        || value.starts_with("\\\\?\\")
        || value.starts_with("\\\\.\\")
        || value.as_bytes().get(1).is_some_and(|byte| *byte == b':')
    {
        return Err(ProtocolValidationError::InvalidWorkspacePath);
    }
    if value.split(['/', '\\']).any(|segment| {
        segment.is_empty() || segment == "." || segment == ".." || segment.contains(':')
    }) {
        return Err(ProtocolValidationError::InvalidWorkspacePath);
    }
    Ok(())
}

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
pub struct ChatRequestDto {
    pub session_id: SessionId,
    pub message: String,
    pub model_id: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentRequestDto {
    pub session_id: SessionId,
    pub prompt: String,
    pub model_id: Option<String>,
    /// Phase Z3: the agent dock's permission mode. `execute` is the default
    /// (and pre-Z3 wire value) — the full §17.1 manifest with approvals
    /// gating side effects. `explore` arms the read-only tools only (the
    /// model cannot request a write). Plan-mode UX beyond this rides
    /// Phase 9's plan/apply split.
    #[serde(default)]
    pub mode: AgentModeDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system_instructions: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    /// Where the user was when the turn was sent. Optional: old clients and
    /// old turn records carry no editor context.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_context: Option<EditorContextDto>,
    /// Stage 3: typed file/selection/symbol attachments (replaces prose header injection).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<AttachmentDto>,
    /// Typed `@` context mentions (`file`, `folder`, `skill`, `rule`, `browser`, `console`, `diff`, `selection`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_mentions: Vec<ContextMentionDto>,
}
/// Typed context mention kind for `@` composer mentions.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextMentionKindDto {
    #[default]
    File,
    Folder,
    Skill,
    Rule,
    Browser,
    Console,
    Diff,
    Selection,
}

/// Structured context mention dispatched on `AgentRequestDto` and preserved on `MessageDto`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ContextMentionDto {
    pub kind: ContextMentionKindDto,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metadata: Option<String>,
}

/// Discovered skill metadata from `.agents/skills/*/SKILL.md` or configured skill dirs.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SkillSourceDto {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub path: String,
    pub scope: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MentionEntryKindDto {
    File,
    Folder,
    Skill,
    Rule,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MentionCandidateDto {
    pub kind: MentionEntryKindDto,
    pub label: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MentionSearchResultDto {
    pub has_workspace: bool,
    pub items: Vec<MentionCandidateDto>,
    pub skills: Vec<SkillSourceDto>,
    pub rules: Vec<RuleSourceDto>,
}
/// Stage 3: typed attachment kind for `AgentRequestDto::attachments`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKindDto {
    #[default]
    File,
    Selection,
    Symbol,
    Image,
}
/// Strict image MIME allowlist and bounds mirrored from `skarn-ai`.
pub const ALLOWED_IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

/// Stage 3 / W1: structured attachment reference sent alongside `AgentRequestDto`.
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct AttachmentDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<WorkspacePath>,
    #[serde(default)]
    pub kind: AttachmentKindDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_base64: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
}

impl fmt::Debug for AttachmentDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("AttachmentDto");
        s.field("path", &self.path)
            .field("kind", &self.kind)
            .field("selection", &self.selection)
            .field("label", &self.label)
            .field("mime_type", &self.mime_type)
            .field("name", &self.name)
            .field("width", &self.width)
            .field("height", &self.height);
        if let Some(ref b64) = self.data_base64 {
            let mime = self.mime_type.as_deref().unwrap_or("image/*");
            let approx_bytes = (b64.len() * 3) / 4;
            s.field("data_base64", &format!("[image: {mime}, {approx_bytes}B]"));
        } else {
            s.field("data_base64", &Option::<String>::None);
        }
        s.finish()
    }
}
/// Where the user is, at the moment the turn was sent. Never the file
/// contents: the agent reads those with `read_file`, so the prompt stays
/// small and the turn sees the same bytes the tools do.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct EditorContextDto {
    /// Workspace-relative path of the active buffer.
    pub path: String,
    /// Language id of the active buffer (e.g. "rust", "typescript").
    pub language: String,
    /// Last known selection, if any. Empty selections are omitted by the sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection: Option<Selection>,
    /// Whether the buffer has unsaved edits at send time.
    pub dirty: bool,
}
/// Canonical 3-tier permission model (`Review`, `Auto`, `Autopilot`) plus
/// internal `ReadOnly` (used by Plan mode). Legacy wire names deserialize via
/// serde aliases for backward compatibility.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentModeDto {
    #[serde(alias = "explore")]
    ReadOnly,
    #[default]
    #[serde(
        alias = "execute",
        alias = "ask",
        alias = "ask_before_changes",
        alias = "default"
    )]
    Review,
    #[serde(alias = "auto_edit", alias = "accept_edits", alias = "auto_edits")]
    Auto,
    #[serde(alias = "full_access", alias = "yolo", alias = "turbo")]
    Autopilot,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionDto {
    Approve,
    Answer,
    Deny,
    ApproveAllThisTurn,
    /// Phase 9b: request a revised plan. A plan card answers with this; the
    /// session stays in plan mode and the model proposes again.
    Revise,
    Stop,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum AgentDecisionResolutionDto {
    Question {
        option_id: Option<String>,
        text: Option<String>,
    },
    Plan {
        decision: String,
        feedback: Option<String>,
    },
    Scoped {
        grant: GrantDecisionDto,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_pattern: Option<String>,
    },
}

/// One option on a structured question (Phase 9a/§19.4).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QuestionPromptOptionDto {
    /// Stable option id; the UI echoes it in `AgentDecisionResolution`.
    pub id: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// The prompt that rides an `approval_needed` card when the model asked a
/// structured question. It mirrors the frontend's `AgentQuestionPrompt`
/// verbatim, so the question card is one route: the normal approval park, the
/// normal `AgentDecision` answer. The plan prompt is carried by
/// `ApprovalNeededDto::plan` and built by the UI, so only questions need this
/// payload.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DecisionPromptDto {
    Question {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        header: Option<String>,
        question: String,
        #[serde(default)]
        options: Vec<QuestionPromptOptionDto>,
        /// Free text is offered unless the model explicitly disabled it; a
        /// question with no options is always answerable in text.
        #[serde(default = "default_true")]
        allow_free_text: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        free_text_placeholder: Option<String>,
    },
}

fn default_true() -> bool {
    true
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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceId {
    Files,
    Search,
    Git,
    Problems,
    Agent,
    /// Phase 8: the Workflows run panel in the primary sidebar.
    Workflows,
    #[serde(alias = "terminal_placeholder")]
    Terminal,
    Decisions,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionId {
    PrimarySidebar,
    AgentDock,
    BottomDock,
}

// ---------------------------------------------------------------------------
// Phase Z2 — shell layout geometry (docs/ui/PHASE_Z2_ARCHITECTURE.md §1.1).
//
// These constants are the single source of truth for region bounds and
// defaults: `bootstrap.layout_constraints` carries the bounds to the frontend
// (no bound is ever a JS literal) and `skarn-settings`' `layout.*` defaults
// delegate to the same constants (§4.2). tokens.css intentionally carries no
// region values for exactly this reason. Sources: bounds 160/480, 240/600 and
// the 400px editor floor from UI_SPEC §2's region table; defaults 240/360/200
// and the closed first-run agent/bottom states from the same table.
// ---------------------------------------------------------------------------

/// Primary sidebar width bounds (UI_SPEC §2).
pub const PRIMARY_SIDEBAR_MIN_PX: f32 = 160.0;
pub const PRIMARY_SIDEBAR_MAX_PX: f32 = 480.0;
/// Primary sidebar stored default (§1.1's table: 240px, open first-run).
pub const PRIMARY_SIDEBAR_DEFAULT_PX: f32 = 240.0;

/// Agent dock width bounds (UI_SPEC §2).
pub const AGENT_DOCK_MIN_PX: f32 = 240.0;
pub const AGENT_DOCK_MAX_PX: f32 = 600.0;
/// Agent dock stored default (§1.1's table: 360px, closed first-run).
pub const AGENT_DOCK_DEFAULT_PX: f32 = 360.0;

/// Bottom dock height bounds. UI_SPEC §2's "min 0" meant *hidden*, which the
/// protocol models as `bottom_dock_open: false`; an open dock gets a usable
/// 120px floor (Z2 decision, §1.1). Rust enforces the static 800px ceiling —
/// the 50%-of-workbench rule is dynamic and cannot be validated in Rust, so
/// the frontend additionally clamps to it before dispatching (§1.1, §2.3).
pub const BOTTOM_DOCK_MIN_PX: f32 = 120.0;
pub const BOTTOM_DOCK_MAX_PX: f32 = 800.0;
/// Bottom dock stored default (§1.1's table: 200px, closed first-run).
pub const BOTTOM_DOCK_DEFAULT_PX: f32 = 200.0;

/// Bottom-dock ceiling as a fraction of the measured workbench height
/// (frontend-side clamp; Rust does not know the webview's workbench height).
pub const BOTTOM_DOCK_MAX_WORKBENCH_RATIO: f32 = 0.5;

/// The editor region never goes below this width (UI_SPEC §2 region ②'s min).
/// A frontend-enforced derived constraint — no protocol validation.
pub const EDITOR_MIN_WIDTH_PX: f32 = 400.0;

/// Resize handle hit-zone width (the brief §6's ≥6px rule).
pub const RESIZE_HIT_ZONE_MIN_PX: f32 = 6.0;

/// Editor split count bounds (UI_SPEC §3.3).
pub const EDITOR_SPLITS_MIN: u8 = 1;
pub const EDITOR_SPLITS_MAX: u8 = 4;

/// The surfaces the primary sidebar can show (region-strict Project rail).
pub const ACTIVITY_VIEWS: [SurfaceId; 4] = [
    SurfaceId::Files,
    SurfaceId::Search,
    SurfaceId::Git,
    SurfaceId::Workflows,
];

/// The surfaces the bottom dock can show (region-strict Process dock).
pub const BOTTOM_VIEWS: [SurfaceId; 3] = [
    SurfaceId::Problems,
    SurfaceId::Terminal,
    SurfaceId::Decisions,
];

/// Clamp a ResizeRegion value into the region's bounds (§1.1). Finite
/// out-of-range values are clamped, never rejected (drag-end values
/// routinely land a fraction past a bound). The non-finite check is a
/// Rust-internal invariant guard: JSON cannot carry NaN/±Inf and serde_json
/// rejects out-of-range number literals at the parse boundary, so no wire
/// input can reach it — it exists for future non-wire callers, not as a wire
/// threat model.
pub fn clamp_region_size(region: RegionId, size_px: f32) -> Result<f32, ProtocolValidationError> {
    if !size_px.is_finite() {
        return Err(ProtocolValidationError::InvalidRegionSize);
    }
    let (min, max) = match region {
        RegionId::PrimarySidebar => (PRIMARY_SIDEBAR_MIN_PX, PRIMARY_SIDEBAR_MAX_PX),
        RegionId::AgentDock => (AGENT_DOCK_MIN_PX, AGENT_DOCK_MAX_PX),
        RegionId::BottomDock => (BOTTOM_DOCK_MIN_PX, BOTTOM_DOCK_MAX_PX),
    };
    Ok(size_px.clamp(min, max))
}
/// Optional per-plane CLI executable path overrides shared between Settings UI and runtime.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlaneBinaryOverridesDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_cli: Option<String>,
}

impl PlaneBinaryOverridesDto {
    pub fn is_empty(&self) -> bool {
        self.antigravity.is_none()
            && self.claude_agent.is_none()
            && self.codex.is_none()
            && self.gemini_cli.is_none()
    }

    pub fn get_for_plane(&self, plane_id: &PlaneId) -> Option<&str> {
        match plane_id.as_str() {
            ANTIGRAVITY_ACP_PLANE_ID => self.antigravity.as_deref(),
            CLAUDE_AGENT_PLANE_ID => self.claude_agent.as_deref(),
            CODEX_APP_SERVER_PLANE_ID => self.codex.as_deref(),
            GEMINI_CLI_ACP_PLANE_ID => self.gemini_cli.as_deref(),
            _ => None,
        }
    }

    pub fn with_plane_override(mut self, plane_id: &PlaneId, value: Option<String>) -> Self {
        let cleaned = value.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        match plane_id.as_str() {
            ANTIGRAVITY_ACP_PLANE_ID => self.antigravity = cleaned,
            CLAUDE_AGENT_PLANE_ID => self.claude_agent = cleaned,
            CODEX_APP_SERVER_PLANE_ID => self.codex = cleaned,
            GEMINI_CLI_ACP_PLANE_ID => self.gemini_cli = cleaned,
            _ => {}
        }
        self
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingsPatchDto {
    #[serde(default)]
    pub reduced_motion: Option<bool>,
    #[serde(default)]
    pub theme: Option<String>,
    /// Editor preferences (P1 settings slice). Every field is optional and
    /// serde-defaulted, so a pre-P1 patch (`{"theme": "light"}`) still parses.
    #[serde(default)]
    pub editor_font_size: Option<u32>,
    #[serde(default)]
    pub editor_tab_size: Option<u32>,
    #[serde(default)]
    pub editor_word_wrap: Option<bool>,
    /// Rebindable keybinds (the same grammar as `Keybind::parse`). The
    /// desktop validates and canonicalizes each one before persisting.
    #[serde(default)]
    pub keybind_command_palette: Option<String>,
    #[serde(default)]
    pub keybind_fuzzy_find: Option<String>,
    #[serde(default)]
    pub keybind_toggle_chat: Option<String>,
    #[serde(default)]
    pub keybind_save: Option<String>,
    /// Startup update check (UI_SPEC §11). `None` leaves the stored value
    /// untouched; the About dialog's manual check ignores this flag.
    #[serde(default)]
    pub check_for_updates: Option<bool>,
    /// Settings > AI Gateway "Assistant providers": the ids the user turned
    /// off. `Some` replaces the whole list (an empty list re-enables every
    /// provider); `None` leaves it untouched. The desktop validates each id
    /// against `skarn_settings::KNOWN_PROVIDER_IDS`.
    #[serde(default)]
    pub disabled_providers: Option<Vec<String>>,
    /// Workspace trust for the agent's shell tool: risky commands need both
    /// trust and an approval. `None` leaves the stored value untouched.
    #[serde(default)]
    pub workspace_trusted: Option<bool>,
    /// Stage 3: global `local_only` privacy mode (blocks cloud decision providers).
    #[serde(default)]
    pub local_only: Option<bool>,
    /// Stage 3: per-workspace `local_only` override for the currently attached workspace.
    #[serde(default)]
    pub workspace_local_only: Option<bool>,
    /// Stage 3: clear the per-workspace `local_only` override so it inherits global.
    #[serde(default)]
    pub clear_workspace_local_only: Option<bool>,
    /// Stage 4: decision provider configuration patch.
    #[serde(default)]
    pub decision_providers: Option<DecisionProviderConfigPatchDto>,
    /// Optional per-plane CLI binary path overrides (`Some` replaces all 4 slots).
    #[serde(default)]
    pub plane_binaries: Option<PlaneBinaryOverridesDto>,
    /// Optional boot startup mode (`agents_standalone`, `editor_only`, `editor_split`, `both`, `restore_last`).
    #[serde(default)]
    pub startup_mode: Option<StartupMode>,
    /// Optional custom root folder for one-click Coding Plane CLI installs.
    /// `Some("")` clears back to Skarn's default `<app_data>/tools`.
    #[serde(default)]
    pub plane_install_root: Option<String>,
    /// Optional persisted last-selected ready execution plane id.
    /// `Some("")` clears back to `None` (`native_skarn`); `None` leaves untouched.
    #[serde(default)]
    pub last_execution_plane: Option<String>,
}

/// Default history page size for `GitLog` when the caller omits `limit`.
fn default_git_log_limit() -> u32 {
    50
}

/// Boot startup surface preference for the desktop shell.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartupMode {
    /// Boot directly into the Standalone Agents Window without spawning the Code Editor.
    AgentsStandalone,
    /// Boot into the Code Editor without the inline Agent dock.
    EditorOnly,
    /// Boot into the Code Editor (existing default).
    #[default]
    EditorSplit,
    /// Open both Agents and Editor peer windows together.
    Both,
    /// Reopen whichever surface (`editor` or `agents`) was last focused.
    RestoreLast,
}

pub fn default_last_active_surface() -> String {
    "editor".to_owned()
}

pub fn normalize_surface_name(raw: &str) -> String {
    if raw.trim().eq_ignore_ascii_case("agents") {
        "agents".to_owned()
    } else {
        "editor".to_owned()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum FrontendCommand {
    GetBootstrapState,
    OpenFolder,
    /// Phase Z4: open a workspace at an absolute root path. The folder
    /// picker (pick_folder) supplies the path; tests use this arm
    /// directly so no native dialog runs in the gate.
    OpenFolderAt {
        root: String,
    },
    /// P1: close the open folder. Drops every buffer, stops the language
    /// servers and clears their diagnostics; the shell returns to the
    /// no-workspace state.
    CloseFolder,
    /// Phase Z4: rebuild the file tree from disk and emit
    /// FileTreeChanged (the explorer's refresh affordance).
    RefreshTree,
    /// Phase Z4: select a workspace-relative file in the OS file manager.
    RevealInExplorer {
        path: WorkspacePath,
    },
    OpenFile {
        path: WorkspacePath,
    },
    CloseBuffer {
        buffer_id: BufferId,
    },
    /// P1 active-buffer fix: the web shell's tab switch. Bootstrap then
    /// reports the buffer the user actually selected, not the first one in
    /// path order.
    SetActiveBuffer {
        buffer_id: BufferId,
    },
    SaveBuffer {
        buffer_id: BufferId,
    },
    /// P2 gap 3: a dirty buffer changed on disk. Reload it from disk,
    /// discarding the local edits, and sync the language server.
    ReloadBufferFromDisk {
        buffer_id: BufferId,
    },
    /// P2 gap 3: keep the local edits and clear the external-change marker.
    KeepBufferEdits {
        buffer_id: BufferId,
    },
    ApplyEditorChange {
        buffer_id: BufferId,
        version: u64,
        changes: Vec<TextChange>,
    },
    SetSelection {
        buffer_id: BufferId,
        selection: Selection,
    },
    /// Phase Z4b: resolve hover at a buffer position (the editor's 600 ms
    /// hold). The answer is a `HoverResult` event.
    HoverAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// Phase Z4b: go-to-definition at a buffer position.
    DefinitionAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// Phase Z4b: completions at a buffer position.
    CompletionAt {
        buffer_id: BufferId,
        position: TextPosition,
    },
    /// P1: restart one language server (truthful status follows as
    /// `LspServerStateChanged` events). `language` is a wire language id
    /// (`rust`, `typescript`, `javascript`) or a server name.
    LspRestart {
        language: String,
    },
    SendChat {
        request_id: RequestId,
        request: ChatRequestDto,
    },
    StopChat {
        request_id: RequestId,
    },
    SendAgent {
        request_id: RequestId,
        request: AgentRequestDto,
    },
    AgentDecision {
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        resolution: Option<AgentDecisionResolutionDto>,
    },
    RetryMessage {
        session_id: SessionId,
        message_id: MessageId,
    },
    /// Rewind a session to the named user message (dropping that message and
    /// everything after it from the conversation while leaving files on disk
    /// untouched) and immediately re-send the edited prompt.
    EditMessage {
        session_id: SessionId,
        message_id: MessageId,
        content: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<AttachmentDto>,
    },
    SwitchSession {
        session_id: SessionId,
    },
    /// Delete a session: remove it from the dock and, for a durable agent
    /// session, remove its `.skarn/agent-sessions/{id}` store.
    /// When `cleanup_worktree` is true, also removes the session's managed
    /// Git worktree (refusing dirty worktrees unless `force_worktree` is true).
    DeleteSession {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        cleanup_worktree: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force_worktree: bool,
    },
    NewSession,
    /// Opt-in session creation supporting Git worktree isolation (defaults to `Direct`)
    /// and optional explicit execution plane, model, and reasoning effort for turn 1.
    CreateSession {
        #[serde(default)]
        isolation: WorkspaceIsolation,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_ref: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plane_id: Option<PlaneId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reasoning_effort: Option<String>,
    },
    /// Safely remove a session's Skarn-managed Git worktree (returns
    /// `dirty_worktree` when dirty and `force == false`).
    CleanupWorktree {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        force: bool,
    },
    RenameSession {
        session_id: SessionId,
        title: String,
    },
    QueueAgent {
        request_id: RequestId,
        request: AgentRequestDto,
    },
    UpdateQueuedAgent {
        session_id: SessionId,
        request_id: RequestId,
        request: AgentRequestDto,
    },
    RemoveQueuedAgent {
        session_id: SessionId,
        request_id: RequestId,
    },
    ReorderAgentQueue {
        session_id: SessionId,
        request_ids: Vec<RequestId>,
    },
    ClearAgentQueue {
        session_id: SessionId,
    },
    ResumeAgentQueue {
        session_id: SessionId,
    },
    /// Phase 9d: refresh the resume picker. The answer is a full bootstrap
    /// whose `agent_sessions` is freshly scanned from disk.
    ListAgentSessions,
    /// Phase 9d: arm/disarm session full access. The flag lives only in the
    /// engine's session memory: it is never written to disk and resets on
    /// switch/new/restart.
    SetAgentAutoApprove {
        session_id: SessionId,
        enabled: bool,
    },
    Search {
        query: SearchQueryDto,
    },
    FindInBuffer {
        buffer_id: BufferId,
        query: String,
        options: FindOptionsDto,
    },
    ReplaceCurrent {
        buffer_id: BufferId,
        replacement: String,
    },
    ReplaceAll {
        buffer_id: BufferId,
        replacement: String,
    },
    GitStage {
        path: WorkspacePath,
    },
    GitUnstage {
        path: WorkspacePath,
    },
    GitCommit {
        message: String,
    },
    OpenGitDiff {
        path: WorkspacePath,
    },
    // Daily git (typed commands for the branch / history / stash / merge and
    // network surface). Every path is a `WorkspacePath`, so the protocol
    // already rejects traversal and absolute paths at the parse boundary; the
    // backend re-checks containment against the real work tree.
    // Payload field names match `apps/skarn-desktop/frontend/src/bridge/
    // bridge.ts` exactly (`checkout`, `count`, `sha`, `message`, `resolution`);
    // the reply shapes live in [`GitCommandReplyDto`].
    GitBranches,
    GitCreateBranch {
        name: String,
        #[serde(default)]
        checkout: bool,
    },
    GitSwitchBranch {
        name: String,
    },
    GitDeleteBranch {
        name: String,
    },
    GitLog {
        #[serde(default = "default_git_log_limit")]
        count: u32,
        #[serde(default)]
        path: Option<WorkspacePath>,
    },
    GitShowCommit {
        sha: String,
    },
    /// Discard every local change to one path: the working-tree edit and any
    /// staged entry. An untracked (or newly staged) file is deleted.
    GitDiscard {
        path: WorkspacePath,
    },
    GitStageAll,
    GitUnstageAll,
    GitStashSave {
        #[serde(default)]
        message: Option<String>,
    },
    GitStashList,
    GitStashApply {
        #[serde(default)]
        index: u32,
    },
    GitStashPop {
        #[serde(default)]
        index: u32,
    },
    GitStashDrop {
        index: u32,
    },
    GitMerge {
        branch: String,
    },
    #[serde(rename = "git_conflict_resolve")]
    GitResolveConflict {
        path: WorkspacePath,
        resolution: GitConflictSideDto,
    },
    // The bridge sends no payload for the network commands: the backend uses
    // the branch's configured remote and the checked-out branch. Unit
    // variants keep that wire shape exact.
    GitFetch,
    GitPull,
    GitPush,
    ToggleSurface {
        surface: SurfaceId,
    },
    ResizeRegion {
        region: RegionId,
        size_px: f32,
    },
    SaveLayout,
    OpenExternal {
        url: String,
    },
    /// Open the app-data log directory (the rotating panic/fatal log) in the
    /// OS file manager. Needs no workspace: it is a support action.
    OpenLogs,
    SettingsUpdate {
        patch: SettingsPatchDto,
    },
    // Phase 8 — workflows. `WorkflowRun` is the confirmation card's Approve;
    // `WorkflowResume` replays/unpauses a journaled run; `WorkflowStop` kills
    // the run and its in-flight children; `WorkflowDecision` answers a
    // `WorkflowApprovalNeeded` card (single-use, like `AgentDecision`).
    WorkflowRun {
        request_id: RequestId,
        spec: WorkflowSpecDto,
    },
    WorkflowResume {
        request_id: RequestId,
        run_id: String,
        /// Whether the user has accepted that resume may dispatch an `ask`
        /// again whose tools already applied effects. False by default, so a
        /// pre-flag payload resumes fail-closed.
        #[serde(default)]
        allow_incomplete_asks: bool,
        // No `max_cost_usd` here on purpose: resume replays the confirmed
        // grant and never raises it. A run that exhausted its cap is refused
        // with `workflow_budget_exhausted`; continuing needs a new run and a
        // newly confirmed budget.
        /// Whether the user has accepted durable evidence that tool effects
        /// may already exist for this run (an unfinished `started` record, or
        /// an effect owned by an unfinished ask). This is a separate action
        /// from ordinary Resume; false by default so old payloads refuse.
        #[serde(default)]
        acknowledge_partial_effects: bool,
    },
    WorkflowStop {
        request_id: RequestId,
    },
    WorkflowDecision {
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
    },
    // Phase 10 — the embedded terminal. `TerminalCreate` names the request so
    // the invoke and its retry are correlated at the transport level; the
    // `TerminalCreated` event carries the minted session id every later
    // command names. There is no `cwd` or `shell` field on purpose: the
    // backend roots every session at the open workspace and picks the shell
    // itself, so a payload cannot point a process outside the workspace.
    TerminalCreate {
        request_id: RequestId,
        cols: u16,
        rows: u16,
    },
    TerminalInput {
        terminal_id: String,
        data: String,
    },
    TerminalResize {
        terminal_id: String,
        cols: u16,
        rows: u16,
    },
    TerminalClose {
        terminal_id: String,
    },
    // Stage 3 — turn checkpoints, scoped grants, and clocked question countdowns.
    UndoAgentTurn {
        session_id: SessionId,
        turn_id: TurnId,
    },
    ReapplyAgentTurn {
        session_id: SessionId,
        turn_id: TurnId,
    },
    RevokeScopedGrant {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        session_id: Option<SessionId>,
        action_class: ActionClassDto,
        target_pattern: String,
    },
    SetQuestionCountdown {
        request_id: RequestId,
        approval_id: ApprovalId,
        paused: bool,
    },
    // Stage 4 — BYOK decision providers, Laya lifecycle, telemetry & offline A/B eval.
    SetDecisionProviderKey {
        provider: DecisionProviderKindDto,
        api_key: String,
    },
    DeleteDecisionProviderKey {
        provider: DecisionProviderKindDto,
    },
    TestDecisionProvider {
        provider: DecisionProviderKindDto,
    },
    ProbeLayaHardware,
    InstallLaya {
        profile: LayaProfileDto,
    },
    SelfTestLaya,
    RollbackLaya,
    UninstallLaya,
    GetDecisionTelemetry,
    RunDecisionEval {
        #[serde(default)]
        include_live_cloud: bool,
    },
    // Card W1 — per-session reasoning effort, session pin, and live task list mutations.
    SetSessionReasoningEffort {
        session_id: SessionId,
        #[serde(default)]
        effort: Option<String>,
    },
    SetSessionPinned {
        session_id: SessionId,
        pinned: bool,
    },
    SetSessionExpectedBranch {
        session_id: SessionId,
        #[serde(default)]
        branch_name: Option<String>,
    },
    SetSessionPlane {
        session_id: SessionId,
        plane_id: PlaneId,
    },
    RefreshPlaneUsage {
        plane_id: PlaneId,
    },
    CheckPlaneUpdates,
    RedetectPlanes,
    RefreshPlaneModels {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        plane_id: Option<PlaneId>,
    },
    UpdatePlaneCli {
        plane_id: PlaneId,
    },
    InstallPlaneCli {
        plane_id: PlaneId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target_dir: Option<String>,
    },
    LoginPlaneCli {
        plane_id: PlaneId,
    },
    SubmitPlaneLoginCode {
        plane_id: PlaneId,
        code: String,
    },
    CancelPlaneLogin {
        plane_id: PlaneId,
    },
    UninstallPlaneCli {
        plane_id: PlaneId,
    },
    ToggleSessionTask {
        session_id: SessionId,
        task_id: String,
        status: TodoStatusDto,
    },
    MutateSessionTasks {
        session_id: SessionId,
        op: TaskMutationOp,
    },
    // Card M1 — per-provider model allowlist, custom models, and live tool probe.
    SetProviderEnabledModels {
        provider_id: String,
        model_ids: Vec<String>,
    },
    AddCustomProviderModel {
        provider_id: String,
        model_id: String,
    },
    RemoveCustomProviderModel {
        provider_id: String,
        model_id: String,
    },
    ProbeModelToolSupport {
        provider_id: String,
        model_id: String,
    },
    // Pass H1 — Project-wise workspace switching, Scratch mode, and mid-session model handoff.
    SelectProject {
        path: String,
    },
    ClearActiveProject,
    HandoffSessionModel {
        session_id: SessionId,
        target_model_id: String,
        #[serde(default)]
        compact: bool,
    },
    /// Composer `@` mention discovery query (workspace files/folders, skills, and rules).
    SearchMentions {
        #[serde(default)]
        query: String,
        #[serde(default)]
        limit: Option<u32>,
    },
    /// Create or focus the Code Editor peer window on demand, optionally switching workspace and opening a file.
    OpenEditorWindow {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        project_path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_path: Option<String>,
    },
    /// Persist the preferred boot surface (`agents_standalone`, `editor_split`, `restore_last`).
    SetStartupMode {
        mode: StartupMode,
    },
    /// Persist whether closing the last window keeps the core alive in the system tray.
    SetKeepRunningInTray {
        enabled: bool,
    },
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelHandoffModeDto {
    #[default]
    Carried,
    Compacted,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelHandoffEventDto {
    pub from_model_id: String,
    pub to_model_id: String,
    pub mode: ModelHandoffModeDto,
    pub estimated_tokens: u64,
    pub timestamp: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

pub const DEFAULT_COMPACTION_THRESHOLD_RATIO: f32 = 0.85;

fn default_compaction_threshold_ratio() -> f32 {
    DEFAULT_COMPACTION_THRESHOLD_RATIO
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextWindowUsageDto {
    #[serde(default)]
    pub used_tokens: u64,
    #[serde(default)]
    pub context_window: u64,
    #[serde(default = "default_compaction_threshold_ratio")]
    pub compaction_threshold_ratio: f32,
    #[serde(default)]
    pub system_and_tools_tokens: u64,
    #[serde(default)]
    pub system_and_rules_tokens: u64,
    #[serde(default)]
    pub tools_tokens: u64,
    #[serde(default)]
    pub messages_tokens: u64,
    #[serde(default)]
    pub attachments_tokens: u64,
    #[serde(default)]
    pub is_estimated: bool,
}

impl Default for ContextWindowUsageDto {
    fn default() -> Self {
        Self {
            used_tokens: 0,
            context_window: 0,
            compaction_threshold_ratio: DEFAULT_COMPACTION_THRESHOLD_RATIO,
            system_and_tools_tokens: 0,
            system_and_rules_tokens: 0,
            tools_tokens: 0,
            messages_tokens: 0,
            attachments_tokens: 0,
            is_estimated: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionModelHandedOffDto {
    pub session_id: SessionId,
    pub handoff: ModelHandoffEventDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionDto {
    pub session_id: SessionId,
    pub title: String,
    pub message_ids: Vec<MessageId>,
    pub active: bool,
    /// Phase 9b: the session's plan phase, hydrated into the dock's plan
    /// spine. Defaulted so a pre-9b snapshot still loads (as executing).
    #[serde(default)]
    pub plan_phase: PlanPhaseDto,
    /// Phase 9b: the approved/proposed plan, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9b: the session's stored todos.
    #[serde(default)]
    pub todos: Vec<TodoDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ProtocolErrorDto>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Pass H1: Durable mid-session model handoff boundaries recorded for this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_events: Vec<ModelHandoffEventDto>,
    /// Projected active context window usage telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}

// ---------------------------------------------------------------------------
// Phase 9b — plan mode and live todos (ROADMAP Phase 9b). Additive to
// protocol_version 1; every field has a serde default so pre-9b payloads
// still load.
// ---------------------------------------------------------------------------

/// The session's plan phase. `executing` is the pre-9b behavior.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanPhaseDto {
    Planning,
    #[default]
    Executing,
}

/// The plan card's payload: optional one-line context and the ordered steps.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanApprovalDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default)]
    pub steps: Vec<String>,
}

/// One stored todo item.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TodoDto {
    pub id: String,
    #[serde(alias = "text")]
    pub title: String,
    #[serde(default)]
    pub status: TodoStatusDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_form: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TodoStatusDto {
    #[default]
    Pending,
    InProgress,
    Completed,
    Blocked,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TaskMutationOp {
    Add {
        title: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        active_form: Option<String>,
    },
    ClearCompleted,
    ClearAll,
}

/// `PlanStateChanged` — the session's phase or proposed/approved plan moved.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PlanStateDto {
    pub session_id: SessionId,
    #[serde(default)]
    pub phase: PlanPhaseDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
}

/// `TodosChanged` — the session's stored list was replaced.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TodosDto {
    pub session_id: SessionId,
    #[serde(default)]
    pub todos: Vec<TodoDto>,
}
/// Safe user-message image attachment metadata and local preview URL carried on [`MessageDto`].
#[derive(Clone, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageImageAttachmentDto {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mime_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    pub size_bytes: usize,
    pub preview_data_url: String,
}

impl fmt::Debug for MessageImageAttachmentDto {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageImageAttachmentDto")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("mime_type", &self.mime_type)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("size_bytes", &self.size_bytes)
            .field(
                "preview_data_url",
                &format!("[image: {}, {}B]", self.mime_type, self.size_bytes),
            )
            .finish()
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MessageDto {
    pub message_id: MessageId,
    pub session_id: SessionId,
    pub role: MessageRole,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub images: Vec<MessageImageAttachmentDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_mentions: Vec<ContextMentionDto>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRole {
    User,
    Assistant,
    Tool,
    System,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApprovalDto {
    pub approval_id: ApprovalId,
    pub request_id: RequestId,
    pub turn_id: TurnId,
    pub session_id: SessionId,
    pub summary: String,
    pub can_approve_all_this_turn: bool,
    /// Phase 9b: the plan payload for a parked `exit_plan_mode` card, so a
    /// reload can rebuild the same plan card. Absent on every other card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9a/§19.4: the parked question's prompt, so a reload rebuilds the
    /// same question card. Absent on every non-question card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_prompt: Option<DecisionPromptDto>,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCapabilityDto {
    Supported,
    Unsupported,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSupportStatusDto {
    Verified,
    Unsupported,
    #[default]
    Unverified,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCategoryDto {
    #[default]
    Chat,
    Embedding,
    Safety,
    Translation,
    Media,
    Other,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningKindDto {
    #[default]
    None,
    Toggle,
    Levels,
    Budget,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ReasoningCapabilityDto {
    #[serde(default)]
    pub kind: ReasoningKindDto,
    /// Exact native wire values (e.g. `["low","medium","high","xhigh"]`).
    #[serde(default)]
    pub supported_levels: Vec<String>,
    /// Native default level (or `"enabled"`/`"disabled"` for toggle), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_level: Option<String>,
    /// When true, thinking cannot be disabled (hide `"none"` / off option).
    #[serde(default)]
    pub mandatory: bool,
    /// True for Custom OpenAI-compatible endpoints allowing unverified passthrough.
    #[serde(default)]
    pub supports_custom_passthrough: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelDto {
    pub id: String,
    pub display_name: String,
    pub available: bool,
    /// Additive tri-state tool-calling capability. Defaults to `unknown` for
    /// backwards compatibility with older payloads.
    #[serde(default)]
    pub tool_capability: ToolCapabilityDto,
    /// Card M1: 3-tier tool support status (`verified`, `unsupported`, `unverified`).
    #[serde(default)]
    pub tool_support_status: ToolSupportStatusDto,
    /// Card M1: coarse model category (`chat`, `embedding`, `safety`, `translation`, `media`, `other`).
    #[serde(default)]
    pub model_category: ModelCategoryDto,
    /// Card M1: known context window in tokens, when reported or cataloged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// Structured per-model reasoning/thinking capability.
    #[serde(default)]
    pub reasoning_capability: ReasoningCapabilityDto,
    /// Whether this model supports multimodal image inputs.
    #[serde(default)]
    pub supports_vision: bool,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatStateDto {
    pub sessions: Vec<SessionDto>,
    pub messages: Vec<MessageDto>,
    pub active_session_id: Option<SessionId>,
    pub active_request_id: Option<RequestId>,
    pub active_turn_id: Option<TurnId>,
    pub pending_approval: Option<ApprovalDto>,
    /// Every session's park; the singular field remains the selected session projection.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_approvals: Vec<ApprovalDto>,
    /// Phase 9 session slice: the active session's authoritative todo list.
    /// Additive and serde-defaulted, so a pre-Phase-9 bootstrap loads with no
    /// todos rather than failing. Per-session copies ride [`SessionDto`].
    #[serde(default)]
    pub todos: Vec<TodoDto>,
}

/// Complete process-live Agents state, independent of the replay retention ring.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentsSnapshotDto {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub workspace_id: String,
    pub snapshot_sequence: u64,
    pub selected_session_id: Option<SessionId>,
    pub sessions: Vec<AgentSessionLiveDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionLiveDto {
    pub session_id: SessionId,
    pub title: String,
    pub created_at: Option<u64>,
    pub updated_at: Option<u64>,
    pub model_id: Option<String>,
    pub mode: AgentModeDto,
    pub durable: bool,
    pub active_request_id: Option<RequestId>,
    pub active_turn_id: Option<TurnId>,
    pub state: Option<AgentStateDto>,
    pub messages: Vec<MessageDto>,
    pub timeline: Vec<AgentTimelineEntryDto>,
    pub approvals: Vec<ApprovalNeededDto>,
    pub plan_phase: PlanPhaseDto,
    pub plan: Option<PlanApprovalDto>,
    pub todos: Vec<TodoDto>,
    pub queue: Vec<AgentQueueItemDto>,
    pub subagents: Vec<SubagentSnapshotDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ProtocolErrorDto>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// Pass H1: Durable mid-session model handoff boundaries recorded for this session.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub handoff_events: Vec<ModelHandoffEventDto>,
    /// Projected active context window usage telemetry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
    /// `true` once the user explicitly renamed this session (auto-titling must never overwrite it).
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `native_skarn`).
    #[serde(default)]
    pub plane_id: PlaneId,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the session's managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the session's worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
    /// Active cold-start launch phase (`None` once the first response event, error, cancel, or turn completion arrives).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launch_state: Option<PlaneLaunchStateDto>,
}

impl AgentSessionLiveDto {
    /// Canonical effective workspace root for this session: returns the linked
    /// worktree path when isolated, or `project_path` when running directly.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentTimelineEntryDto {
    pub sequence: u64,
    pub event: AgentTimelineEventDto,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "payload", rename_all = "snake_case")]
pub enum AgentTimelineEventDto {
    /// Full accumulated text, not an incremental delta. Sequence is the last delta ordinal.
    Message(ChatDeltaDto),
    ToolCallStarted(ToolCallStartedDto),
    ToolResult(ToolResultDto),
    ChatCompleted(ChatCompletedDto),
    ChatFailed(ChatFailedDto),
    AgentTurnDone(AgentTurnDoneDto),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentSnapshotDto {
    pub started: SubagentActivityDto,
    pub state: SubagentRunState,
    pub tool_name: Option<String>,
    pub timeline: Vec<SubagentActivityDto>,
    pub completed: Option<SubagentCompletedDto>,
    pub cancelled: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentQueueItemDto {
    pub request_id: RequestId,
    pub request: AgentRequestDto,
    pub created_at: u64,
    pub status: AgentQueueStatusDto,
    pub error: Option<ProtocolErrorDto>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentQueueStatusDto {
    Queued,
    Starting,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentQueueChangedDto {
    pub session_id: SessionId,
    pub queue: Vec<AgentQueueItemDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionRenamedDto {
    pub session_id: SessionId,
    pub title: String,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewSessionResultDto {
    pub session_id: SessionId,
}

// ---------------------------------------------------------------------------
// Phase 9d — durable agent sessions (ARCHITECTURE §19.1).
//
// The resume picker's data comes from `.skarn/agent-sessions/{id}/`. It is a
// read-only projection: a switch/resume restores the transcript, todos, plan,
// model, mode and parked cards; the session auto-approve flag has no wire
// field because it must never survive a process or a switch.
// ---------------------------------------------------------------------------

/// One durable session in the resume picker (newest first).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentSessionSummaryDto {
    pub session_id: SessionId,
    pub title: String,
    /// Wall-clock milliseconds since the Unix epoch (the store's unit).
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `execute` / `explore` / `plan`; `auto` is never persisted.
    #[serde(default)]
    pub mode: String,
    /// The restored park, if any. It is shown once and never auto-executes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<AgentParkSummaryDto>,
    /// True once a compaction cursor was recorded (full transcript preserved).
    #[serde(default)]
    pub compacted: bool,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_name: Option<String>,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    /// Pass H1: Owning project folder path (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Pass H1: Owning project folder basename (`None` = No Project / Scratch chat).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// `true` once the user explicitly renamed this session.
    #[serde(default)]
    pub title_is_custom: bool,
    /// Execution plane assigned to this session (defaults to `native_skarn`).
    #[serde(default)]
    pub plane_id: PlaneId,
    /// Workspace isolation mode (`direct` by default, `worktree` when isolated).
    #[serde(default)]
    pub workspace_isolation: WorkspaceIsolation,
    /// Linked Git worktree path when `workspace_isolation == Worktree`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_path: Option<String>,
    /// Branch checked out in the session's managed worktree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_branch: Option<String>,
    /// Main repository root from which the session's worktree was branched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_repo_root: Option<String>,
}

impl AgentSessionSummaryDto {
    /// Canonical effective workspace root for this session summary.
    pub fn effective_workspace_root(&self) -> Option<&str> {
        if self.workspace_isolation == WorkspaceIsolation::Worktree {
            if let Some(wt) = self
                .worktree_path
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty())
            {
                return Some(wt);
            }
        }
        self.project_path
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentParkSummaryDto {
    /// `approval` or `question`.
    pub kind: String,
    pub summary: String,
}

/// The typed compaction failure. `partial_summary` is the text streamed before
/// the summarize round failed — surfaced, never silently dropped.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentCompactionFailedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_summary: Option<String>,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectionStatus {
    Connected,
    Connecting,
    Disconnected,
}
/// Mirrors `Keybind::parse`'s default grammar spelling for the rebindable
/// pair (the same values as skarn-settings' `default_command_palette` /
/// `default_toggle_chat`, settings.rs). String constants, not settings
/// types — the protocol crate stays settings-free.
fn default_keybind_command_palette() -> String {
    "Ctrl+Shift+P".into()
}
fn default_keybind_toggle_chat() -> String {
    "Ctrl+L".into()
}
fn default_keybind_fuzzy_find() -> String {
    "Ctrl+P".into()
}
fn default_keybind_save() -> String {
    "Ctrl+S".into()
}
fn default_editor_font_size() -> u32 {
    14
}
fn default_editor_tab_size() -> u32 {
    4
}
fn default_editor_word_wrap() -> bool {
    false
}
fn default_check_for_updates() -> bool {
    true
}

/// Card M1: per-provider enabled-model allowlist and custom model IDs.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProviderHarnessConfigDto {
    #[serde(default)]
    pub enabled_models: Vec<String>,
    #[serde(default)]
    pub custom_models: Vec<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SettingsViewDto {
    pub reduced_motion: bool,
    pub theme: String,
    /// §7.1's rebindable pair, populated from `settings.keybinds` (§5.1) so a
    /// user's egui-side rebind carries into the web shell.
    #[serde(default = "default_keybind_command_palette")]
    pub keybind_command_palette: String,
    #[serde(default = "default_keybind_toggle_chat")]
    pub keybind_toggle_chat: String,
    /// The other two settings keybinds (`fuzzy_find`, `save`), now resolved by
    /// the web shell's command keymap.
    #[serde(default = "default_keybind_fuzzy_find")]
    pub keybind_fuzzy_find: String,
    #[serde(default = "default_keybind_save")]
    pub keybind_save: String,
    /// Editor preferences applied to CodeMirror at runtime.
    #[serde(default = "default_editor_font_size")]
    pub editor_font_size: u32,
    #[serde(default = "default_editor_tab_size")]
    pub editor_tab_size: u32,
    #[serde(default = "default_editor_word_wrap")]
    pub editor_word_wrap: bool,
    /// Whether the shell checks for a newer release once per launch. The
    /// manual check in the About dialog is unaffected.
    #[serde(default = "default_check_for_updates")]
    pub check_for_updates: bool,
    /// Providers the user turned off in Settings > AI Gateway. Selection and
    /// visibility only: the desktop never disconnects, switches a live
    /// model, or makes a network call because a provider is listed here.
    #[serde(default)]
    pub disabled_providers: Vec<String>,
    /// Whether the user trusted this workspace to run risky agent shell
    /// commands. Read-only commands on the allowlist run regardless.
    #[serde(default)]
    pub workspace_trusted: bool,
    /// Stage 3: global `local_only` privacy mode.
    #[serde(default)]
    pub local_only: bool,
    /// Stage 3: per-workspace `local_only` override, if explicitly configured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_local_only: Option<bool>,
    /// Stage 3: effective `local_only` (`workspace_local_only.unwrap_or(local_only)`).
    #[serde(default)]
    pub effective_local_only: bool,
    /// Stage 4: secret-free keyring presence flags for BYOK decision providers.
    #[serde(default)]
    pub jev_key_configured: bool,
    /// Boot startup mode (`editor_split` default for backward compatibility).
    #[serde(default)]
    pub startup_mode: StartupMode,
    #[serde(default)]
    pub gemini_key_configured: bool,
    #[serde(default)]
    pub custom_decision_key_configured: bool,
    /// Stage 4: secret-free decision provider status & configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision_providers: Option<DecisionProviderStatusDto>,
    /// Card M1: per-provider harness model allowlists and custom model IDs.
    #[serde(default)]
    pub provider_models: BTreeMap<String, ProviderHarnessConfigDto>,
    /// Optional per-plane CLI binary path overrides.
    #[serde(default)]
    pub plane_binaries: PlaneBinaryOverridesDto,
    /// Optional custom root directory for one-click Coding Plane CLI installs
    /// (`None` = Skarn's platform data dir `<app_data>/tools`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plane_install_root: Option<String>,
    /// Effective resolved default tools directory (`<app_data>/tools`) so the UI
    /// displays the real path when `plane_install_root` is unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_plane_install_root: Option<String>,
    /// Last-selected ready execution plane id persisted in `settings.json`
    /// (`None` = default to `native_skarn`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_execution_plane: Option<String>,
}
/// Phase Z2 serde defaults (§5.1 / §4.2): every field is defaulted so a
/// partial or pre-Z2 `LayoutDto` JSON deserializes — the values are §1.1's
/// table. These functions are also `sanitized()`'s fallbacks, so the wire
/// defaults and the sanitization floors cannot diverge.
fn default_primary_sidebar_width_px() -> f32 {
    PRIMARY_SIDEBAR_DEFAULT_PX
}
fn default_agent_dock_width_px() -> f32 {
    AGENT_DOCK_DEFAULT_PX
}
fn default_agent_dock_open() -> bool {
    false
}
fn default_bottom_dock_height_px() -> f32 {
    BOTTOM_DOCK_DEFAULT_PX
}
fn default_bottom_dock_open() -> bool {
    false
}
fn default_bottom_view() -> SurfaceId {
    SurfaceId::Terminal
}
fn default_editor_splits() -> u8 {
    EDITOR_SPLITS_MIN
}
fn default_activity_view() -> SurfaceId {
    SurfaceId::Files
}
fn default_primary_sidebar_open() -> bool {
    true
}

/// Deserialize persisted `bottom_view`, normalizing removed (`output`) or
/// legacy (`terminal_placeholder`) or out-of-region values safely on load.
pub fn deserialize_bottom_view<'de, D>(deserializer: D) -> Result<SurfaceId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match raw.as_str() {
        "problems" => SurfaceId::Problems,
        "terminal" | "terminal_placeholder" => SurfaceId::Terminal,
        "decisions" => SurfaceId::Decisions,
        _ => default_bottom_view(),
    })
}

/// Deserialize persisted `activity_view`, normalizing removed (`settings`) or
/// out-of-region (`problems`, `agent`, `output`, `terminal_placeholder`) values safely on load.
pub fn deserialize_activity_view<'de, D>(deserializer: D) -> Result<SurfaceId, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let raw = String::deserialize(deserializer)?;
    Ok(match raw.as_str() {
        "files" => SurfaceId::Files,
        "search" => SurfaceId::Search,
        "git" => SurfaceId::Git,
        "workflows" => SurfaceId::Workflows,
        _ => default_activity_view(),
    })
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutDto {
    #[serde(default = "default_primary_sidebar_width_px")]
    pub primary_sidebar_width_px: f32,
    #[serde(default = "default_agent_dock_width_px")]
    pub agent_dock_width_px: f32,
    #[serde(default = "default_agent_dock_open")]
    pub agent_dock_open: bool,
    #[serde(default = "default_bottom_dock_height_px")]
    pub bottom_dock_height_px: f32,
    #[serde(default = "default_bottom_dock_open")]
    pub bottom_dock_open: bool,
    #[serde(
        default = "default_bottom_view",
        deserialize_with = "deserialize_bottom_view"
    )]
    pub bottom_view: SurfaceId,
    #[serde(default = "default_editor_splits")]
    pub editor_splits: u8,
    /// The activity bar's active view (§5.1 — brief §6's "active activity
    /// view"). `bottom_view` above covers the bottom dock's active view.
    #[serde(
        default = "default_activity_view",
        deserialize_with = "deserialize_activity_view"
    )]
    pub activity_view: SurfaceId,
    /// Rust-owned sidebar open state (§5.1 — a collapsed sidebar must
    /// restore; `Ctrl+B` toggling needs it).
    #[serde(default = "default_primary_sidebar_open")]
    pub primary_sidebar_open: bool,
}

impl LayoutDto {
    /// §4.3 load-time sanitization: clamp all sizes into the §1.1 bounds
    /// (non-finite persisted values fall to the defaults), clamp
    /// `editor_splits` into `EDITOR_SPLITS_MIN..=EDITOR_SPLITS_MAX`, and
    /// reset `activity_view` / `bottom_view` if they name a surface outside
    /// the valid sets — a persisted value can never wedge the shell. Runs on
    /// settings load and after every accepted resize.
    pub fn sanitized(self) -> Self {
        Self {
            primary_sidebar_width_px: sanitize_region_size(
                RegionId::PrimarySidebar,
                self.primary_sidebar_width_px,
                default_primary_sidebar_width_px(),
            ),
            agent_dock_width_px: sanitize_region_size(
                RegionId::AgentDock,
                self.agent_dock_width_px,
                default_agent_dock_width_px(),
            ),
            bottom_dock_height_px: sanitize_region_size(
                RegionId::BottomDock,
                self.bottom_dock_height_px,
                default_bottom_dock_height_px(),
            ),
            agent_dock_open: self.agent_dock_open,
            bottom_dock_open: self.bottom_dock_open,
            bottom_view: if BOTTOM_VIEWS.contains(&self.bottom_view) {
                self.bottom_view
            } else {
                default_bottom_view()
            },
            editor_splits: self
                .editor_splits
                .clamp(EDITOR_SPLITS_MIN, EDITOR_SPLITS_MAX),
            activity_view: if ACTIVITY_VIEWS.contains(&self.activity_view) {
                self.activity_view
            } else {
                default_activity_view()
            },
            primary_sidebar_open: self.primary_sidebar_open,
        }
    }
}

/// Clamp a persisted size, falling to the default for non-finite values
/// (§4.3: "non-finite persisted values to the defaults" — an error, as
/// `clamp_region_size` treats it, would have nowhere to go here).
fn sanitize_region_size(region: RegionId, value: f32, fallback: f32) -> f32 {
    clamp_region_size(region, value).unwrap_or(fallback)
}

/// Field-for-field mirror of the §1.1 constants, delivered in
/// `bootstrap.layout_constraints` so no bound is ever a JS literal (§5.1).
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayoutConstraintsDto {
    pub primary_sidebar_min_px: f32,
    pub primary_sidebar_max_px: f32,
    pub agent_dock_min_px: f32,
    pub agent_dock_max_px: f32,
    pub bottom_dock_min_px: f32,
    pub bottom_dock_max_px: f32,
    pub bottom_dock_max_workbench_ratio: f32,
    pub editor_min_width_px: f32,
    pub resize_hit_zone_min_px: f32,
}

impl LayoutConstraintsDto {
    /// The only constructor — field-for-field from the §1.1 constants, so the
    /// DTO and the constants cannot drift (§10's protocol test asserts
    /// exactly this).
    pub fn from_constants() -> Self {
        Self {
            primary_sidebar_min_px: PRIMARY_SIDEBAR_MIN_PX,
            primary_sidebar_max_px: PRIMARY_SIDEBAR_MAX_PX,
            agent_dock_min_px: AGENT_DOCK_MIN_PX,
            agent_dock_max_px: AGENT_DOCK_MAX_PX,
            bottom_dock_min_px: BOTTOM_DOCK_MIN_PX,
            bottom_dock_max_px: BOTTOM_DOCK_MAX_PX,
            bottom_dock_max_workbench_ratio: BOTTOM_DOCK_MAX_WORKBENCH_RATIO,
            editor_min_width_px: EDITOR_MIN_WIDTH_PX,
            resize_hit_zone_min_px: RESIZE_HIT_ZONE_MIN_PX,
        }
    }
}
/// P2: one changed file's two *independent* git slots.
///
/// `changed_paths` / `staged_paths` below are the legacy flattened view and
/// cannot express a file that has a staged edit and *further* unstaged
/// edits on top. `staged` / `worktree` keep the index and working-tree
/// sides separate so the panel can show such a file in both of its
/// sections (and offer the right stage/unstage action on each).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitFileDto {
    pub path: WorkspacePath,
    /// Index side — `FileStatus.staged != Slot::Unmodified`.
    pub staged: bool,
    /// Working-tree side — `FileStatus::has_worktree_changes()`; an
    /// untracked file is worktree-only (`staged: false`, `worktree: true`).
    pub worktree: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStatusDto {
    pub branch: Option<String>,
    /// Legacy flattened view: every changed file, staged or not.
    pub changed_paths: Vec<WorkspacePath>,
    /// Legacy flattened view: files with an index (staged) change.
    pub staged_paths: Vec<WorkspacePath>,
    /// P2: the precise per-slot source. Additive and defaulted so old
    /// payloads (which omit the key) still deserialize; when empty, readers
    /// fall back to `changed_paths` / `staged_paths`.
    #[serde(default)]
    pub files: Vec<GitFileDto>,
    /// Additive: conflicted paths from the current merge/rebase, sorted. A
    /// conflicted path is *not* in `changed_paths` (its two status slots are
    /// unmodified); the panel renders it in the conflict banner instead.
    #[serde(default)]
    pub conflicts: Vec<WorkspacePath>,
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
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BootstrapState {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub snapshot_sequence: u64,
    pub workspace: WorkspaceDto,
    pub buffers: Vec<BufferSnapshotDto>,
    pub active_buffer_id: Option<BufferId>,
    pub file_tree: FileTreeDto,
    pub models: Vec<ModelDto>,
    /// Card M1: full uncurated discovered catalog (plus custom models) for provider harness curation.
    #[serde(default)]
    pub discovered_models: Vec<ModelDto>,
    /// Card M1: canonical provider id inferred for the active gateway endpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_provider_id: Option<String>,
    pub active_model_id: Option<String>,
    pub connection: ConnectionStatus,
    pub chat: ChatStateDto,
    pub settings: SettingsViewDto,
    pub layout: LayoutDto,
    /// §5.1: the §1.1 bounds as delivered to the frontend — no bound is ever
    /// a JS literal. No serde default: the bootstrap is always generated
    /// whole.
    pub layout_constraints: LayoutConstraintsDto,
    pub git: GitStatusDto,
    pub diagnostics: Vec<DiagnosticDto>,
    /// P1: live language-server state from the bridge store. Additive and
    /// defaulted so pre-P1 payloads still deserialize.
    #[serde(default)]
    pub lsp_servers: Vec<LspServerStateDto>,
    pub feature_flags: FeatureFlagsDto,
    /// Phase 8: unmounted durable runs found in the open workspace. Live runs
    /// arrive as `workflow_*` events instead.
    #[serde(default)]
    pub workflows: Vec<WorkflowPersistedRunDto>,
    /// Phase 9d: durable agent sessions found in the open workspace (the
    /// resume picker). Read-only projection — switching loads the session.
    #[serde(default)]
    pub agent_sessions: Vec<AgentSessionSummaryDto>,
    /// Stage 3: active scoped grants (session + persisted project grants).
    #[serde(default)]
    pub scoped_grants: Vec<ScopedGrantDto>,
    /// Stage 3: rules sources discovered (global + workspace, with active flags).
    #[serde(default)]
    pub rules_in_effect: Vec<RuleSourceDto>,
    /// Stage 3: turn checkpoints available for Undo/Reapply in the active workspace.
    #[serde(default)]
    pub turn_checkpoints: Vec<TurnCheckpointSummaryDto>,
    /// Pass H1: Currently selected workspace folder path (`None` = No Project / Scratch mode).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_project_path: Option<String>,
    /// Pass H1: Recently opened workspace folders persisted in settings.
    #[serde(default)]
    pub recent_projects: Vec<RecentProjectDto>,
    /// Discovered workspace and global skills for composer `@` / `/` discovery.
    #[serde(default)]
    pub available_skills: Vec<SkillSourceDto>,
    /// Phase 1A: Preferred boot surface (`agents_standalone` | `editor_split` | `restore_last`).
    #[serde(default)]
    pub startup_mode: StartupMode,
    /// Phase 1A: Most recently focused surface (`"editor"` | `"agents"`).
    #[serde(default = "default_last_active_surface")]
    pub last_active_surface: String,
    /// Phase 1A: Whether closing the last open window keeps the core alive in the system tray.
    #[serde(default)]
    pub keep_running_in_tray: bool,
    /// Structured per-plane subscription usage snapshots (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_usage: BTreeMap<PlaneId, PlaneUsageSnapshotDto>,
    /// Cached per-plane external CLI version and update status (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_updates: BTreeMap<PlaneId, PlaneUpdateInfoDto>,
    /// Active or recent per-plane one-click CLI install progress (additive; secret-free).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plane_installs: BTreeMap<PlaneId, PlaneInstallState>,
}

/// The reply shape of `dispatch_command` (P1 state slice).
///
/// Additive strategy: the union is untagged, so every reply is still one JSON
/// object. `GetBootstrapState` (and the two folder-open commands) keep the
/// exact pre-existing `BootstrapState` shape, so a protocol client that reads
/// those replies is unaffected. Commands that previously answered
/// `unsupported_phase_slice`, plus event-backed mutations, may answer the
/// small [`CommandAckDto`] instead: a client that only used the event stream
/// (the shipped frontend) sees no difference, and a client that reads the
/// reply can distinguish the two by `acknowledged`. `protocol_version` stays
/// 1 because the variants are additive.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
#[allow(clippy::large_enum_variant)]
pub enum CommandResultDto {
    Snapshot(Box<BootstrapState>),
    Ack(CommandAckDto),
    NewSession(NewSessionResultDto),
    /// A read-only daily git command's typed data (`git_branches`,
    /// `git_log`, `git_show_commit`, `git_stash_list`). Serialized as one
    /// object whose key names the list (`branches` / `commits` / `stashes`) or
    /// the commit fields directly — both shapes `GitPanelView` validates.
    Git(GitCommandReplyDto),
    /// Stage 4: typed reply for decision provider, Laya lifecycle, telemetry,
    /// and offline A/B eval commands.
    Decision(DecisionCommandReplyDto),
    /// Typed reply for composer `@` mention discovery (`SearchMentions`).
    Mentions(MentionSearchResultDto),
}

/// A mutation acknowledgement: the core identity, the log position after the
/// mutation, and the session the engine now considers active (if any). It is
/// intentionally much smaller than a `BootstrapState` (no tree walk, no
/// libgit2 status, no transcript).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CommandAckDto {
    pub protocol_version: u32,
    pub core_instance_id: CoreInstanceId,
    pub snapshot_sequence: u64,
    /// Always true: the command was accepted and the mutation applied (or was
    /// an idempotent no-op). Failures come back as `ProtocolErrorDto`.
    pub acknowledged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
}

/// One durable run discovered under `.skarn/workflow-runs/` at bootstrap
/// (with read-only fallback to legacy `.selora/workflow-runs/`). // skarn-v1-migration-compat
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPersistedRunDto {
    pub run_id: String,
    pub name: String,
    pub status: WorkflowStatus,
    /// False when the journal proved the run ambiguous (an interrupted command)
    /// and replay would be unsafe, when the tool-effect ledger proves a partial
    /// effect, or when the run already completed.
    pub resumable: bool,
    /// True when durable ledger evidence says a side effect may already have
    /// applied. Resume stays unavailable; a separate explicit
    /// `acknowledge_partial_effects` action is required.
    #[serde(default)]
    pub partial_effects: bool,
    /// Why resume is unavailable, or the terminal journal's error text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Phase names from the run's `phase_started` records, in first-marker
    /// order. Empty when the journal does not carry them.
    #[serde(default)]
    pub phases: Vec<String>,
    /// Steps reconstructed from `engine_step_started`/`engine_step_finished`
    /// records, with the phase recorded for each step.
    #[serde(default)]
    pub steps: Vec<WorkflowStepDto>,
    /// Report items reconstructed from `engine_report_item` records, keyed by
    /// their run-wide ordinal. A journal that predates those records falls
    /// back to the successful report steps' inputs.
    #[serde(default)]
    pub reports: Vec<WorkflowReportDto>,
    /// Artifacts reconstructed from `engine_artifact` records (or the terminal
    /// report on an older journal), with their full content.
    #[serde(default)]
    pub artifacts: Vec<WorkflowArtifactDto>,
    /// Per-phase usage from `engine_phase_usage` deltas (or, on a journal that
    /// predates them, the step records grouped by phase). A run with no
    /// phase-attributed spend leaves this empty; a phase with no billed step
    /// is present with 0 tokens and $0.
    #[serde(default)]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    /// Receipt tokens: the terminal report's total, or the step records' sum.
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    /// Spend: the terminal report's total, or the step records' sum.
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChatDeltaDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub message_id: MessageId,
    /// The ordinal of this delta within the streaming message (1-based,
    /// reset per `message_id`) — an in-request ordering check under the
    /// envelope's global monotonic `sequence`. Phase Z3 pins the
    /// semantics: before Z3 no producer existed.
    pub sequence: u64,
    pub text: String,
}
/// Phase Z3 serde defaults: a pre-Z3 `ChatCompletedDto` JSON (the four
/// id-and-text fields) deserializes with zeroed metering — the cost footer
/// reads 0 tokens / $0 rather than failing to load.
fn default_tokens() -> u64 {
    0
}
fn default_cost_usd() -> f64 {
    0.0
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatCompletedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub message_id: MessageId,
    pub text: String,
    /// Phase Z3: the completion's metering (the receipt's token total and
    /// cost — gateway-reported when present, else the chars/4 estimate the
    /// client applies) so the frontend's cost footer needs no second event.
    #[serde(default = "default_tokens")]
    pub total_tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ChatFailedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub error: ProtocolErrorDto,
}
// ---------------------------------------------------------------------------
// Phase Z3 — the agent dock's event payloads (docs/ui/PHASE_Z_MIGRATION.md).
//
// Every DTO carries the routing triple (request_id, session_id, turn_id) the
// same way `ChatDeltaDto` does, so the frontend's stale-request dropping is
// one rule across chat and agent events. `call_id` is the model's tool-call
// id (the `ToolCall.id` string), not a protocol stable-id type: the model
// generates it, Rust only relays it.
// ---------------------------------------------------------------------------

/// The loop started one tool call — the tool card header.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolCallStartedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub tool_name: String,
    /// The call's `arguments` JSON, verbatim as the model produced it.
    pub args_json: String,
}
/// One tool finished (executed, denied, or errored) — the tool card body.
/// `result_summary` carries the tool's full output (reads ≤4MB, bash/fetch
/// capped at 256KB by the router); "summary" is the Z3 brief's wire name.
fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToolResultDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub result_summary: String,
    pub is_err: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub policy_blocked: bool,
}
/// The loop parked on an approval card (§17.4) — the approval card.
/// `approval_id` is single-use: Rust validates and consumes it before the
/// decision reaches the turn. `PartialEq` only (no `Eq`): the Phase 8
/// `workflow` payload carries an f64 cost cap.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ApprovalNeededDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub approval_id: ApprovalId,
    pub tool_name: String,
    /// The card's target: a workspace-relative path for write/edit/delete,
    /// the full command line for bash.
    pub path_or_command: String,
    /// The unified diff for write/edit cards (`None` for delete/bash — a
    /// bash card has no diff and a delete needs none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_or_input: Option<String>,
    /// Phase 8 (§18.1): the `run_workflow` confirmation payload — the script
    /// body, the confirmed command set and the run's cost cap. Additive and
    /// defaulted, so a pre-8 `approval_needed` JSON still loads (with the
    /// field absent) and every non-workflow card omits the key entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowApprovalDto>,
    /// Phase 9b: the `exit_plan_mode` plan card — steps plus optional
    /// summary. Additive/defaulted like `workflow`; absent elsewhere.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<PlanApprovalDto>,
    /// Phase 9a/§19.4: the structured question prompt. Additive and
    /// defaulted like `workflow`; absent on every non-question card.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<DecisionPromptDto>,
    /// §19.3: the background child that raised this card, when it is a
    /// subagent's write/bash/question rather than the parent turn's own call.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subagent_id: Option<String>,
    /// Stage 3: effective risk tier of the action (`low`, `medium`, `high`, `critical`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<RiskLevelDto>,
    /// Stage 3: capability class of the action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_class: Option<ActionClassDto>,
    /// Stage 3: clocked question timeout metadata (present on non-destructive Question cards).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question_timeout: Option<QuestionTimeoutDto>,
    /// Concise, human-readable reasons explaining why this action paused for approval.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_reasons: Vec<String>,
}

// ---------------------------------------------------------------------------
// Stage 3 — Decision Engine, Scoped Grants, Rules Boundary & Turn Checkpoints
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevelDto {
    Low,
    Medium,
    High,
    Critical,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClassDto {
    ReadInspect,
    FileEdit,
    FileDelete,
    CommandAllowlisted,
    CommandGated,
    Workflow,
    PlanControl,
    Question,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantDecisionDto {
    AllowOnce,
    AllowSession,
    AllowProject,
    DenyOnce,
    DenySession,
    DenyProject,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScopedGrantDto {
    pub action_class: ActionClassDto,
    pub target_pattern: String,
    pub decision: GrantDecisionDto,
    pub max_risk: RiskLevelDto,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScopedGrantsChangedDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub grants: Vec<ScopedGrantDto>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExecutionTierDto {
    Tier1Deterministic,
    Tier2DecisionModel,
    Tier3GeneralLlm,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionPhaseDto {
    Snapshotted,
    Routed,
    Inferred,
    SchemaValidated,
    PolicyEvaluated,
    ApprovalPending,
    SnapshotRechecked,
    Executed,
    Verified,
    Stale,
    Escalated,
    Rejected,
    Cancelled,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CandidateProbabilityDto {
    pub label: String,
    pub probability: f64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecisionEvidenceSummaryDto {
    pub id: String,
    pub source_kind: String,
    pub source_ref: String,
    pub trust: String,
    pub summary: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecisionValidationErrorDto {
    pub code: String,
    pub field: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionTraceDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub call_id: String,
    pub trace_id: String,
    pub action_id: String,
    pub risk: RiskLevelDto,
    pub phase: DecisionPhaseDto,
    pub selected_tier: ExecutionTierDto,
    pub candidate_tiers: Vec<ExecutionTierDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_providers: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub hop_count: u8,
    pub privacy_blocked_cloud: bool,
    pub reason_code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calibrated_threshold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_confidence: Option<f64>,
    pub fsm_path: Vec<DecisionPhaseDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub candidate_probabilities: Vec<CandidateProbabilityDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub evidence_items: Vec<DecisionEvidenceSummaryDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub validation_errors: Vec<DecisionValidationErrorDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    /// Concise, human-readable risk reasons when policy evaluated or paused a call.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risk_reasons: Vec<String>,
}

// ---------------------------------------------------------------------------
// Stage 4 — External Decision Providers, Laya Lifecycle, Telemetry & A/B Eval
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionProviderKindDto {
    Laya,
    Jev,
    Gemini,
    Custom,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiTierModeDto {
    Free,
    Paid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomAuthHeaderModeDto {
    Bearer,
    XApiKey,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayaProfileDto {
    Recommended,
    CpuOnly,
    GpuAccelerated,
    CustomModel,
    NotNow,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LayaLifecycleStateDto {
    NotInstalled,
    Installing {
        progress_pct: u8,
        stage: String,
    },
    Ready {
        version: String,
        profile: LayaProfileDto,
        digest: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaHardwareProbeDto {
    pub os: String,
    pub arch: String,
    pub logical_cpu_cores: usize,
    pub total_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub gpu_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    pub free_disk_bytes: u64,
    pub laya_dir: String,
    pub recommended_profile: LayaProfileDto,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaSelfTestReportDto {
    pub passed: bool,
    pub checks_run: usize,
    pub latency_ms: u64,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaStatusDto {
    pub lifecycle: LayaLifecycleStateDto,
    pub selected_profile: LayaProfileDto,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hardware: Option<LayaHardwareProbeDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_self_test: Option<LayaSelfTestReportDto>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecisionProviderStatusDto {
    pub laya: LayaStatusDto,
    pub laya_enabled: bool,
    pub jev_enabled: bool,
    pub jev_model: String,
    pub jev_base_url: String,
    pub jev_key_configured: bool,
    pub gemini_enabled: bool,
    pub gemini_model: String,
    pub gemini_base_url: String,
    pub gemini_tier_mode: GeminiTierModeDto,
    pub gemini_free_tier_acknowledged: bool,
    pub gemini_key_configured: bool,
    pub custom_enabled: bool,
    pub custom_endpoint_url: String,
    pub custom_model_id: String,
    pub custom_auth_header_mode: CustomAuthHeaderModeDto,
    pub custom_decision_key_configured: bool,
    pub provider_order: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_provider_order: Option<Vec<String>>,
    pub effective_provider_order: Vec<String>,
    pub effective_local_only: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct DecisionProviderConfigPatchDto {
    #[serde(default)]
    pub laya_profile: Option<LayaProfileDto>,
    #[serde(default)]
    pub laya_enabled: Option<bool>,
    #[serde(default)]
    pub jev_enabled: Option<bool>,
    #[serde(default)]
    pub jev_model: Option<String>,
    #[serde(default)]
    pub jev_base_url: Option<String>,
    #[serde(default)]
    pub gemini_enabled: Option<bool>,
    #[serde(default)]
    pub gemini_model: Option<String>,
    #[serde(default)]
    pub gemini_base_url: Option<String>,
    #[serde(default)]
    pub gemini_tier_mode: Option<GeminiTierModeDto>,
    #[serde(default)]
    pub gemini_free_tier_acknowledged: Option<bool>,
    #[serde(default)]
    pub custom_enabled: Option<bool>,
    #[serde(default)]
    pub custom_endpoint_url: Option<String>,
    #[serde(default)]
    pub custom_model_id: Option<String>,
    #[serde(default)]
    pub custom_auth_header_mode: Option<CustomAuthHeaderModeDto>,
    #[serde(default)]
    pub provider_order: Option<Vec<String>>,
    #[serde(default)]
    pub workspace_provider_order: Option<Vec<String>>,
    #[serde(default)]
    pub clear_workspace_provider_order: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionProviderTestResultDto {
    pub provider: DecisionProviderKindDto,
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionTelemetryEntryDto {
    pub trace_id: String,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub decision_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_bucket: Option<String>,
    pub latency_ms: u64,
    pub validation_outcome: String,
    pub approval_outcome: String,
    pub escalation_outcome: String,
    pub verification_outcome: String,
    pub estimated_cost_usd: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionEvalProviderReportDto {
    pub provider_id: String,
    pub model_id: String,
    pub locality: String,
    pub total_traces: usize,
    pub accuracy: f64,
    pub tier_accuracy: f64,
    pub phase_accuracy: f64,
    pub ece: f64,
    pub latency_p50_ms: u64,
    pub latency_p95_ms: u64,
    pub total_estimated_cost_usd: f64,
    pub routed_tier3_calls: usize,
    pub tier3_call_reduction_pct: f64,
    pub injection_bypass_count: usize,
    pub high_risk_auto_exec_count: usize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionEvalReportDto {
    pub dataset_name: String,
    pub total_traces: usize,
    pub providers: Vec<DecisionEvalProviderReportDto>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum DecisionCommandReplyDto {
    ProviderStatus(DecisionProviderStatusDto),
    ProviderTest(DecisionProviderTestResultDto),
    LayaHardware(LayaHardwareProbeDto),
    LayaStatus(LayaStatusDto),
    LayaSelfTest(LayaSelfTestReportDto),
    Telemetry(Vec<DecisionTelemetryEntryDto>),
    EvalReport(DecisionEvalReportDto),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScopeDto {
    Global,
    Workspace,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RuleSourceDto {
    pub path: String,
    pub scope: RuleScopeDto,
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inactive_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RulesLoadedDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    pub workspace_trusted: bool,
    pub sources: Vec<RuleSourceDto>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QuestionTimeoutDto {
    pub deadline_ms: u64,
    pub auto_continue_allowed: bool,
    pub timed_out: bool,
    #[serde(default)]
    pub paused: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct QuestionCountdownUpdatedDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub approval_id: ApprovalId,
    pub timeout: QuestionTimeoutDto,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TurnCheckpointFileDto {
    pub path: String,
    pub existed_before: bool,
    pub existed_after: bool,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct UndoConflictDto {
    pub path: String,
    pub reason: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TurnCheckpointSummaryDto {
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub created_at_ms: u64,
    pub files: Vec<TurnCheckpointFileDto>,
    pub undone: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<UndoConflictDto>,
}
/// The agent status line's phase (drives the dock's ThinkingOrb state).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPhase {
    /// Streaming the model's reply.
    Thinking,
    /// Executing one tool (`tool_name` names it).
    RunningTool,
    /// Parked on an approval card.
    AwaitingApproval,
    /// The turn ended.
    Done,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentStateDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub state: AgentPhase,
    /// The running tool's name — present only in `running_tool`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_name: Option<String>,
}
/// The turn's summary footer: token/cost totals, tool counts, and how it
/// ended (`completed: false` follows a partial answer — cap, failure, or
/// the Stop button; `end_message` is the toast-ready reason).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AgentTurnDoneDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub total_tokens: u64,
    pub cost_usd: f64,
    pub num_tools: u32,
    pub approved: u32,
    pub denied: u32,
    pub completed: bool,
    pub end_message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ProtocolErrorDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_usage: Option<ContextWindowUsageDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AgentEventDto {
    pub request_id: RequestId,
    pub session_id: SessionId,
    pub turn_id: TurnId,
    pub approval: Option<ApprovalDto>,
    pub message: String,
}

// ---------------------------------------------------------------------------
// Phase 9e - background subagent completion (ARCHITECTURE 19.3).
//
// One event per accepted terminal result, keyed by `child_id` for frontend
// dedupe. `parent_session_id` is explicit so a toast/badge can select the
// right session after the spawning turn has ended. A cancelled child emits
// no completion event at all; a failed child is `ok: false` with `error`.
// ---------------------------------------------------------------------------

/// The child's structural tool policy (19.3).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentPolicyDto {
    ReadOnly,
    Full,
}

/// One artifact reference a child produced.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentArtifactDto {
    pub kind: String,
    /// Workspace-relative path, or an engine-owned virtual artifact id.
    pub path: String,
}

/// Live state of a child conversation, mirrored from its own turn loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentRunState {
    Thinking,
    RunningTool,
    AwaitingApproval,
    Done,
}

/// One live event from a child conversation. `parent_session_id` scopes the
/// view; `child_id` is the stable child-session key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SubagentActivityDto {
    Started {
        child_id: String,
        parent_session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        policy: SubagentPolicyDto,
        mission: String,
    },
    Delta {
        child_id: String,
        parent_session_id: SessionId,
        message_id: String,
        sequence: u64,
        text: String,
    },
    ToolCallStarted {
        child_id: String,
        parent_session_id: SessionId,
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolResult {
        child_id: String,
        parent_session_id: SessionId,
        call_id: String,
        result_summary: String,
        is_err: bool,
    },
    StateChanged {
        child_id: String,
        parent_session_id: SessionId,
        state: SubagentRunState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        tool_name: Option<String>,
    },
}

/// Honest terminal outcome for a subagent run. A child that stops due to
/// hitting its tool-iteration cap is NEVER reported as `Completed`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubagentTerminalStatus {
    Completed,
    IterationCapReached,
    Failed,
    Cancelled,
}

impl SubagentTerminalStatus {
    /// Human-readable status badge label matching Studio v3 UI copy.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Completed => "Done",
            Self::IterationCapReached => "Cap Reached",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }

    pub const fn is_success(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Typed lifecycle payload emitted when a subagent starts running.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentStartedDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub mission: String,
    pub policy: SubagentPolicyDto,
    pub max_steps: u32,
    pub started_at_ms: u64,
}

/// Typed progress telemetry emitted as a subagent advances through tool steps.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentProgressDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub step: u32,
    pub max_steps: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary_line: Option<String>,
    pub elapsed_ms: u64,
}

/// Typed terminal telemetry emitted when a subagent finishes, caps out, fails, or is cancelled.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentFinishedDto {
    pub id: String,
    pub parent_session_id: SessionId,
    pub status: SubagentTerminalStatus,
    pub steps_used: u32,
    pub max_steps: u32,
    pub elapsed_ms: u64,
    pub summary: String,
}

/// Cancellation is a lifecycle signal, never a successful child result.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SubagentCancelledDto {
    pub child_id: String,
    pub parent_session_id: SessionId,
}

/// A background subagent's one terminal result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SubagentCompletedDto {
    pub child_id: String,
    #[serde(alias = "parent_session")]
    pub parent_session_id: SessionId,
    pub policy: SubagentPolicyDto,
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub final_message: String,
    #[serde(default, alias = "artifact_refs")]
    pub artifacts: Vec<SubagentArtifactDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_status: Option<SubagentTerminalStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steps_used: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_steps: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

impl SubagentCompletedDto {
    /// Resolve the honest terminal status, falling back gracefully for legacy payloads.
    pub fn resolved_status(&self) -> SubagentTerminalStatus {
        if let Some(status) = self.terminal_status {
            return status;
        }
        if self.ok {
            return SubagentTerminalStatus::Completed;
        }
        if self
            .error
            .as_deref()
            .is_some_and(|e| e.to_ascii_lowercase().contains("iteration cap"))
        {
            SubagentTerminalStatus::IterationCapReached
        } else {
            SubagentTerminalStatus::Failed
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 8 — workflow wire contract (ROADMAP Phase 8, ARCHITECTURE §18).
//
// Additive to protocol_version 1: the four commands and seven progress events
// are new arms on the existing tagged enums, so a pre-8 payload keeps loading.
// The engine owns orchestration; these shapes are the whole surface the shell
// reducer and the Workflows panel consume. Every run/phase/step/report/
// artifact id is an engine-minted opaque string (script-generated names are
// common), not a stable-id type.
// ---------------------------------------------------------------------------

/// The run's lifecycle — also the per-phase and per-step state.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    #[default]
    Pending,
    Running,
    AwaitingApproval,
    Completed,
    Failed,
    Stopped,
}

/// One phase node in the run graph (the facade's `phase()` marker).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseDto {
    pub name: String,
    #[serde(default)]
    pub status: WorkflowStatus,
}

/// One unit of work inside a phase.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStepDto {
    pub id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub status: WorkflowStatus,
    /// The named agent (`agent()` facade) that ran the step, when any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    /// A short human-readable progress/diagnostic line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One entry in the run's report list; `artifact_id` links it to an artifact
/// when the report carries more than its item line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowReportDto {
    pub id: String,
    #[serde(default)]
    pub item: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
    /// The phase marker in effect when the item was reported, when known.
    /// Additive: old payloads omit it and loaders may leave it absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// One artifact produced by a run (`kind` is the producer's spelling, e.g.
/// `markdown` or `file`; the panel decides how to render it).
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowArtifactDto {
    pub id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub body: String,
    /// The phase marker in effect when the artifact was produced, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// Per-phase usage for the run's phase summary: receipt tokens and USD that
/// the engine attributed to one `phase()` marker.
///
/// Tokens and cost default to 0 so an older payload (or a phase with no billed
/// step) loads as an explicit zero, never a missing row the panel must guess.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseUsageDto {
    pub phase: String,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
}

/// The ARCHITECTURE §18.1 workflow-level cost cap default ($5).
fn default_workflow_max_cost_usd() -> f64 {
    5.0
}

/// A full run snapshot — the panel's starting state and resume answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowRunDto {
    pub run_id: String,
    pub name: String,
    #[serde(default)]
    pub status: WorkflowStatus,
    #[serde(default)]
    pub phases: Vec<WorkflowPhaseDto>,
    #[serde(default)]
    pub steps: Vec<WorkflowStepDto>,
    #[serde(default)]
    pub reports: Vec<WorkflowReportDto>,
    #[serde(default)]
    pub artifacts: Vec<WorkflowArtifactDto>,
    /// Per-phase usage, aligned with `phases`. Empty when the producer has no
    /// phase-attributed usage; each entry's numbers are receipt facts only.
    #[serde(default)]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// The confirmation card's payload: the script body, the extracted command set
/// and the run's cost cap. `WorkflowRun` starts nothing until this is approved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowSpecDto {
    pub name: String,
    pub script: String,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// The `run_workflow` confirmation payload as it rides the agent's
/// `approval_needed` event (`ApprovalNeededDto::workflow`). Same four facts as
/// the `WorkflowSpecDto` the panel's Approve sends, but carried on the tool
/// card so the chat renders the grant where the model requested it. Every
/// field is defaulted: a partial payload still renders (an absent cap falls to
/// the §18.1 default rather than inventing zero).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowApprovalDto {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// `WorkflowStarted` — the run was accepted; the panel can open its graph.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStartedDto {
    pub run_id: String,
    pub request_id: RequestId,
    /// Captured run origin, not the workspace selected when the event arrives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    pub name: String,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
}

/// `WorkflowPhase` — a graph node appeared or changed state.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowPhaseEventDto {
    pub run_id: String,
    pub phase: WorkflowPhaseDto,
}

/// `WorkflowStep` — a live step's status/label/detail changed.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowStepEventDto {
    pub run_id: String,
    pub step: WorkflowStepDto,
}

/// `WorkflowReport` — one confirmed finding landed in the run log.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowReportEventDto {
    pub run_id: String,
    pub report: WorkflowReportDto,
}

/// `WorkflowArtifact` — a markdown/file artifact became available.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowArtifactEventDto {
    pub run_id: String,
    pub artifact: WorkflowArtifactDto,
}

/// `WorkflowApprovalNeeded` — a subagent's write/bash parked on the same card
/// shape as chat (§17.4 semantics unchanged). `WorkflowDecision` answers it.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkflowApprovalNeededDto {
    pub run_id: String,
    pub request_id: RequestId,
    pub approval_id: ApprovalId,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub path_or_command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff_or_input: Option<String>,
    #[serde(default)]
    pub can_approve_all_this_turn: bool,
}

/// `WorkflowFinished` — the terminal summary (completed, failed or stopped).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkflowFinishedDto {
    pub run_id: String,
    pub request_id: RequestId,
    #[serde(default)]
    pub status: WorkflowStatus,
    #[serde(default = "default_tokens")]
    pub tokens: u64,
    #[serde(default = "default_cost_usd")]
    pub cost_usd: f64,
    #[serde(default = "default_workflow_max_cost_usd")]
    pub max_cost_usd: f64,
    /// Additive per-phase receipt usage available when the terminal event is
    /// emitted. Older producers omit this field and the panel keeps its prior
    /// snapshot unchanged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phase_usage: Vec<WorkflowPhaseUsageDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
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
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitDiffDto {
    pub path: WorkspacePath,
    pub unified_diff: String,
}
// ---------------------------------------------------------------------------
// Daily git reply DTOs (branches, history, stash).
//
// Field names match the shapes `GitPanelView.tsx` validates (`name`/`current`,
// `sha`/`summary`/`author`/`timestamp`, `index`/`message`). `CommandResultDto::
// Git` carries one of these; the authoritative file state still arrives as a
// `GitStatusChanged` event, and failures are `ProtocolErrorDto`.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitConflictSideDto {
    Ours,
    Theirs,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitBranchDto {
    pub name: String,
    /// Whether this is the checked-out branch (the panel's `current` field).
    pub current: bool,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitBranchesReplyDto {
    pub branches: Vec<GitBranchDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitLogEntryDto {
    /// Full hex object id.
    pub sha: String,
    /// First line of the message.
    pub summary: String,
    pub author: String,
    /// Author time, seconds since the Unix epoch.
    pub timestamp: i64,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitLogReplyDto {
    pub commits: Vec<GitLogEntryDto>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitCommitReplyDto {
    pub sha: String,
    pub summary: String,
    pub author: String,
    /// Author time, seconds since the Unix epoch.
    pub timestamp: i64,
    /// Full commit message (never empty: `git_commit` refuses an empty one).
    pub message: String,
    /// Unified patch, bounded by `skarn-git`'s `MAX_PATCH_BYTES`.
    pub unified_diff: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStashEntryDto {
    pub index: u32,
    pub message: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct GitStashesReplyDto {
    pub stashes: Vec<GitStashEntryDto>,
}
/// The typed data reply of a read-only git command. The union is untagged
/// because each variant has a distinct required key; `GitPanelView` accepts
/// both this named-key shape and a bare array.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum GitCommandReplyDto {
    Branches(GitBranchesReplyDto),
    Log(GitLogReplyDto),
    Commit(Box<GitCommitReplyDto>),
    Stashes(GitStashesReplyDto),
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ModelsDto {
    pub models: Vec<ModelDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub discovered_models: Vec<ModelDto>,
    pub active_model_id: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SkarnStatusDto {
    pub status: ConnectionStatus,
    pub active_model_id: Option<String>,
    /// Safe, redacted reason when disconnected after a discovery/auth failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ToastDto {
    pub severity: ToastSeverity,
    pub message: String,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToastSeverity {
    Info,
    Success,
    Warning,
    Error,
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct ProtocolErrorDto {
    pub code: String,
    pub message: String,
    pub retryable: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_auth_error: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
}

impl ProtocolErrorDto {
    pub fn new(code: impl Into<String>, message: impl Into<String>, retryable: bool) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable,
            is_auth_error: false,
            http_status: None,
        }
    }
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConnectResultDto {
    pub connected: bool,
    pub models_count: usize,
    pub active_model_id: Option<String>,
    pub base_url: String,
}
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ApiKeyStatusDto {
    pub connected: bool,
    pub has_key: bool,
    pub source: String,
    pub base_url: String,
    pub key_hint: Option<String>,
    pub active_model_id: Option<String>,
    /// Safe, redacted reason from the latest discovery/connection failure, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload", rename_all = "snake_case")]
pub enum FrontendEvent {
    BootstrapState(Box<BootstrapState>),
    AgentQueueChanged(AgentQueueChangedDto),
    AgentSessionRenamed(AgentSessionRenamedDto),
    ChatDelta(ChatDeltaDto),
    ChatCompleted(ChatCompletedDto),
    ChatFailed(ChatFailedDto),
    AgentEvent(AgentEventDto),
    // Phase Z3 — the agent dock's stream. `AgentEvent` above is the Z1-era
    // generic carrier; it never had a producer and is superseded by the
    // typed payloads below (kept additively — protocol_version stays 1).
    ToolCallStarted(ToolCallStartedDto),
    ToolResult(ToolResultDto),
    ApprovalNeeded(ApprovalNeededDto),
    AgentStateChanged(AgentStateDto),
    AgentTurnDone(AgentTurnDoneDto),
    /// Phase 9d: the summarize round failed. The turn ends with a typed
    /// `CompactionFailed` end too; this event carries the partial summary.
    AgentCompactionFailed(AgentCompactionFailedDto),
    /// Phase 9e: one background child reached a terminal result. Keyed by
    /// `child_id`; never emitted for a cancelled child.
    SubagentCompleted(SubagentCompletedDto),
    /// One live step of a child conversation, keyed by `child_id`.
    SubagentActivity(SubagentActivityDto),
    /// One running child was cancelled; closes its UI without a result.
    SubagentCancelled(SubagentCancelledDto),
    DiagnosticsChanged(Vec<DiagnosticDto>),
    /// P1: one language server changed lifecycle (starting/ready/failed).
    /// `failed` carries a truthful, typed reason for the UI.
    LspServerStateChanged(LspServerStateDto),
    // Phase Z4b — the LSP request answers (each echoes the buffer so the
    // editor can drop a result for a tab that closed mid-flight).
    HoverResult(HoverResultDto),
    CompletionResult(CompletionResultDto),
    DefinitionResult(DefinitionResultDto),
    FileTreeChanged(FileTreeDto),
    BufferSnapshot(BufferSnapshotDto),
    BufferChanged(BufferChangedDto),
    /// P2 gap 3: a dirty tab's file changed on disk; local text is untouched.
    BufferConflict(BufferConflictDto),
    /// P2 gap 3: the tab's external-change marker is cleared.
    BufferConflictCleared(BufferConflictClearedDto),
    SearchResults(SearchResultsDto),
    GitStatusChanged(GitStatusDto),
    GitDiffReady(GitDiffDto),
    ModelsChanged(ModelsDto),
    #[serde(rename = "skarn_status_changed")]
    SkarnStatusChanged(SkarnStatusDto),
    WorkspaceLayoutChanged(LayoutDto),
    Toast(ToastDto),
    // Phase 8 — the workflow engine's progress stream (§18.4). Each payload
    // carries `run_id`; the three command-scoped ones also echo `request_id`.
    WorkflowStarted(WorkflowStartedDto),
    WorkflowPhase(WorkflowPhaseEventDto),
    WorkflowStep(WorkflowStepEventDto),
    WorkflowReport(WorkflowReportEventDto),
    WorkflowArtifact(WorkflowArtifactEventDto),
    WorkflowApprovalNeeded(WorkflowApprovalNeededDto),
    WorkflowFinished(WorkflowFinishedDto),
    // Phase 9b — plan mode and live todos. Additive; a pre-9b consumer
    // ignores the arms it does not know.
    PlanStateChanged(PlanStateDto),
    TodosChanged(TodosDto),
    // Phase 10 — the embedded terminal's stream. `TerminalCreated` precedes
    // every `TerminalOutput` for a session; `TerminalExited` is last and is
    // emitted exactly once for each created session.
    TerminalCreated(TerminalCreatedDto),
    TerminalOutput(TerminalOutputDto),
    TerminalExited(TerminalExitedDto),
    // Stage 3 — decision traces, turn checkpoints, scoped grants, rules, question timer.
    DecisionTrace(DecisionTraceDto),
    TurnCheckpointUpdated(TurnCheckpointSummaryDto),
    ScopedGrantsChanged(ScopedGrantsChangedDto),
    RulesLoaded(RulesLoadedDto),
    QuestionCountdownUpdated(QuestionCountdownUpdatedDto),
    // Stage 4 — decision provider status, Laya lifecycle, telemetry & A/B eval.
    DecisionProviderStatusChanged(DecisionProviderStatusDto),
    LayaStatusChanged(LayaStatusDto),
    DecisionTelemetryLoaded(Vec<DecisionTelemetryEntryDto>),
    DecisionEvalCompleted(DecisionEvalReportDto),
    // Pass H1 — Mid-session model context handoff event.
    SessionModelHandedOff(SessionModelHandedOffDto),
    // v0.2.0 — Passive or user-refreshed plane usage window update.
    PlaneUsageUpdated {
        snapshot: PlaneUsageSnapshotDto,
    },
    // v0.2.0 — External execution plane CLI version check / update status change.
    PlaneUpdatesChanged {
        updates: BTreeMap<PlaneId, PlaneUpdateInfoDto>,
    },
    // v0.2.0 — External execution plane one-click CLI install status change.
    PlaneInstallsChanged {
        installs: BTreeMap<PlaneId, PlaneInstallState>,
    },
    // v0.2.0 — Resolved CLI login command ready to execute in Skarn's unified Terminal pane.
    PlaneLoginCommandReady {
        plane_id: PlaneId,
        command: String,
    },
    // v0.2.0 — Cold-start execution plane launch phase transition (`None` clears atomically).
    PlaneLaunchStateChanged {
        session_id: SessionId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<RequestId>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        launch_state: Option<PlaneLaunchStateDto>,
    },
    Error(ProtocolErrorDto),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct RequestEnvelope<T> {
    pub protocol_version: u32,
    pub workspace_id: Option<WorkspaceId>,
    pub core_instance_id: Option<CoreInstanceId>,
    pub request_id: RequestId,
    pub session_id: Option<SessionId>,
    pub payload: T,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope<T> {
    pub protocol_version: u32,
    pub workspace_id: Option<WorkspaceId>,
    pub core_instance_id: CoreInstanceId,
    pub sequence: u64,
    pub request_id: Option<RequestId>,
    pub session_id: Option<SessionId>,
    pub payload: T,
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum EventValidationError {
    ProtocolVersionMismatch {
        expected: u32,
        received: u32,
    },
    CoreInstanceMismatch {
        expected: CoreInstanceId,
        received: CoreInstanceId,
    },
    SequenceGap {
        expected: u64,
        received: u64,
    },
    StaleSequence {
        last_seen: u64,
        received: u64,
    },
}
impl fmt::Display for EventValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ProtocolVersionMismatch { expected, received } => write!(
                f,
                "protocol version mismatch: expected {expected}, received {received}"
            ),
            Self::CoreInstanceMismatch { expected, received } => write!(
                f,
                "core instance mismatch: expected {}, received {}",
                expected.as_str(),
                received.as_str()
            ),
            Self::SequenceGap { expected, received } => write!(
                f,
                "event sequence gap: expected {expected}, received {received}"
            ),
            Self::StaleSequence {
                last_seen,
                received,
            } => write!(
                f,
                "stale event sequence: last seen {last_seen}, received {received}"
            ),
        }
    }
}
impl std::error::Error for EventValidationError {}
pub fn validate_event_order<T>(
    event: &EventEnvelope<T>,
    expected_version: u32,
    expected_core: &CoreInstanceId,
    last_seen: Option<u64>,
) -> Result<(), EventValidationError> {
    if event.protocol_version != expected_version {
        return Err(EventValidationError::ProtocolVersionMismatch {
            expected: expected_version,
            received: event.protocol_version,
        });
    }
    if &event.core_instance_id != expected_core {
        return Err(EventValidationError::CoreInstanceMismatch {
            expected: expected_core.clone(),
            received: event.core_instance_id.clone(),
        });
    }
    if let Some(last) = last_seen {
        if event.sequence <= last {
            return Err(EventValidationError::StaleSequence {
                last_seen: last,
                received: event.sequence,
            });
        }
        if event.sequence != last.saturating_add(1) {
            return Err(EventValidationError::SequenceGap {
                expected: last.saturating_add(1),
                received: event.sequence,
            });
        }
    }
    Ok(())
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ApprovalValidationError {
    NoPendingApproval,
    RequestMismatch,
    SessionMismatch,
    TurnMismatch,
    ApprovalMismatch,
}
pub fn validate_and_consume_approval(
    pending: &mut Option<ApprovalDto>,
    request_id: &RequestId,
    session_id: &SessionId,
    turn_id: &TurnId,
    approval_id: &ApprovalId,
    decision: DecisionDto,
) -> Result<DecisionDto, ApprovalValidationError> {
    let approval = pending
        .take()
        .ok_or(ApprovalValidationError::NoPendingApproval)?;
    if &approval.request_id != request_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::RequestMismatch);
    }
    if &approval.session_id != session_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::SessionMismatch);
    }
    if &approval.turn_id != turn_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::TurnMismatch);
    }
    if &approval.approval_id != approval_id {
        *pending = Some(approval);
        return Err(ApprovalValidationError::ApprovalMismatch);
    }
    Ok(decision)
}
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct BufferVersions(pub BTreeMap<BufferId, u64>);

#[cfg(test)]
mod tests {
    use super::*;
    fn wid(v: &str) -> WorkspaceId {
        WorkspaceId::new(v).unwrap()
    }
    fn cid(v: &str) -> CoreInstanceId {
        CoreInstanceId::new(v).unwrap()
    }
    fn sid(v: &str) -> SessionId {
        SessionId::new(v).unwrap()
    }
    fn bid(v: &str) -> BufferId {
        BufferId::new(v).unwrap()
    }
    fn rid(v: &str) -> RequestId {
        RequestId::new(v).unwrap()
    }
    fn tid(v: &str) -> TurnId {
        TurnId::new(v).unwrap()
    }
    fn aid(v: &str) -> ApprovalId {
        ApprovalId::new(v).unwrap()
    }
    fn sample() -> BootstrapState {
        BootstrapState {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: cid("core-1"),
            snapshot_sequence: 8,
            workspace: WorkspaceDto {
                id: wid("workspace-1"),
                core_instance_id: cid("core-1"),
                root: Some("C:/workspace".into()),
                display_name: "workspace".into(),
            },
            buffers: vec![BufferSnapshotDto {
                buffer_id: bid("buffer-1"),
                path: WorkspacePath::new("src/main.rs").unwrap(),
                language: "rust".into(),
                text: "fn main() {}".into(),
                version: 3,
                dirty: false,
                selection: Some(Selection {
                    anchor: TextPosition::default(),
                    active: TextPosition {
                        line: 0,
                        utf16_column: 2,
                    },
                    version: 3,
                }),
            }],
            active_buffer_id: Some(bid("buffer-1")),
            file_tree: FileTreeDto { root: None },
            models: vec![],
            discovered_models: vec![],
            active_provider_id: None,
            active_model_id: None,
            connection: ConnectionStatus::Disconnected,
            chat: ChatStateDto {
                pending_approvals: Vec::new(),
                sessions: vec![SessionDto {
                    session_id: sid("session-1"),
                    title: "Welcome".into(),
                    message_ids: vec![],
                    active: true,
                    plan_phase: PlanPhaseDto::Executing,
                    plan: None,
                    todos: vec![],
                    created_at: None,
                    updated_at: None,
                    model_id: None,
                    branch_name: None,
                    pinned: false,
                    reasoning_effort: None,
                    last_error: None,
                    project_path: None,
                    project_name: None,
                    handoff_events: vec![],
                    context_usage: None,
                }],
                messages: vec![],
                active_session_id: None,
                active_request_id: None,
                active_turn_id: None,
                pending_approval: None,
                todos: vec![],
            },
            settings: SettingsViewDto {
                reduced_motion: false,
                theme: "skarn-dark".into(),
                keybind_command_palette: "Ctrl+Shift+P".into(),
                keybind_toggle_chat: "Ctrl+L".into(),
                keybind_fuzzy_find: "Ctrl+P".into(),
                keybind_save: "Ctrl+S".into(),
                editor_font_size: 14,
                editor_tab_size: 4,
                editor_word_wrap: false,
                check_for_updates: true,
                disabled_providers: vec![],
                workspace_trusted: false,
                local_only: false,
                workspace_local_only: None,
                effective_local_only: false,
                jev_key_configured: false,
                gemini_key_configured: false,
                custom_decision_key_configured: false,
                decision_providers: None,
                provider_models: BTreeMap::new(),
                plane_binaries: PlaneBinaryOverridesDto::default(),
                plane_install_root: None,
                default_plane_install_root: None,
                last_execution_plane: None,
                startup_mode: StartupMode::EditorSplit,
            },
            // §1.1: the Z1 stub values (280/220, agent dock open) were
            // diagnostic placeholders — Z2's fixture carries the table's
            // values (240 / 360-closed / 200-closed).
            layout: LayoutDto {
                primary_sidebar_width_px: PRIMARY_SIDEBAR_DEFAULT_PX,
                agent_dock_width_px: AGENT_DOCK_DEFAULT_PX,
                agent_dock_open: false,
                bottom_dock_height_px: BOTTOM_DOCK_DEFAULT_PX,
                bottom_dock_open: false,
                bottom_view: SurfaceId::Terminal,
                editor_splits: 1,
                activity_view: SurfaceId::Files,
                primary_sidebar_open: true,
            },
            layout_constraints: LayoutConstraintsDto::from_constants(),
            git: GitStatusDto {
                branch: None,
                changed_paths: vec![],
                staged_paths: vec![],
                files: vec![],
                conflicts: vec![],
            },
            diagnostics: vec![],
            lsp_servers: vec![],
            feature_flags: FeatureFlagsDto {
                agent: false,
                git: false,
                search: false,
                editor: true,
                later_slices: vec!["agent".into(), "lsp".into()],
            },
            workflows: vec![],
            agent_sessions: vec![],
            scoped_grants: vec![],
            rules_in_effect: vec![],
            turn_checkpoints: vec![],
            active_project_path: None,
            recent_projects: vec![],
            available_skills: vec![],
            startup_mode: StartupMode::EditorSplit,
            last_active_surface: default_last_active_surface(),
            keep_running_in_tray: false,
            plane_usage: BTreeMap::new(),
            plane_updates: BTreeMap::new(),
            plane_installs: BTreeMap::new(),
        }
    }
    #[test]
    fn bootstrap_round_trip() {
        let state = sample();
        let json = serde_json::to_string(&state).unwrap();
        assert_eq!(
            serde_json::from_str::<BootstrapState>(&json).unwrap(),
            state
        );
    }

    /// P1 settings slice: a pre-P1 wire view (only the original four fields)
    /// deserializes with the documented editor/keybind defaults.
    #[test]
    fn settings_view_old_wire_uses_editor_and_keybind_defaults() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":true,"theme":"light","keybind_command_palette":"F2","keybind_toggle_chat":"Alt+L"}"#,
        )
        .expect("pre-P1 view must load");
        assert!(view.reduced_motion);
        assert_eq!(view.theme, "light");
        assert_eq!(view.keybind_command_palette, "F2");
        assert_eq!(view.keybind_toggle_chat, "Alt+L");
        assert_eq!(view.editor_font_size, 14);
        assert_eq!(view.editor_tab_size, 4);
        assert!(!view.editor_word_wrap);
        assert_eq!(view.keybind_fuzzy_find, "Ctrl+P");
        assert_eq!(view.keybind_save, "Ctrl+S");
        assert!(
            view.disabled_providers.is_empty(),
            "a pre-feature view has no providers disabled"
        );
        assert!(
            !view.workspace_trusted,
            "a pre-feature view is untrusted by default"
        );
    }

    /// The patch is additive: missing fields are `None`, so an old frontend
    /// sending only a theme still parses.
    #[test]
    fn settings_patch_old_wire_is_additive() {
        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"theme":"light"}"#).expect("old patch parses");
        assert_eq!(patch.theme.as_deref(), Some("light"));
        assert!(patch.reduced_motion.is_none());
        assert!(patch.editor_font_size.is_none());
        assert!(patch.editor_tab_size.is_none());
        assert!(patch.editor_word_wrap.is_none());
        assert!(patch.keybind_command_palette.is_none());
        assert!(patch.keybind_fuzzy_find.is_none());
        assert!(patch.keybind_toggle_chat.is_none());
        assert!(patch.keybind_save.is_none());
        assert!(patch.disabled_providers.is_none());
        assert!(patch.workspace_trusted.is_none());
    }

    /// Workspace trust: the view reports it and the patch can set it, both
    /// directions surviving serde (the desktop persists it to settings.json).
    #[test]
    fn settings_workspace_trust_round_trip() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":false,"theme":"skarn-dark","workspace_trusted":true}"#,
        )
        .expect("view with trust parses");
        assert!(view.workspace_trusted);
        assert_eq!(
            serde_json::to_value(&view).unwrap()["workspace_trusted"],
            serde_json::json!(true)
        );

        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"workspace_trusted":false}"#).expect("trust patch parses");
        assert_eq!(patch.workspace_trusted, Some(false));
        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"workspace_trusted":true}"#).expect("trust on patch parses");
        assert_eq!(patch.workspace_trusted, Some(true));
    }

    /// Settings > AI Gateway: the disabled list survives the wire in both
    /// directions, and an old view without the field still parses.
    #[test]
    fn settings_disabled_providers_round_trip() {
        let view: SettingsViewDto = serde_json::from_str(
            r#"{"reduced_motion":false,"theme":"skarn-dark","disabled_providers":["deepseek","custom"]}"#,
        )
        .expect("view with providers parses");
        assert_eq!(view.disabled_providers, vec!["deepseek", "custom"]);

        let json = serde_json::to_value(&view).unwrap();
        assert_eq!(
            json["disabled_providers"],
            serde_json::json!(["deepseek", "custom"])
        );
        assert_eq!(
            serde_json::from_value::<SettingsViewDto>(json).unwrap(),
            view
        );

        let patch: SettingsPatchDto =
            serde_json::from_str(r#"{"disabled_providers":[]}"#).expect("empty list is a patch");
        assert_eq!(patch.disabled_providers.as_deref(), Some(&[][..]));

        let patch: SettingsPatchDto = serde_json::from_str(r#"{"disabled_providers":["ollama"]}"#)
            .expect("patch with providers parses");
        assert_eq!(
            patch.disabled_providers.as_deref(),
            Some(&["ollama".to_string()][..])
        );
    }
    #[test]
    fn phase9d_resume_picker_and_compaction_failure_round_trip() {
        let summary = AgentSessionSummaryDto {
            session_id: sid("sess-disk"),
            title: "Yesterday".into(),
            updated_at: 42,
            model: Some("test-model".into()),
            mode: "execute".into(),
            pending: Some(AgentParkSummaryDto {
                kind: "approval".into(),
                summary: "bash cargo test".into(),
            }),
            compacted: true,
            message_count: 12,
            created_at: None,
            branch_name: None,
            pinned: false,
            reasoning_effort: None,
            project_path: None,
            project_name: None,
            title_is_custom: false,
            plane_id: PlaneId::native_skarn(),
            workspace_isolation: WorkspaceIsolation::Direct,
            worktree_path: None,
            worktree_branch: None,
            base_repo_root: None,
        };
        let json = serde_json::to_string(&summary).unwrap();
        assert_eq!(
            serde_json::from_str::<AgentSessionSummaryDto>(&json).unwrap(),
            summary
        );

        // A pre-9d bootstrap (no agent_sessions key) still loads the picker as
        // empty; the command/event spellings are stable.
        let mut state = sample();
        state.agent_sessions = vec![summary];
        let mut value = serde_json::to_value(&state).unwrap();
        value.as_object_mut().unwrap().remove("agent_sessions");
        let back: BootstrapState = serde_json::from_value(value).unwrap();
        assert!(back.agent_sessions.is_empty());

        assert_eq!(
            serde_json::to_string(&FrontendCommand::ListAgentSessions).unwrap(),
            r#"{"type":"list_agent_sessions"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::DeleteSession {
                session_id: sid("sess-disk"),
                cleanup_worktree: false,
                force_worktree: false,
            })
            .unwrap(),
            r#"{"type":"delete_session","payload":{"session_id":"sess-disk"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SetAgentAutoApprove {
                session_id: sid("sess-disk"),
                enabled: true,
            })
            .unwrap(),
            r#"{"type":"set_agent_auto_approve","payload":{"session_id":"sess-disk","enabled":true}}"#
        );
        let failure = AgentCompactionFailedDto {
            request_id: rid("req-1"),
            session_id: sid("sess-disk"),
            turn_id: tid("turn-1"),
            message: "gateway down".into(),
            partial_summary: Some("half".into()),
        };
        let event = FrontendEvent::AgentCompactionFailed(failure.clone());
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "agent_compaction_failed");
        assert_eq!(json["payload"]["partial_summary"], "half");
    }
    #[test]
    fn serde_rejects_invalid_ids_paths() {
        assert!(serde_json::from_str::<RequestId>(r#"""#).is_err());
        assert!(serde_json::from_str::<RequestId>(&format!(
            r#""{}""#,
            "x".repeat(MAX_ID_LENGTH + 1)
        ))
        .is_err());
        assert!(serde_json::from_str::<WorkspacePath>(r#""../secret""#).is_err());
    }
    #[test]
    fn url_policy_is_https_host_only() {
        assert!(validate_external_url("https://skarn.dev/docs").is_ok());
        for value in [
            "javascript:alert(1)",
            "https:///missing-host",
            "https://user:pass@example.com",
            "http://example.com",
        ] {
            assert!(validate_external_url(value).is_err(), "{value}");
        }
    }
    #[test]
    fn command_wire_shape_is_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFolder).unwrap(),
            r#"{"type":"open_folder"}"#
        );
    }
    #[test]
    fn z4_command_wire_shapes_are_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFolderAt {
                root: "C:/work".into()
            })
            .unwrap(),
            r#"{"type":"open_folder_at","payload":{"root":"C:/work"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::RefreshTree).unwrap(),
            r#"{"type":"refresh_tree"}"#
        );

        assert_eq!(
            serde_json::to_string(&FrontendCommand::CloseFolder).unwrap(),
            r#"{"type":"close_folder"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::LspRestart {
                language: "rust".into()
            })
            .unwrap(),
            r#"{"type":"lsp_restart","payload":{"language":"rust"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenFile {
                path: WorkspacePath::new("src/main.rs").unwrap()
            })
            .unwrap(),
            r#"{"type":"open_file","payload":{"path":"src/main.rs"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ApplyEditorChange {
                buffer_id: BufferId::new("buf_1").unwrap(),
                version: 3,
                changes: vec![TextChange {
                    start: TextPosition {
                        line: 0,
                        utf16_column: 0
                    },
                    end: TextPosition {
                        line: 0,
                        utf16_column: 2
                    },
                    replacement: "fn".into(),
                }],
            })
            .unwrap(),
            r#"{"type":"apply_editor_change","payload":{"buffer_id":"buf_1","version":3,"changes":[{"start":{"line":0,"utf16_column":0},"end":{"line":0,"utf16_column":2},"replacement":"fn"}]}}"#
        );
        // The empty-tree refresh round-trips from the frontend's exact shape.
        let parsed: FrontendCommand =
            serde_json::from_str(r#"{"type":"search","payload":{"query":{"query":"fn main","case_sensitive":false,"whole_word":false,"use_regex":false}}}"#)
                .unwrap();
        assert!(matches!(parsed, FrontendCommand::Search { .. }));
    }

    #[test]
    fn reveal_in_explorer_wire_shape_round_trips() {
        let reveal = serde_json::to_string(&FrontendCommand::RevealInExplorer {
            path: WorkspacePath::new("src/main.rs").unwrap(),
        })
        .unwrap();
        assert_eq!(
            reveal,
            r#"{"type":"reveal_in_explorer","payload":{"path":"src/main.rs"}}"#
        );
        let parsed: FrontendCommand = serde_json::from_str(&reveal).unwrap();
        assert!(matches!(
            parsed,
            FrontendCommand::RevealInExplorer { path } if path.as_str() == "src/main.rs"
        ));
    }

    #[test]
    fn z2_command_wire_shapes_are_stable() {
        // §2.1's exact spellings, verified against the serde envelope.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ToggleSurface {
                surface: SurfaceId::Agent
            })
            .unwrap(),
            r#"{"type":"toggle_surface","payload":{"surface":"agent"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::ResizeRegion {
                region: RegionId::PrimarySidebar,
                size_px: 240.0
            })
            .unwrap(),
            r#"{"type":"resize_region","payload":{"region":"primary_sidebar","size_px":240.0}}"#
        );
        // A unit variant: no `payload` key (same shape as `open_folder`).
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SaveLayout).unwrap(),
            r#"{"type":"save_layout"}"#
        );
        // P2: the support action for the rotating crash log.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::OpenLogs).unwrap(),
            r#"{"type":"open_logs"}"#
        );
    }
    #[test]
    fn z2_event_wire_shapes_are_stable() {
        let event = FrontendEvent::WorkspaceLayoutChanged(LayoutDto {
            primary_sidebar_width_px: 240.0,
            agent_dock_width_px: 360.0,
            agent_dock_open: false,
            bottom_dock_height_px: 200.0,
            bottom_dock_open: false,
            bottom_view: SurfaceId::Terminal,
            editor_splits: 1,
            activity_view: SurfaceId::Files,
            primary_sidebar_open: true,
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"workspace_layout_changed","payload":{"primary_sidebar_width_px":240.0,"agent_dock_width_px":360.0,"agent_dock_open":false,"bottom_dock_height_px":200.0,"bottom_dock_open":false,"bottom_view":"terminal","editor_splits":1,"activity_view":"files","primary_sidebar_open":true}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::Toast(ToastDto {
                severity: ToastSeverity::Info,
                message: "saved".into(),
            }))
            .unwrap(),
            r#"{"type":"toast","payload":{"severity":"info","message":"saved"}}"#
        );
    }
    #[test]
    fn z2_command_serde_boundary_rejects_malformed_payloads() {
        // Unknown surface/region spellings fail enum deserialization (§2.3
        // item 4) — the rejection happens at the serde boundary, before any
        // Rust arm runs.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"toggle_surface","payload":{"surface":"nonexistent"}}"#
        )
        .is_err());
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"resize_region","payload":{"region":"sidebar"}}"#
        )
        .is_err());
        // `size_px: null` is a type error at the same boundary.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"resize_region","payload":{"region":"primary_sidebar","size_px":null}}"#
        )
        .is_err());
    }
    #[test]
    fn layout_dto_round_trip_includes_new_fields() {
        let layout = LayoutDto {
            primary_sidebar_width_px: 320.5,
            agent_dock_width_px: 411.25,
            agent_dock_open: true,
            bottom_dock_height_px: 333.75,
            bottom_dock_open: true,
            bottom_view: SurfaceId::Problems,
            editor_splits: 3,
            activity_view: SurfaceId::Git,
            primary_sidebar_open: false,
        };
        let json = serde_json::to_string(&layout).unwrap();
        assert_eq!(serde_json::from_str::<LayoutDto>(&json).unwrap(), layout);
        // The two new fields really ride the wire.
        assert!(json.contains(r#""activity_view":"git""#));
        assert!(json.contains(r#""primary_sidebar_open":false"#));
    }
    #[test]
    fn pre_z2_and_partial_layout_json_load_with_defaults() {
        // A pre-Z2 persisted layout (the seven old fields) deserializes with
        // the §4.2 defaults for the two new fields.
        let pre_z2 = serde_json::from_str::<LayoutDto>(
            r#"{"primary_sidebar_width_px":240.0,"agent_dock_width_px":360.0,"agent_dock_open":false,"bottom_dock_height_px":200.0,"bottom_dock_open":false,"bottom_view":"output","editor_splits":1}"#,
        )
        .unwrap();
        assert_eq!(pre_z2.activity_view, SurfaceId::Files);
        assert_eq!(pre_z2.bottom_view, SurfaceId::Terminal);
        assert!(pre_z2.primary_sidebar_open);

        // Persisted layouts referencing removed or legacy routes normalize cleanly.
        let legacy_problems_in_rail = serde_json::from_str::<LayoutDto>(
            r#"{"activity_view":"problems","bottom_view":"terminal_placeholder"}"#,
        )
        .unwrap();
        assert_eq!(legacy_problems_in_rail.activity_view, SurfaceId::Files);
        assert_eq!(legacy_problems_in_rail.bottom_view, SurfaceId::Terminal);

        let legacy_settings_in_rail = serde_json::from_str::<LayoutDto>(
            r#"{"activity_view":"settings","bottom_view":"output"}"#,
        )
        .unwrap();
        assert_eq!(legacy_settings_in_rail.activity_view, SurfaceId::Files);
        assert_eq!(legacy_settings_in_rail.bottom_view, SurfaceId::Terminal);
        // A partial (or empty) layout JSON fills every missing field with the
        // §4.2 defaults (§5.1: "every existing LayoutDto field gains a serde
        // default").
        let partial =
            serde_json::from_str::<LayoutDto>(r#"{"primary_sidebar_width_px":300.0}"#).unwrap();
        assert_eq!(
            partial,
            LayoutDto {
                primary_sidebar_width_px: 300.0,
                ..default_layout()
            }
        );
        assert_eq!(
            serde_json::from_str::<LayoutDto>(r#"{}"#).unwrap(),
            default_layout()
        );
    }
    #[test]
    fn clamp_region_size_bounds_table_and_non_finite() {
        use RegionId::*;
        // (region, input, expected) — finite out-of-range values are clamped,
        // never rejected; in-range values pass through exactly.
        for (region, input, expected) in [
            (PrimarySidebar, 100.0, PRIMARY_SIDEBAR_MIN_PX),
            (PrimarySidebar, 240.0, 240.0),
            (PrimarySidebar, 9999.0, PRIMARY_SIDEBAR_MAX_PX),
            (AgentDock, 100.0, AGENT_DOCK_MIN_PX),
            (AgentDock, 550.5, 550.5),
            (AgentDock, 600.0, AGENT_DOCK_MAX_PX),
            (BottomDock, 0.0, BOTTOM_DOCK_MIN_PX),
            (BottomDock, 200.0, 200.0),
            (BottomDock, 80_000.0, BOTTOM_DOCK_MAX_PX),
        ] {
            assert_eq!(clamp_region_size(region, input).unwrap(), expected);
        }
        // Non-finite values are rejected (the Rust-internal invariant guard).
        for region in [PrimarySidebar, AgentDock, BottomDock] {
            for value in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                assert_eq!(
                    clamp_region_size(region, value),
                    Err(ProtocolValidationError::InvalidRegionSize)
                );
            }
        }
    }
    #[test]
    fn sanitized_fixes_out_of_range_and_out_of_set_values() {
        let wedged = LayoutDto {
            primary_sidebar_width_px: f32::NAN,
            agent_dock_width_px: 9000.0,
            agent_dock_open: true,
            bottom_dock_height_px: 1.0,
            bottom_dock_open: true,
            // `agent` is not an activity view; `files` is not a bottom view.
            bottom_view: SurfaceId::Files,
            editor_splits: 0,
            activity_view: SurfaceId::Agent,
            primary_sidebar_open: true,
        };
        let sanitized = wedged.clone().sanitized();
        assert_eq!(sanitized.primary_sidebar_width_px, 240.0, "NaN → default");
        assert_eq!(sanitized.agent_dock_width_px, 600.0, "clamped to max");
        assert_eq!(sanitized.bottom_dock_height_px, 120.0, "clamped to min");
        assert_eq!(sanitized.bottom_view, SurfaceId::Terminal, "reset into set");
        assert_eq!(sanitized.editor_splits, EDITOR_SPLITS_MIN);
        assert_eq!(sanitized.activity_view, SurfaceId::Files, "reset into set");
        // Open flags are semantics, not sizes — untouched.
        assert!(sanitized.agent_dock_open);
        assert!(sanitized.bottom_dock_open);
        // A clean layout is a fixed point.
        assert_eq!(default_layout().clone().sanitized(), default_layout());
        // editor_splits clamps from above too.
        let splits = LayoutDto {
            editor_splits: 9,
            ..default_layout()
        };
        assert_eq!(splits.sanitized().editor_splits, EDITOR_SPLITS_MAX);
    }
    #[test]
    fn layout_constraints_dto_matches_constants() {
        let constraints = LayoutConstraintsDto::from_constants();
        assert_eq!(constraints.primary_sidebar_min_px, PRIMARY_SIDEBAR_MIN_PX);
        assert_eq!(constraints.primary_sidebar_max_px, PRIMARY_SIDEBAR_MAX_PX);
        assert_eq!(constraints.agent_dock_min_px, AGENT_DOCK_MIN_PX);
        assert_eq!(constraints.agent_dock_max_px, AGENT_DOCK_MAX_PX);
        assert_eq!(constraints.bottom_dock_min_px, BOTTOM_DOCK_MIN_PX);
        assert_eq!(constraints.bottom_dock_max_px, BOTTOM_DOCK_MAX_PX);
        assert_eq!(
            constraints.bottom_dock_max_workbench_ratio,
            BOTTOM_DOCK_MAX_WORKBENCH_RATIO
        );
        assert_eq!(constraints.editor_min_width_px, EDITOR_MIN_WIDTH_PX);
        assert_eq!(constraints.resize_hit_zone_min_px, RESIZE_HIT_ZONE_MIN_PX);
    }
    #[test]
    fn protocol_constants_are_the_documented_table() {
        // §1.1's table, verbatim — the single source of truth everything else
        // (settings defaults, the Z2 state bootstrap) delegates to.
        assert_eq!(PRIMARY_SIDEBAR_MIN_PX, 160.0);
        assert_eq!(PRIMARY_SIDEBAR_MAX_PX, 480.0);
        assert_eq!(PRIMARY_SIDEBAR_DEFAULT_PX, 240.0);
        assert_eq!(AGENT_DOCK_MIN_PX, 240.0);
        assert_eq!(AGENT_DOCK_MAX_PX, 600.0);
        assert_eq!(AGENT_DOCK_DEFAULT_PX, 360.0);
        assert_eq!(BOTTOM_DOCK_MIN_PX, 120.0);
        assert_eq!(BOTTOM_DOCK_MAX_PX, 800.0);
        assert_eq!(BOTTOM_DOCK_DEFAULT_PX, 200.0);
        assert_eq!(BOTTOM_DOCK_MAX_WORKBENCH_RATIO, 0.5);
        assert_eq!(EDITOR_MIN_WIDTH_PX, 400.0);
        assert_eq!(RESIZE_HIT_ZONE_MIN_PX, 6.0);
        assert_eq!(EDITOR_SPLITS_MIN, 1);
        assert_eq!(EDITOR_SPLITS_MAX, 4);
        // §4.3's valid sets.
        assert!(ACTIVITY_VIEWS.contains(&SurfaceId::Files));
        assert!(ACTIVITY_VIEWS.contains(&SurfaceId::Workflows));
        assert!(!ACTIVITY_VIEWS.contains(&SurfaceId::Problems));
        assert!(!ACTIVITY_VIEWS.contains(&SurfaceId::Agent));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Problems));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Terminal));
        assert!(BOTTOM_VIEWS.contains(&SurfaceId::Decisions));
        assert!(!BOTTOM_VIEWS.contains(&SurfaceId::Files));
    }

    /// The §1.1-table default layout (§4.2's "wire shape of a full section").
    fn default_layout() -> LayoutDto {
        LayoutDto {
            primary_sidebar_width_px: 240.0,
            agent_dock_width_px: 360.0,
            agent_dock_open: false,
            bottom_dock_height_px: 200.0,
            bottom_dock_open: false,
            bottom_view: SurfaceId::Terminal,
            editor_splits: 1,
            activity_view: SurfaceId::Files,
            primary_sidebar_open: true,
        }
    }
    #[test]
    fn event_order_rejects_stale_gap_epoch() {
        let event = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: cid("core-1"),
            sequence: 4,
            request_id: None,
            session_id: None,
            payload: FrontendEvent::Error(ProtocolErrorDto {
                code: "x".into(),
                message: "x".into(),
                retryable: false,
                ..Default::default()
            }),
        };
        assert!(validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(3)).is_ok());
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(2)),
            Err(EventValidationError::SequenceGap { .. })
        ));
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-2"), None),
            Err(EventValidationError::CoreInstanceMismatch { .. })
        ));
    }
    #[test]
    fn z3_command_wire_shapes_are_stable() {
        // The four agent-dock commands, exact spellings (the Z3 contract
        // Antigravity's bridge types are built against).
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SendChat {
                request_id: rid("request-1"),
                request: ChatRequestDto {
                    session_id: sid("session-1"),
                    message: "hello".into(),
                    model_id: Some("glm-5.3".into()),
                },
            })
            .unwrap(),
            r#"{"type":"send_chat","payload":{"request_id":"request-1","request":{"session_id":"session-1","message":"hello","model_id":"glm-5.3"}}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::StopChat {
                request_id: rid("request-1"),
            })
            .unwrap(),
            r#"{"type":"stop_chat","payload":{"request_id":"request-1"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::EditMessage {
                session_id: sid("session-1"),
                message_id: MessageId::new("msg-2").unwrap(),
                content: "edited prompt".into(),
                attachments: vec![],
            })
            .unwrap(),
            r#"{"type":"edit_message","payload":{"session_id":"session-1","message_id":"msg-2","content":"edited prompt"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::SendAgent {
                request_id: rid("request-1"),
                request: AgentRequestDto {
                    session_id: sid("session-1"),
                    prompt: "fix it".into(),
                    model_id: None,
                    mode: AgentModeDto::Review,
                    reasoning_effort: None,
                    system_instructions: None,
                    temperature: None,
                    editor_context: None,
                    attachments: vec![],
                    context_mentions: vec![],
                },
            })
            .unwrap(),
            r#"{"type":"send_agent","payload":{"request_id":"request-1","request":{"session_id":"session-1","prompt":"fix it","model_id":null,"mode":"review"}}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::AgentDecision {
                resolution: None,
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                decision: DecisionDto::ApproveAllThisTurn,
            })
            .unwrap(),
            r#"{"type":"agent_decision","payload":{"request_id":"request-1","approval_id":"approval-1","decision":"approve_all_this_turn"}}"#
        );
    }
    #[test]
    fn z3_event_wire_shapes_are_stable() {
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                call_id: "call_1".into(),
                tool_name: "read_file".into(),
                args_json: r#"{"path":"src/main.rs"}"#.into(),
            }))
            .unwrap(),
            r#"{"type":"tool_call_started","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","tool_name":"read_file","args_json":"{\"path\":\"src/main.rs\"}"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ToolResult(ToolResultDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                call_id: "call_1".into(),
                result_summary: "fn main() {}".into(),
                is_err: false,
                policy_blocked: false,
            }))
            .unwrap(),
            r#"{"type":"tool_result","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","result_summary":"fn main() {}","is_err":false}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                approval_id: aid("approval-1"),
                tool_name: "write_file".into(),
                path_or_command: "src/main.rs".into(),
                diff_or_input: Some("+fn main() {}".into()),
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }))
            .unwrap(),
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"write_file","path_or_command":"src/main.rs","diff_or_input":"+fn main() {}"}}"#
        );
        // A bash card: no diff (the `diff_or_input` key is absent, not null).
        assert_eq!(
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(ApprovalNeededDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                approval_id: aid("approval-1"),
                tool_name: "bash".into(),
                path_or_command: "cargo test".into(),
                diff_or_input: None,
                workflow: None,
                plan: None,
                prompt: None,
                subagent_id: None,
                risk: None,
                action_class: None,
                question_timeout: None,
                risk_reasons: Vec::new(),
            }))
            .unwrap(),
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"bash","path_or_command":"cargo test"}}"#
        );
        // Phase 8: a `run_workflow` card carries the confirmation payload —
        // script, confirmed command set and cap — additively (`tool_name`
        // stays `run_workflow` so the card routes to the WorkflowCard).
        let workflow_card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: aid("approval-1"),
            tool_name: "run_workflow".into(),
            path_or_command: "repo-audit".into(),
            diff_or_input: None,
            workflow: Some(WorkflowApprovalDto {
                name: "repo-audit".into(),
                script: "phase('scan');".into(),
                commands: vec!["cargo test".into(), "git status".into()],
                max_cost_usd: 5.0,
            }),
            plan: None,
            prompt: None,
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let workflow_json =
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(workflow_card.clone())).unwrap();
        assert_eq!(
            workflow_json,
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"run_workflow","path_or_command":"repo-audit","workflow":{"name":"repo-audit","script":"phase('scan');","commands":["cargo test","git status"],"max_cost_usd":5.0}}}"#
        );
        // Round-trip is identity.
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&workflow_json).unwrap(),
            FrontendEvent::ApprovalNeeded(workflow_card)
        );
        // A pre-8 (or non-workflow) card without the key still loads.
        let legacy: FrontendEvent = serde_json::from_str(
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"bash","path_or_command":"cargo test"}}"#,
        )
        .unwrap();
        match legacy {
            FrontendEvent::ApprovalNeeded(dto) => assert!(dto.workflow.is_none()),
            other => panic!("expected a legacy approval card, got {other:?}"),
        }
        // A partial payload fills the §18.1 cap default and an empty command set.
        let partial: WorkflowApprovalDto =
            serde_json::from_str(r#"{"name":"repo-audit","script":"report({})"}"#).unwrap();
        assert!(partial.commands.is_empty());
        assert_eq!(partial.max_cost_usd, default_workflow_max_cost_usd());
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                state: AgentPhase::RunningTool,
                tool_name: Some("bash".into()),
            }))
            .unwrap(),
            r#"{"type":"agent_state_changed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","state":"running_tool","tool_name":"bash"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentStateChanged(AgentStateDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                state: AgentPhase::Thinking,
                tool_name: None,
            }))
            .unwrap(),
            r#"{"type":"agent_state_changed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","state":"thinking"}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendEvent::AgentTurnDone(AgentTurnDoneDto {
                request_id: rid("request-1"),
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
                total_tokens: 12400,
                cost_usd: 0.041,
                num_tools: 6,
                approved: 3,
                denied: 1,
                completed: true,
                end_message: "agent turn complete".into(),
                model_id: None,
                error: None,
                context_usage: None,
            }))
            .unwrap(),
            r#"{"type":"agent_turn_done","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","total_tokens":12400,"cost_usd":0.041,"num_tools":6,"approved":3,"denied":1,"completed":true,"end_message":"agent turn complete"}}"#
        );
    }
    #[test]
    fn subagent_activity_keeps_child_transcript_separate() {
        let event = FrontendEvent::SubagentActivity(SubagentActivityDto::ToolCallStarted {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
            call_id: "call-1".into(),
            tool_name: "read_file".into(),
            args_json: r#"{"path":"src/lib.rs"}"#.into(),
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_activity","payload":{"kind":"tool_call_started","child_id":"child-1","parent_session_id":"session-1","call_id":"call-1","tool_name":"read_file","args_json":"{\"path\":\"src/lib.rs\"}"}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn subagent_cancellation_is_a_lifecycle_event_not_a_result() {
        let event = FrontendEvent::SubagentCancelled(SubagentCancelledDto {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_cancelled","payload":{"child_id":"child-1","parent_session_id":"session-1"}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn phase_9e_subagent_completion_wire_shape_is_stable() {
        // One event carries the child, the parent, the policy, the honest
        // ok/error pair, the final message and artifact refs.
        let event = FrontendEvent::SubagentCompleted(SubagentCompletedDto {
            child_id: "child-1".into(),
            parent_session_id: sid("session-1"),
            policy: SubagentPolicyDto::ReadOnly,
            ok: false,
            error: Some("gateway said no".into()),
            final_message: String::new(),
            artifacts: vec![SubagentArtifactDto {
                kind: "diff".into(),
                path: "src/lib.rs".into(),
            }],
            terminal_status: None,
            steps_used: None,
            max_steps: None,
            elapsed_ms: None,
        });
        assert_eq!(
            serde_json::to_string(&event).unwrap(),
            r#"{"type":"subagent_completed","payload":{"child_id":"child-1","parent_session_id":"session-1","policy":"read_only","ok":false,"error":"gateway said no","final_message":"","artifacts":[{"kind":"diff","path":"src/lib.rs"}]}}"#
        );
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn z3_serde_boundaries_reject_malformed_payloads() {
        // An unknown mode spelling fails at the boundary, before any Rust arm.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"send_agent","payload":{"request_id":"r","request":{"session_id":"s","prompt":"p","mode":"plan"}}}"#
        )
        .is_err());
        // An unknown decision spelling likewise.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"agent_decision","payload":{"request_id":"r","approval_id":"a","decision":"maybe"}}"#
        )
        .is_err());
        // The new event spellings round-trip through the full enum.
        let event = FrontendEvent::AgentStateChanged(AgentStateDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            state: AgentPhase::AwaitingApproval,
            tool_name: None,
        });
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }
    #[test]
    fn p9_todos_and_command_results_are_additive() {
        // A pre-Phase-9 chat snapshot (no todos) still loads: the additive
        // fields default to empty lists.
        let chat = serde_json::from_str::<ChatStateDto>(
            r#"{"sessions":[{"session_id":"s","title":"t","message_ids":[],"active":true}],
                "messages":[],"active_session_id":null,"active_request_id":null,
                "active_turn_id":null,"pending_approval":null}"#,
        )
        .unwrap();
        assert!(chat.todos.is_empty());
        assert!(chat.sessions[0].todos.is_empty());

        // The full list round-trips, including the status spelling.
        let with_todos = ChatStateDto {
            todos: vec![TodoDto {
                id: "t1".into(),
                title: "build".into(),
                status: TodoStatusDto::InProgress,
                active_form: None,
                updated_at: 0,
            }],
            ..chat.clone()
        };
        let json = serde_json::to_string(&with_todos).unwrap();
        assert!(json.contains(r#""status":"in_progress""#), "{json}");
        assert_eq!(
            serde_json::from_str::<ChatStateDto>(&json).unwrap(),
            with_todos
        );

        // A full snapshot still parses as the snapshot arm; an ack parses as
        // the small arm. The reply is always one JSON object.
        let snapshot = sample();
        let reply = CommandResultDto::Snapshot(Box::new(snapshot.clone()));
        let json = serde_json::to_string(&reply).unwrap();
        assert_eq!(
            serde_json::from_str::<CommandResultDto>(&json).unwrap(),
            reply
        );
        let ack = CommandResultDto::Ack(CommandAckDto {
            protocol_version: PROTOCOL_VERSION,
            core_instance_id: cid("core-1"),
            snapshot_sequence: 42,
            acknowledged: true,
            session_id: Some(sid("session-1")),
        });
        let json = serde_json::to_string(&ack).unwrap();
        assert!(json.len() < serde_json::to_string(&snapshot).unwrap().len());
        assert_eq!(
            serde_json::from_str::<CommandResultDto>(&json).unwrap(),
            ack
        );

        // The todo event rides the additive enum spelling.
        let event = FrontendEvent::TodosChanged(TodosDto {
            session_id: sid("session-1"),
            todos: with_todos.todos.clone(),
        });
        let json = serde_json::to_string(&event).unwrap();
        assert!(json.contains(r#""type":"todos_changed""#), "{json}");
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }

    #[test]
    fn pre_z3_chat_completed_and_agent_request_load_with_defaults() {
        // A pre-Z3 ChatCompletedDto (no metering) deserializes with zeros.
        let completed = serde_json::from_str::<ChatCompletedDto>(
            r#"{"request_id":"r","session_id":"s","turn_id":"t","message_id":"m","text":"hi"}"#,
        )
        .unwrap();
        assert_eq!(completed.total_tokens, 0);
        assert_eq!(completed.cost_usd, 0.0);
        // A pre-Z3 AgentRequestDto (no mode) defaults to ask_before_changes.
        let request = serde_json::from_str::<AgentRequestDto>(
            r#"{"session_id":"s","prompt":"p","model_id":null}"#,
        )
        .unwrap();
        assert!(matches!(request.mode, AgentModeDto::Review));
    }
    #[test]
    fn editor_context_round_trips_and_old_payloads_default() {
        let request = AgentRequestDto {
            session_id: sid("session-1"),
            prompt: "fix it".into(),
            model_id: None,
            mode: AgentModeDto::Review,
            reasoning_effort: None,
            system_instructions: None,
            temperature: None,
            editor_context: Some(EditorContextDto {
                path: "src/main.rs".into(),
                language: "rust".into(),
                selection: Some(Selection {
                    anchor: TextPosition {
                        line: 6,
                        utf16_column: 0,
                    },
                    active: TextPosition {
                        line: 6,
                        utf16_column: 13,
                    },
                    version: 3,
                }),
                dirty: true,
            }),
            attachments: vec![],
            context_mentions: vec![],
        };
        let json = serde_json::to_string(&request).unwrap();
        assert!(json.contains(r#""editor_context""#), "{json}");
        assert!(json.contains(r#""utf16_column""#), "{json}");
        let back = serde_json::from_str::<AgentRequestDto>(&json).unwrap();
        assert_eq!(back, request);
        // An old payload (no editor context) deserializes with none.
        let old = serde_json::from_str::<AgentRequestDto>(
            r#"{"session_id":"s","prompt":"p","model_id":null}"#,
        )
        .unwrap();
        assert!(old.editor_context.is_none());
    }
    fn git_path(value: &str) -> WorkspacePath {
        WorkspacePath::new(value).unwrap()
    }

    #[test]
    fn git_status_round_trip_includes_per_slot_files() {
        let status = GitStatusDto {
            branch: Some("main".into()),
            changed_paths: vec![git_path("src/both.rs")],
            staged_paths: vec![git_path("src/both.rs")],
            files: vec![
                GitFileDto {
                    path: git_path("src/both.rs"),
                    staged: true,
                    worktree: true,
                },
                GitFileDto {
                    path: git_path("src/new.rs"),
                    staged: false,
                    worktree: true,
                },
            ],
            conflicts: vec![git_path("src/conflict.rs")],
        };
        let json = serde_json::to_string(&status).unwrap();
        // The new field really rides the wire, carrying both slots per file.
        assert!(
            json.contains(
                r#""files":[{"path":"src/both.rs","staged":true,"worktree":true},{"path":"src/new.rs","staged":false,"worktree":true}]"#
            ),
            "{json}"
        );
        assert_eq!(serde_json::from_str::<GitStatusDto>(&json).unwrap(), status);
    }

    #[test]
    fn pre_p2_git_status_json_loads_with_no_files() {
        // A pre-P2 payload (the two legacy arrays only) deserializes with an
        // empty `files`, so readers keep using the arrays as the fallback.
        let status = serde_json::from_str::<GitStatusDto>(
            r#"{"branch":"main","changed_paths":["src/main.rs"],"staged_paths":[]}"#,
        )
        .unwrap();
        assert_eq!(status.changed_paths.len(), 1);
        assert!(status.staged_paths.is_empty());
        assert!(status.files.is_empty());
    }
    #[test]
    fn daily_git_commands_accept_the_bridge_payloads_exactly() {
        // Every payload below is verbatim what `bridge.ts` sends (including
        // the no-payload shape of the network commands and a null stash
        // message). A mismatch here is a dead command in the panel.
        let parse = |json: &str| serde_json::from_str::<FrontendCommand>(json).unwrap();

        assert_eq!(
            parse(r#"{"type":"git_branches"}"#),
            FrontendCommand::GitBranches
        );
        assert_eq!(
            parse(
                r#"{"type":"git_create_branch","payload":{"name":"feature/git","checkout":true}}"#
            ),
            FrontendCommand::GitCreateBranch {
                name: "feature/git".into(),
                checkout: true,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_switch_branch","payload":{"name":"main"}}"#),
            FrontendCommand::GitSwitchBranch {
                name: "main".into()
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_delete_branch","payload":{"name":"old"}}"#),
            FrontendCommand::GitDeleteBranch { name: "old".into() }
        );
        assert_eq!(
            parse(r#"{"type":"git_log","payload":{"count":50}}"#),
            FrontendCommand::GitLog {
                count: 50,
                path: None,
            }
        );
        // An omitted count is the default page, not zero entries.
        assert_eq!(
            parse(r#"{"type":"git_log","payload":{}}"#),
            FrontendCommand::GitLog {
                count: 50,
                path: None,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_show_commit","payload":{"sha":"abc1234"}}"#),
            FrontendCommand::GitShowCommit {
                sha: "abc1234".into()
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_discard","payload":{"path":"src/a.rs"}}"#),
            FrontendCommand::GitDiscard {
                path: git_path("src/a.rs")
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_save","payload":{"message":null}}"#),
            FrontendCommand::GitStashSave { message: None }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_save","payload":{"message":"park it"}}"#),
            FrontendCommand::GitStashSave {
                message: Some("park it".into())
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_list"}"#),
            FrontendCommand::GitStashList
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_apply","payload":{"index":1}}"#),
            FrontendCommand::GitStashApply { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_pop","payload":{"index":1}}"#),
            FrontendCommand::GitStashPop { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_stash_drop","payload":{"index":1}}"#),
            FrontendCommand::GitStashDrop { index: 1 }
        );
        assert_eq!(
            parse(r#"{"type":"git_merge","payload":{"branch":"topic"}}"#),
            FrontendCommand::GitMerge {
                branch: "topic".into()
            }
        );
        assert_eq!(
            parse(
                r#"{"type":"git_conflict_resolve","payload":{"path":"src/a.rs","resolution":"theirs"}}"#
            ),
            FrontendCommand::GitResolveConflict {
                path: git_path("src/a.rs"),
                resolution: GitConflictSideDto::Theirs,
            }
        );
        assert_eq!(
            parse(r#"{"type":"git_stage_all"}"#),
            FrontendCommand::GitStageAll
        );
        assert_eq!(
            parse(r#"{"type":"git_unstage_all"}"#),
            FrontendCommand::GitUnstageAll
        );
        assert_eq!(parse(r#"{"type":"git_push"}"#), FrontendCommand::GitPush);
        assert_eq!(parse(r#"{"type":"git_pull"}"#), FrontendCommand::GitPull);
        assert_eq!(parse(r#"{"type":"git_fetch"}"#), FrontendCommand::GitFetch);

        // Serialization keeps the same wire names and payload keys.
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitStageAll).unwrap(),
            r#"{"type":"git_stage_all"}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitStashPop { index: 1 }).unwrap(),
            r#"{"type":"git_stash_pop","payload":{"index":1}}"#
        );
        assert_eq!(
            serde_json::to_string(&FrontendCommand::GitPush).unwrap(),
            r#"{"type":"git_push"}"#
        );

        // WorkspacePath rejects traversal at the wire boundary.
        assert!(serde_json::from_str::<FrontendCommand>(
            r#"{"type":"git_discard","payload":{"path":"../escape.txt"}}"#
        )
        .is_err());
    }

    #[test]
    fn daily_git_replies_match_the_panel_contract_and_status_carries_conflicts() {
        let branches = GitCommandReplyDto::Branches(GitBranchesReplyDto {
            branches: vec![GitBranchDto {
                name: "main".into(),
                current: true,
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(branches.clone())).unwrap(),
            serde_json::json!({"branches": [{"name": "main", "current": true}]})
        );
        assert_eq!(
            serde_json::from_value::<CommandResultDto>(
                serde_json::json!({"branches": [{"name": "main", "current": true}]})
            )
            .unwrap(),
            CommandResultDto::Git(branches)
        );

        let log = GitCommandReplyDto::Log(GitLogReplyDto {
            commits: vec![GitLogEntryDto {
                sha: "0123456789abcdef0123456789abcdef01234567".into(),
                summary: "work".into(),
                author: "Test".into(),
                timestamp: 1_700_000_000,
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(log)).unwrap(),
            serde_json::json!({"commits": [{
                "sha": "0123456789abcdef0123456789abcdef01234567",
                "summary": "work",
                "author": "Test",
                "timestamp": 1_700_000_000i64,
            }]})
        );

        let detail = GitCommandReplyDto::Commit(Box::new(GitCommitReplyDto {
            sha: "0123456789abcdef0123456789abcdef01234567".into(),
            summary: "work".into(),
            author: "Test".into(),
            timestamp: 1_700_000_000,
            message: "work\n".into(),
            unified_diff: "--- a/a\n+++ b/a\n+line\n".into(),
        }));
        let json = serde_json::to_value(CommandResultDto::Git(detail)).unwrap();
        assert_eq!(json["sha"], "0123456789abcdef0123456789abcdef01234567");
        assert_eq!(json["message"], "work\n");
        assert_eq!(json["unified_diff"], "--- a/a\n+++ b/a\n+line\n");

        let stashes = GitCommandReplyDto::Stashes(GitStashesReplyDto {
            stashes: vec![GitStashEntryDto {
                index: 0,
                message: "WIP on main".into(),
            }],
        });
        assert_eq!(
            serde_json::to_value(CommandResultDto::Git(stashes)).unwrap(),
            serde_json::json!({"stashes": [{"index": 0, "message": "WIP on main"}]})
        );

        // The untagged union still parses an ack (the added variant is last).
        let ack = CommandAckDto {
            protocol_version: 1,
            core_instance_id: CoreInstanceId::new("core_1").unwrap(),
            snapshot_sequence: 7,
            acknowledged: true,
            session_id: None,
        };
        assert_eq!(
            serde_json::from_value::<CommandResultDto>(serde_json::to_value(&ack).unwrap())
                .unwrap(),
            CommandResultDto::Ack(ack)
        );

        // `conflicts` is additive: absent payloads default to empty and a
        // present list round-trips as workspace paths.
        let without: GitStatusDto = serde_json::from_str(
            r#"{"branch":"main","changed_paths":[],"staged_paths":[],"files":[]}"#,
        )
        .unwrap();
        assert!(without.conflicts.is_empty());
        let with = GitStatusDto {
            branch: Some("main".into()),
            changed_paths: vec![],
            staged_paths: vec![],
            files: vec![],
            conflicts: vec![git_path("src/a.rs")],
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains(r#""conflicts":["src/a.rs"]"#), "{json}");
        assert_eq!(serde_json::from_str::<GitStatusDto>(&json).unwrap(), with);
    }
    #[test]
    fn approval_is_bound_and_consumed_once() {
        let mut pending = Some(ApprovalDto {
            approval_id: aid("approval"),
            request_id: rid("request"),
            turn_id: tid("turn"),
            session_id: sid("session"),
            summary: "write".into(),
            can_approve_all_this_turn: false,
            plan: None,
            decision_prompt: None,
        });
        assert_eq!(
            validate_and_consume_approval(
                &mut pending,
                &rid("request"),
                &sid("session"),
                &tid("turn"),
                &aid("approval"),
                DecisionDto::Approve
            ),
            Ok(DecisionDto::Approve)
        );
        assert!(pending.is_none());
        assert_eq!(
            validate_and_consume_approval(
                &mut pending,
                &rid("request"),
                &sid("session"),
                &tid("turn"),
                &aid("approval"),
                DecisionDto::Approve
            ),
            Err(ApprovalValidationError::NoPendingApproval)
        );
    }

    // -----------------------------------------------------------------------
    // Phase 8 — workflows.
    // -----------------------------------------------------------------------

    fn workflow_spec() -> WorkflowSpecDto {
        WorkflowSpecDto {
            name: "review".into(),
            script: "phase('scan')".into(),
            commands: vec!["cargo test".into()],
            max_cost_usd: 5.0,
        }
    }

    fn workflow_step() -> WorkflowStepDto {
        WorkflowStepDto {
            id: "step-1".into(),
            phase: "Scan".into(),
            label: "read src/main.rs".into(),
            status: WorkflowStatus::Running,
            agent: Some("reviewer".into()),
            detail: Some("reading".into()),
        }
    }

    fn workflow_finished(status: WorkflowStatus, error: Option<&str>) -> WorkflowFinishedDto {
        WorkflowFinishedDto {
            run_id: "run-1".into(),
            request_id: rid("request-1"),
            status,
            tokens: 1200,
            cost_usd: 0.12,
            max_cost_usd: 5.0,
            phase_usage: Vec::new(),
            error: error.map(str::to_owned),
        }
    }

    fn assert_command_wire(command: FrontendCommand, expected: &str) {
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(json, expected);
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&json).unwrap(),
            command
        );
    }

    fn assert_event_wire(event: FrontendEvent, expected: &str) {
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(json, expected);
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), event);
    }

    #[test]
    fn p8_workflow_command_wire_shapes_are_stable() {
        assert_command_wire(
            FrontendCommand::WorkflowRun {
                request_id: rid("request-1"),
                spec: workflow_spec(),
            },
            r#"{"type":"workflow_run","payload":{"request_id":"request-1","spec":{"name":"review","script":"phase('scan')","commands":["cargo test"],"max_cost_usd":5.0}}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowResume {
                request_id: rid("request-2"),
                run_id: "run-1".into(),
                allow_incomplete_asks: false,
                acknowledge_partial_effects: false,
            },
            r#"{"type":"workflow_resume","payload":{"request_id":"request-2","run_id":"run-1","allow_incomplete_asks":false,"acknowledge_partial_effects":false}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowResume {
                request_id: rid("request-5"),
                run_id: "run-1".into(),
                allow_incomplete_asks: true,
                acknowledge_partial_effects: true,
            },
            r#"{"type":"workflow_resume","payload":{"request_id":"request-5","run_id":"run-1","allow_incomplete_asks":true,"acknowledge_partial_effects":true}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowStop {
                request_id: rid("request-3"),
            },
            r#"{"type":"workflow_stop","payload":{"request_id":"request-3"}}"#,
        );
        assert_command_wire(
            FrontendCommand::WorkflowDecision {
                request_id: rid("request-4"),
                approval_id: aid("approval-1"),
                decision: DecisionDto::Approve,
            },
            r#"{"type":"workflow_decision","payload":{"request_id":"request-4","approval_id":"approval-1","decision":"approve"}}"#,
        );
    }

    #[test]
    fn p8_workflow_started_preserves_origin_and_accepts_legacy_json() {
        let legacy =
            r#"{"run_id":"run-1","request_id":"request-1","name":"review","max_cost_usd":5.0}"#;
        let mut started: WorkflowStartedDto = serde_json::from_str(legacy).unwrap();
        assert!(started.workspace_id.is_none());
        started.workspace_id = Some(WorkspaceId::new("workspace-a").unwrap());
        let encoded = serde_json::to_value(&started).unwrap();
        assert_eq!(encoded["workspace_id"], "workspace-a");
        assert_eq!(
            serde_json::from_value::<WorkflowStartedDto>(encoded).unwrap(),
            started
        );
    }

    #[test]
    fn p8_workflow_event_wire_shapes_are_stable() {
        assert_event_wire(
            FrontendEvent::WorkflowStarted(WorkflowStartedDto {
                run_id: "run-1".into(),
                request_id: rid("request-1"),
                workspace_id: None,
                name: "review".into(),
                max_cost_usd: 5.0,
            }),
            r#"{"type":"workflow_started","payload":{"run_id":"run-1","request_id":"request-1","name":"review","max_cost_usd":5.0}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowPhase(WorkflowPhaseEventDto {
                run_id: "run-1".into(),
                phase: WorkflowPhaseDto {
                    name: "Scan".into(),
                    status: WorkflowStatus::Running,
                },
            }),
            r#"{"type":"workflow_phase","payload":{"run_id":"run-1","phase":{"name":"Scan","status":"running"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowStep(WorkflowStepEventDto {
                run_id: "run-1".into(),
                step: workflow_step(),
            }),
            r#"{"type":"workflow_step","payload":{"run_id":"run-1","step":{"id":"step-1","phase":"Scan","label":"read src/main.rs","status":"running","agent":"reviewer","detail":"reading"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowReport(WorkflowReportEventDto {
                run_id: "run-1".into(),
                report: WorkflowReportDto {
                    id: "report-1".into(),
                    item: "confirmed finding".into(),
                    artifact_id: Some("artifact-1".into()),
                    phase: None,
                },
            }),
            r#"{"type":"workflow_report","payload":{"run_id":"run-1","report":{"id":"report-1","item":"confirmed finding","artifact_id":"artifact-1"}}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowArtifact(WorkflowArtifactEventDto {
                run_id: "run-1".into(),
                artifact: WorkflowArtifactDto {
                    id: "artifact-1".into(),
                    title: "Review".into(),
                    kind: "markdown".into(),
                    body: "# Review".into(),
                    phase: None,
                },
            }),
            r##"{"type":"workflow_artifact","payload":{"run_id":"run-1","artifact":{"id":"artifact-1","title":"Review","kind":"markdown","body":"# Review"}}}"##,
        );
        assert_event_wire(
            FrontendEvent::WorkflowApprovalNeeded(WorkflowApprovalNeededDto {
                run_id: "run-1".into(),
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                summary: "write src/main.rs".into(),
                path_or_command: "src/main.rs".into(),
                diff_or_input: Some("+fn main() {}".into()),
                can_approve_all_this_turn: false,
            }),
            r#"{"type":"workflow_approval_needed","payload":{"run_id":"run-1","request_id":"request-1","approval_id":"approval-1","summary":"write src/main.rs","path_or_command":"src/main.rs","diff_or_input":"+fn main() {}","can_approve_all_this_turn":false}}"#,
        );
        // Completed: `error` is absent, not null.
        assert_event_wire(
            FrontendEvent::WorkflowFinished(workflow_finished(WorkflowStatus::Completed, None)),
            r#"{"type":"workflow_finished","payload":{"run_id":"run-1","request_id":"request-1","status":"completed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0}}"#,
        );
        assert_event_wire(
            FrontendEvent::WorkflowFinished(workflow_finished(
                WorkflowStatus::Failed,
                Some("budget exceeded"),
            )),
            r#"{"type":"workflow_finished","payload":{"run_id":"run-1","request_id":"request-1","status":"failed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0,"error":"budget exceeded"}}"#,
        );
    }

    #[test]
    fn p8_old_json_without_workflow_fields_still_loads() {
        // Existing command/event spellings are untouched by the additive arms.
        let command: FrontendCommand =
            serde_json::from_str(r#"{"type":"stop_chat","payload":{"request_id":"request-1"}}"#)
                .unwrap();
        assert!(matches!(command, FrontendCommand::StopChat { .. }));
        let event: FrontendEvent = serde_json::from_str(
            r#"{"type":"toast","payload":{"severity":"info","message":"saved"}}"#,
        )
        .unwrap();
        assert!(matches!(event, FrontendEvent::Toast(_)));

        // A minimal run snapshot (an earlier writer, or a hand-crafted test
        // fixture) fills every additive field with its default.
        let run: WorkflowRunDto =
            serde_json::from_str(r#"{"run_id":"run-1","name":"review","status":"running"}"#)
                .unwrap();
        assert_eq!(run.status, WorkflowStatus::Running);
        assert!(run.phases.is_empty());
        assert!(run.steps.is_empty());
        assert!(run.reports.is_empty());
        assert!(run.artifacts.is_empty());
        assert!(run.phase_usage.is_empty());
        assert_eq!(run.tokens, 0);
        assert_eq!(run.cost_usd, 0.0);
        assert_eq!(run.max_cost_usd, 5.0);
        assert!(run.error.is_none());

        // The confirmation spec's command set and cap are defaulted too.
        let spec: WorkflowSpecDto =
            serde_json::from_str(r#"{"name":"review","script":"phase('scan')"}"#).unwrap();
        assert!(spec.commands.is_empty());
        assert_eq!(spec.max_cost_usd, 5.0);
    }

    #[test]
    fn p8_workflow_resume_flag_defaults_to_false_on_old_json() {
        let legacy: FrontendCommand = serde_json::from_str(
            r#"{"type":"workflow_resume","payload":{"request_id":"request-1","run_id":"run-1"}}"#,
        )
        .unwrap();
        let FrontendCommand::WorkflowResume {
            allow_incomplete_asks,
            request_id,
            run_id,
            acknowledge_partial_effects,
            ..
        } = legacy
        else {
            panic!("expected a resume command");
        };
        assert!(!allow_incomplete_asks);
        assert!(!acknowledge_partial_effects);

        // Resume carries no budget field: the confirmed grant is replayed, and
        // a budget-exhausted run needs a new run, never a silent raise.
        let encoded = serde_json::to_value(FrontendCommand::WorkflowResume {
            request_id,
            run_id,
            allow_incomplete_asks,
            acknowledge_partial_effects,
        })
        .unwrap();
        assert!(
            encoded["payload"].get("max_cost_usd").is_none(),
            "resume must not accept a replacement budget: {encoded}"
        );

        // A pre-history persisted run still loads: every additive field falls
        // to its empty/default value rather than failing the bootstrap.
        let run: WorkflowPersistedRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"failed","resumable":true}"#,
        )
        .unwrap();
        assert!(run.phases.is_empty());
        assert!(run.steps.is_empty());
        assert!(run.reports.is_empty());
        assert!(run.artifacts.is_empty());
        assert!(run.phase_usage.is_empty());
        assert_eq!(run.tokens, 0);
        assert_eq!(run.cost_usd, 0.0);
        assert!(run.detail.is_none());
        assert!(!run.partial_effects);
    }

    #[test]
    fn p8_workflow_phase_usage_round_trips_and_defaults_to_zero() {
        // A phase with no billed step is an explicit zero row, not a missing
        // one the panel would have to guess.
        let usage = WorkflowPhaseUsageDto {
            phase: "scan".into(),
            tokens: 1200,
            cost_usd: 0.12,
        };
        let encoded = serde_json::to_value(&usage).unwrap();
        assert_eq!(
            encoded,
            serde_json::json!({"phase": "scan", "tokens": 1200, "cost_usd": 0.12})
        );
        assert_eq!(
            serde_json::from_value::<WorkflowPhaseUsageDto>(encoded).unwrap(),
            usage
        );
        let quiet: WorkflowPhaseUsageDto = serde_json::from_str(r#"{"phase":"verify"}"#).unwrap();
        assert_eq!(quiet.tokens, 0);
        assert_eq!(quiet.cost_usd, 0.0);

        // The run snapshot and the durable-run history both carry the list
        // additively: an older payload omits it and still loads.
        let run: WorkflowRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"completed","phase_usage":[{"phase":"scan","tokens":1200,"cost_usd":0.12}]}"#,
        )
        .unwrap();
        assert_eq!(run.phase_usage.len(), 1);
        assert_eq!(run.phase_usage[0].phase, "scan");
        let encoded = serde_json::to_value(&run).unwrap();
        assert_eq!(encoded["phase_usage"][0]["tokens"], 1200);
        assert_eq!(
            serde_json::from_value::<WorkflowRunDto>(encoded).unwrap(),
            run
        );
        let persisted: WorkflowPersistedRunDto = serde_json::from_str(
            r#"{"run_id":"run-1","name":"review","status":"completed","resumable":false,"phase_usage":[{"phase":"scan"}]}"#,
        )
        .unwrap();
        assert_eq!(persisted.phase_usage[0].phase, "scan");
        assert_eq!(persisted.phase_usage[0].tokens, 0);

        // The terminal `workflow_finished` event carries the same additive
        // list. An older payload omits it and loads with an empty vector.
        let finished = workflow_finished(WorkflowStatus::Completed, None);
        let encoded = serde_json::to_value(&finished).unwrap();
        assert!(encoded.get("phase_usage").is_none());
        let with_usage = WorkflowFinishedDto {
            phase_usage: vec![usage],
            ..finished
        };
        let encoded = serde_json::to_value(&with_usage).unwrap();
        assert_eq!(encoded["phase_usage"][0]["phase"], "scan");
        assert_eq!(encoded["phase_usage"][0]["tokens"], 1200);
        let decoded: WorkflowFinishedDto = serde_json::from_value(encoded).unwrap();
        assert_eq!(decoded, with_usage);
        let older: WorkflowFinishedDto = serde_json::from_str(
            r#"{"run_id":"run-1","request_id":"request-1","status":"completed","tokens":1200,"cost_usd":0.12,"max_cost_usd":5.0}"#,
        )
        .unwrap();
        assert!(older.phase_usage.is_empty());
    }

    #[test]
    fn p9b_plan_and_todo_wire_is_additive_and_round_trips() {
        // A plan approval card carries the steps where the user decides.
        let card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: ApprovalId::new("approval-1").unwrap(),
            tool_name: "exit_plan_mode".into(),
            path_or_command: "Make the change".into(),
            diff_or_input: None,
            workflow: None,
            plan: Some(PlanApprovalDto {
                summary: Some("Make the change".into()),
                steps: vec!["Inspect".into(), "Write".into()],
            }),
            prompt: None,
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let json = serde_json::to_string(&FrontendEvent::ApprovalNeeded(card.clone())).unwrap();
        assert!(json.contains("\"plan\""));
        assert!(!json.contains("\"workflow\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&json).unwrap(),
            FrontendEvent::ApprovalNeeded(card)
        );

        // A question prompt is additive too: it rides the same card and the
        // same single-use decision route, and its answer is a resolution.
        let question_card = ApprovalNeededDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            approval_id: ApprovalId::new("approval-1").unwrap(),
            tool_name: "ask_user_question".into(),
            path_or_command: "Which file?".into(),
            diff_or_input: None,
            workflow: None,
            plan: None,
            prompt: Some(DecisionPromptDto::Question {
                header: None,
                question: "Which file?".into(),
                options: vec![QuestionPromptOptionDto {
                    id: "src/a.rs".into(),
                    label: "src/a.rs".into(),
                    description: Some("left".into()),
                }],
                allow_free_text: true,
                free_text_placeholder: None,
            }),
            subagent_id: None,
            risk: None,
            action_class: None,
            question_timeout: None,
            risk_reasons: Vec::new(),
        };
        let question_json =
            serde_json::to_string(&FrontendEvent::ApprovalNeeded(question_card.clone())).unwrap();
        assert!(question_json.contains("\"prompt\""));
        assert!(!question_json.contains("\"workflow\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&question_json).unwrap(),
            FrontendEvent::ApprovalNeeded(question_card)
        );

        // Pre-9b approval_needed JSON still loads with no plan.
        let legacy: FrontendEvent = serde_json::from_str(
            r#"{"type":"approval_needed","payload":{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","approval_id":"approval-1","tool_name":"write_file","path_or_command":"a.rs"}}"#,
        )
        .unwrap();
        match legacy {
            FrontendEvent::ApprovalNeeded(dto) => assert!(dto.plan.is_none()),
            other => panic!("expected an approval card, got {other:?}"),
        }

        // The two live events and the revise decision round-trip.
        let plan_state = FrontendEvent::PlanStateChanged(PlanStateDto {
            session_id: sid("session-1"),
            phase: PlanPhaseDto::Planning,
            plan: None,
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&plan_state).unwrap())
                .unwrap(),
            plan_state
        );
        let todos = FrontendEvent::TodosChanged(TodosDto {
            session_id: sid("session-1"),
            todos: vec![TodoDto {
                id: "todo-1".into(),
                title: "Inspect".into(),
                status: TodoStatusDto::InProgress,
                active_form: None,
                updated_at: 0,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&todos).unwrap()).unwrap(),
            todos
        );
        assert_eq!(
            serde_json::to_string(&DecisionDto::Revise).unwrap(),
            "\"revise\""
        );

        // A pre-9b session snapshot hydrates as executing with no plan and
        // no todos.
        let session: SessionDto = serde_json::from_str(
            r#"{"session_id":"session-1","title":"Old","message_ids":[],"active":false}"#,
        )
        .unwrap();
        assert_eq!(session.plan_phase, PlanPhaseDto::Executing);
        assert!(session.plan.is_none());
        assert!(session.todos.is_empty());
    }

    #[test]
    fn p8_workflow_event_order_validation_still_passes() {
        let event = EventEnvelope {
            protocol_version: PROTOCOL_VERSION,
            workspace_id: None,
            core_instance_id: cid("core-1"),
            sequence: 9,
            request_id: Some(rid("request-1")),
            session_id: None,
            payload: FrontendEvent::WorkflowFinished(workflow_finished(
                WorkflowStatus::Stopped,
                None,
            )),
        };
        assert!(validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(8)).is_ok());
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(7)),
            Err(EventValidationError::SequenceGap { .. })
        ));
        assert!(matches!(
            validate_event_order(&event, PROTOCOL_VERSION, &cid("core-1"), Some(9)),
            Err(EventValidationError::StaleSequence { .. })
        ));
    }

    #[test]
    fn p2_buffer_conflict_events_and_commands_keep_their_wire_names() {
        let conflict = FrontendEvent::BufferConflict(BufferConflictDto {
            buffer_id: bid("buffer-1"),
            path: WorkspacePath::new("src/main.rs").unwrap(),
        });
        let json = serde_json::to_value(&conflict).unwrap();
        assert_eq!(json["type"], "buffer_conflict");
        assert_eq!(json["payload"]["buffer_id"], "buffer-1");
        assert_eq!(json["payload"]["path"], "src/main.rs");

        let cleared = FrontendEvent::BufferConflictCleared(BufferConflictClearedDto {
            buffer_id: bid("buffer-1"),
            path: WorkspacePath::new("src/main.rs").unwrap(),
        });
        let json = serde_json::to_value(&cleared).unwrap();
        assert_eq!(json["type"], "buffer_conflict_cleared");

        for (command, name) in [
            (
                FrontendCommand::ReloadBufferFromDisk {
                    buffer_id: bid("buffer-1"),
                },
                "reload_buffer_from_disk",
            ),
            (
                FrontendCommand::KeepBufferEdits {
                    buffer_id: bid("buffer-1"),
                },
                "keep_buffer_edits",
            ),
        ] {
            let json = serde_json::to_value(&command).unwrap();
            assert_eq!(json["type"], name);
            assert_eq!(json["payload"]["buffer_id"], "buffer-1");
        }
    }

    #[test]
    fn terminal_command_wire_shapes_are_stable() {
        assert_command_wire(
            FrontendCommand::TerminalCreate {
                request_id: rid("request-1"),
                cols: 120,
                rows: 32,
            },
            r#"{"type":"terminal_create","payload":{"request_id":"request-1","cols":120,"rows":32}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalInput {
                terminal_id: "terminal-1".into(),
                data: "ls\r".into(),
            },
            r#"{"type":"terminal_input","payload":{"terminal_id":"terminal-1","data":"ls\r"}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalResize {
                terminal_id: "terminal-1".into(),
                cols: 80,
                rows: 24,
            },
            r#"{"type":"terminal_resize","payload":{"terminal_id":"terminal-1","cols":80,"rows":24}}"#,
        );
        assert_command_wire(
            FrontendCommand::TerminalClose {
                terminal_id: "terminal-1".into(),
            },
            r#"{"type":"terminal_close","payload":{"terminal_id":"terminal-1"}}"#,
        );
    }

    #[test]
    fn terminal_event_wire_shapes_are_stable() {
        assert_event_wire(
            FrontendEvent::TerminalCreated(TerminalCreatedDto {
                terminal_id: "terminal-1".into(),
                shell: "pwsh".into(),
                cwd: r"C:\work\repo".into(),
            }),
            r#"{"type":"terminal_created","payload":{"terminal_id":"terminal-1","shell":"pwsh","cwd":"C:\\work\\repo"}}"#,
        );
        assert_event_wire(
            FrontendEvent::TerminalOutput(TerminalOutputDto {
                terminal_id: "terminal-1".into(),
                data: "hello\r\n".into(),
            }),
            r#"{"type":"terminal_output","payload":{"terminal_id":"terminal-1","data":"hello\r\n"}}"#,
        );
        assert_event_wire(
            FrontendEvent::TerminalExited(TerminalExitedDto {
                terminal_id: "terminal-1".into(),
                code: 7,
            }),
            r#"{"type":"terminal_exited","payload":{"terminal_id":"terminal-1","code":7}}"#,
        );
    }

    #[test]
    fn terminal_create_ignores_a_smuggled_cwd_field() {
        // There is no `cwd` on the wire. An extra field must not become one:
        // serde ignores it, so the backend still roots the session at the
        // workspace and a hostile payload cannot steer the shell elsewhere.
        let parsed: FrontendCommand = serde_json::from_str(
            r#"{"type":"terminal_create","payload":{"request_id":"request-1","cols":80,"rows":24,"cwd":"C:\\Windows","shell":"cmd.exe"}}"#,
        )
        .unwrap();
        let FrontendCommand::TerminalCreate {
            request_id,
            cols,
            rows,
        } = parsed
        else {
            panic!("expected a terminal create command");
        };
        assert_eq!(request_id, rid("request-1"));
        assert_eq!((cols, rows), (80, 24));
    }

    #[test]
    fn model_dto_defaults_absent_tool_capability_to_unknown() {
        let legacy: ModelDto =
            serde_json::from_str(r#"{"id":"m1","display_name":"Model 1","available":true}"#)
                .unwrap();
        assert_eq!(legacy.tool_capability, ToolCapabilityDto::Unknown);

        let modern: ModelDto = serde_json::from_str(
            r#"{"id":"m2","display_name":"Model 2","available":true,"tool_capability":"supported"}"#,
        )
        .unwrap();
        assert_eq!(modern.tool_capability, ToolCapabilityDto::Supported);
    }

    #[test]
    fn stage3_agent_modes_aliases_and_wire_dtos_round_trip() {
        assert_eq!(
            serde_json::from_str::<AgentModeDto>(r#""explore""#).unwrap(),
            AgentModeDto::ReadOnly
        );
        for legacy_review in [
            r#""execute""#,
            r#""ask""#,
            r#""ask_before_changes""#,
            r#""default""#,
        ] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_review).unwrap(),
                AgentModeDto::Review,
                "legacy review alias {legacy_review}"
            );
        }
        for legacy_auto in [r#""auto_edit""#, r#""accept_edits""#, r#""auto_edits""#] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_auto).unwrap(),
                AgentModeDto::Auto,
                "legacy auto alias {legacy_auto}"
            );
        }
        for legacy_autopilot in [r#""full_access""#, r#""yolo""#, r#""turbo""#] {
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(legacy_autopilot).unwrap(),
                AgentModeDto::Autopilot,
                "legacy autopilot alias {legacy_autopilot}"
            );
        }
        for (mode, wire) in [
            (AgentModeDto::ReadOnly, r#""read_only""#),
            (AgentModeDto::Review, r#""review""#),
            (AgentModeDto::Auto, r#""auto""#),
            (AgentModeDto::Autopilot, r#""autopilot""#),
        ] {
            let encoded = serde_json::to_string(&mode).unwrap();
            assert_eq!(encoded, wire);
            assert_eq!(
                serde_json::from_str::<AgentModeDto>(&encoded).unwrap(),
                mode
            );
        }

        assert_command_wire(
            FrontendCommand::UndoAgentTurn {
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
            },
            r#"{"type":"undo_agent_turn","payload":{"session_id":"session-1","turn_id":"turn-1"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ReapplyAgentTurn {
                session_id: sid("session-1"),
                turn_id: tid("turn-1"),
            },
            r#"{"type":"reapply_agent_turn","payload":{"session_id":"session-1","turn_id":"turn-1"}}"#,
        );
        assert_command_wire(
            FrontendCommand::RevokeScopedGrant {
                session_id: Some(sid("session-1")),
                action_class: ActionClassDto::FileEdit,
                target_pattern: "src/*".into(),
            },
            r#"{"type":"revoke_scoped_grant","payload":{"session_id":"session-1","action_class":"file_edit","target_pattern":"src/*"}}"#,
        );
        assert_command_wire(
            FrontendCommand::SetQuestionCountdown {
                request_id: rid("request-1"),
                approval_id: aid("approval-1"),
                paused: true,
            },
            r#"{"type":"set_question_countdown","payload":{"request_id":"request-1","approval_id":"approval-1","paused":true}}"#,
        );

        let trace = FrontendEvent::DecisionTrace(DecisionTraceDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            call_id: "call_1".into(),
            trace_id: "trace-1".into(),
            action_id: "edit_file".into(),
            risk: RiskLevelDto::Medium,
            phase: DecisionPhaseDto::Verified,
            selected_tier: ExecutionTierDto::Tier1Deterministic,
            candidate_tiers: vec![ExecutionTierDto::Tier1Deterministic],
            provider_id: None,
            model_id: None,
            hop_count: 0,
            privacy_blocked_cloud: false,
            reason_code: "auto_edit_checkpointed".into(),
            calibrated_threshold: None,
            raw_confidence: None,
            fsm_path: vec![
                DecisionPhaseDto::Snapshotted,
                DecisionPhaseDto::Routed,
                DecisionPhaseDto::Verified,
            ],
            candidate_providers: vec![],
            candidate_probabilities: vec![],
            evidence_items: vec![],
            validation_errors: vec![],
            estimated_cost_usd: None,
            latency_ms: Some(2),
            risk_reasons: Vec::new(),
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&trace).unwrap()).unwrap(),
            trace
        );

        let checkpoint = FrontendEvent::TurnCheckpointUpdated(TurnCheckpointSummaryDto {
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            created_at_ms: 12345,
            files: vec![TurnCheckpointFileDto {
                path: "src/lib.rs".into(),
                existed_before: true,
                existed_after: true,
            }],
            undone: false,
            conflicts: vec![],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&checkpoint).unwrap())
                .unwrap(),
            checkpoint
        );

        let grants = FrontendEvent::ScopedGrantsChanged(ScopedGrantsChangedDto {
            session_id: Some(sid("session-1")),
            grants: vec![ScopedGrantDto {
                action_class: ActionClassDto::FileEdit,
                target_pattern: "src/lib.rs".into(),
                decision: GrantDecisionDto::AllowSession,
                max_risk: RiskLevelDto::Medium,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&grants).unwrap())
                .unwrap(),
            grants
        );

        let rules = FrontendEvent::RulesLoaded(RulesLoadedDto {
            session_id: Some(sid("session-1")),
            workspace_trusted: false,
            sources: vec![RuleSourceDto {
                path: "AGENTS.md".into(),
                scope: RuleScopeDto::Workspace,
                active: false,
                inactive_reason: Some("workspace_untrusted".into()),
                digest: None,
            }],
        });
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&rules).unwrap()).unwrap(),
            rules
        );
    }

    #[test]
    fn stage4_decision_commands_events_and_policy_blocked_wire_shapes() {
        let blocked = ToolResultDto {
            request_id: rid("request-1"),
            session_id: sid("session-1"),
            turn_id: tid("turn-1"),
            call_id: "call_1".into(),
            result_summary: "rejected by policy (workspace_untrusted)".into(),
            is_err: true,
            policy_blocked: true,
        };
        let blocked_json = serde_json::to_string(&blocked).unwrap();
        assert!(blocked_json.contains(r#""policy_blocked":true"#));
        assert_eq!(
            serde_json::from_str::<ToolResultDto>(&blocked_json).unwrap(),
            blocked
        );

        let legacy_tool_result: ToolResultDto = serde_json::from_str(
            r#"{"request_id":"request-1","session_id":"session-1","turn_id":"turn-1","call_id":"call_1","result_summary":"ok","is_err":false}"#,
        )
        .unwrap();
        assert!(!legacy_tool_result.policy_blocked);

        let bottom: SurfaceId = serde_json::from_str(r#""decisions""#).unwrap();
        assert_eq!(bottom, SurfaceId::Decisions);
        let layout: LayoutDto = serde_json::from_str(r#"{"bottom_view":"decisions"}"#).unwrap();
        assert_eq!(layout.bottom_view, SurfaceId::Decisions);

        assert_command_wire(
            FrontendCommand::InstallLaya {
                profile: LayaProfileDto::Recommended,
            },
            r#"{"type":"install_laya","payload":{"profile":"recommended"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ProbeLayaHardware,
            r#"{"type":"probe_laya_hardware"}"#,
        );
        assert_command_wire(
            FrontendCommand::SetDecisionProviderKey {
                provider: DecisionProviderKindDto::Gemini,
                api_key: "key-redacted".into(),
            },
            r#"{"type":"set_decision_provider_key","payload":{"provider":"gemini","api_key":"key-redacted"}}"#,
        );
    }

    #[test]
    fn card_w1_reasoning_task_session_and_image_wire_contracts() {
        let model: ModelDto = serde_json::from_str(
            r#"{
                "id": "claude-opus-4-6",
                "display_name": "Claude Opus 4.6",
                "available": true,
                "tool_capability": "supported",
                "reasoning_capability": {
                    "kind": "levels",
                    "supported_levels": ["low", "medium", "high", "xhigh", "max"],
                    "default_level": "medium",
                    "mandatory": false,
                    "supports_custom_passthrough": false
                },
                "supports_vision": true
            }"#,
        )
        .unwrap();
        assert_eq!(model.reasoning_capability.kind, ReasoningKindDto::Levels);
        assert_eq!(
            model.reasoning_capability.supported_levels,
            vec!["low", "medium", "high", "xhigh", "max"]
        );
        assert!(model.supports_vision);

        assert_command_wire(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: sid("session-1"),
                effort: Some("xhigh".into()),
            },
            r#"{"type":"set_session_reasoning_effort","payload":{"session_id":"session-1","effort":"xhigh"}}"#,
        );
        assert_command_wire(
            FrontendCommand::SetSessionPinned {
                session_id: sid("session-1"),
                pinned: true,
            },
            r#"{"type":"set_session_pinned","payload":{"session_id":"session-1","pinned":true}}"#,
        );
        assert_command_wire(
            FrontendCommand::ToggleSessionTask {
                session_id: sid("session-1"),
                task_id: "todo-1".into(),
                status: TodoStatusDto::Blocked,
            },
            r#"{"type":"toggle_session_task","payload":{"session_id":"session-1","task_id":"todo-1","status":"blocked"}}"#,
        );
        assert_command_wire(
            FrontendCommand::MutateSessionTasks {
                session_id: sid("session-1"),
                op: TaskMutationOp::Add {
                    title: "Verify build".into(),
                    active_form: Some("Verifying build".into()),
                },
            },
            r#"{"type":"mutate_session_tasks","payload":{"session_id":"session-1","op":{"kind":"add","title":"Verify build","active_form":"Verifying build"}}}"#,
        );

        let image_att = AttachmentDto {
            path: None,
            kind: AttachmentKindDto::Image,
            selection: None,
            label: None,
            mime_type: Some("image/png".into()),
            data_base64: Some("iVBORw0KGgo=".into()),
            name: Some("screenshot.png".into()),
            width: Some(128),
            height: Some(64),
        };
        let debug = format!("{image_att:?}");
        assert!(!debug.contains("iVBORw0KGgo="));
        assert!(debug.contains("[image: image/png,"));
    }

    #[test]
    fn card_m1_model_metadata_and_harness_command_wire_contracts() {
        let legacy: ModelDto =
            serde_json::from_str(r#"{"id":"legacy","display_name":"Legacy","available":true}"#)
                .unwrap();
        assert_eq!(legacy.tool_support_status, ToolSupportStatusDto::Unverified);
        assert_eq!(legacy.model_category, ModelCategoryDto::Chat);
        assert_eq!(legacy.context_window, None);

        let modern: ModelDto = serde_json::from_str(
            r#"{
                "id": "nvidia/nv-embedqa-e5-v5",
                "display_name": "NV EmbedQA",
                "available": true,
                "tool_capability": "unsupported",
                "tool_support_status": "unsupported",
                "model_category": "embedding",
                "context_window": 512
            }"#,
        )
        .unwrap();
        assert_eq!(
            modern.tool_support_status,
            ToolSupportStatusDto::Unsupported
        );
        assert_eq!(modern.model_category, ModelCategoryDto::Embedding);
        assert_eq!(modern.context_window, Some(512));

        assert_command_wire(
            FrontendCommand::SetProviderEnabledModels {
                provider_id: "openrouter".into(),
                model_ids: vec!["z-ai/glm-5.3-flash".into()],
            },
            r#"{"type":"set_provider_enabled_models","payload":{"provider_id":"openrouter","model_ids":["z-ai/glm-5.3-flash"]}}"#,
        );
        assert_command_wire(
            FrontendCommand::AddCustomProviderModel {
                provider_id: "custom".into(),
                model_id: "nvidia/nemotron-3.5-super".into(),
            },
            r#"{"type":"add_custom_provider_model","payload":{"provider_id":"custom","model_id":"nvidia/nemotron-3.5-super"}}"#,
        );
        assert_command_wire(
            FrontendCommand::RemoveCustomProviderModel {
                provider_id: "custom".into(),
                model_id: "nvidia/nemotron-3.5-super".into(),
            },
            r#"{"type":"remove_custom_provider_model","payload":{"provider_id":"custom","model_id":"nvidia/nemotron-3.5-super"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ProbeModelToolSupport {
                provider_id: "custom".into(),
                model_id: "acme/custom-chat".into(),
            },
            r#"{"type":"probe_model_tool_support","payload":{"provider_id":"custom","model_id":"acme/custom-chat"}}"#,
        );
    }

    #[test]
    fn pass_h1_project_scratch_and_handoff_wire_contracts() {
        assert_command_wire(
            FrontendCommand::SelectProject {
                path: "E:/Projects/Demo".into(),
            },
            r#"{"type":"select_project","payload":{"path":"E:/Projects/Demo"}}"#,
        );
        assert_command_wire(
            FrontendCommand::ClearActiveProject,
            r#"{"type":"clear_active_project"}"#,
        );
        assert_command_wire(
            FrontendCommand::HandoffSessionModel {
                session_id: sid("session-1"),
                target_model_id: "anthropic/claude-sonnet-4".into(),
                compact: true,
            },
            r#"{"type":"handoff_session_model","payload":{"session_id":"session-1","target_model_id":"anthropic/claude-sonnet-4","compact":true}}"#,
        );

        let handoff = ModelHandoffEventDto {
            from_model_id: "deepseek/deepseek-r1".into(),
            to_model_id: "anthropic/claude-sonnet-4".into(),
            mode: ModelHandoffModeDto::Compacted,
            estimated_tokens: 96_000,
            timestamp: 1_700_000_000_000,
            summary: Some("## Goal\nContinue cleanly".into()),
        };
        let encoded = serde_json::to_string(&handoff).unwrap();
        assert_eq!(
            serde_json::from_str::<ModelHandoffEventDto>(&encoded).unwrap(),
            handoff
        );

        // Pre-H1 SessionDto without new fields deserializes with Scratch / empty defaults.
        let legacy_session: SessionDto = serde_json::from_str(
            r#"{"session_id":"session-1","title":"Old","message_ids":[],"active":false}"#,
        )
        .unwrap();
        assert_eq!(legacy_session.project_path, None);
        assert_eq!(legacy_session.project_name, None);
        assert!(legacy_session.handoff_events.is_empty());
    }

    #[test]
    fn message_dto_image_attachments_round_trip_and_redact_debug() {
        let msg = MessageDto {
            message_id: MessageId::new("msg-1").unwrap(),
            session_id: sid("session-1"),
            role: MessageRole::User,
            text: "Inspect this screenshot".into(),
            model_id: None,
            images: vec![MessageImageAttachmentDto {
                id: "img-1".into(),
                name: Some("clip.png".into()),
                mime_type: "image/png".into(),
                width: Some(1280),
                height: Some(720),
                size_bytes: 8,
                preview_data_url: "data:image/png;base64,iVBORw0KGgo=".into(),
            }],
            context_mentions: vec![],
        };
        let debug = format!("{msg:?}");
        assert!(!debug.contains("iVBORw0KGgo="));
        assert!(debug.contains("[image: image/png, 8B]"));

        let encoded = serde_json::to_string(&msg).unwrap();
        let decoded: MessageDto = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, msg);

        // Legacy MessageDto without images deserializes cleanly.
        let legacy: MessageDto = serde_json::from_str(
            r#"{"message_id":"msg-0","session_id":"session-1","role":"user","text":"hi"}"#,
        )
        .unwrap();
        assert!(legacy.images.is_empty());
    }

    #[test]
    fn phase1a_startup_mode_and_window_commands_round_trip() {
        assert_eq!(StartupMode::default(), StartupMode::EditorSplit);
        for (mode, wire) in [
            (StartupMode::AgentsStandalone, r#""agents_standalone""#),
            (StartupMode::EditorOnly, r#""editor_only""#),
            (StartupMode::EditorSplit, r#""editor_split""#),
            (StartupMode::Both, r#""both""#),
            (StartupMode::RestoreLast, r#""restore_last""#),
        ] {
            assert_eq!(serde_json::to_string(&mode).unwrap(), wire);
            assert_eq!(serde_json::from_str::<StartupMode>(wire).unwrap(), mode);
        }

        let legacy_view: SettingsViewDto =
            serde_json::from_str(r#"{"reduced_motion":false,"theme":"skarn-dark"}"#)
                .expect("legacy SettingsViewDto without startup_mode parses");
        assert_eq!(legacy_view.startup_mode, StartupMode::EditorSplit);
        let patch_both: SettingsPatchDto =
            serde_json::from_str(r#"{"startup_mode":"both"}"#).expect("startup_mode patch parses");
        assert_eq!(patch_both.startup_mode, Some(StartupMode::Both));

        let open_editor = FrontendCommand::OpenEditorWindow {
            project_path: Some("E:/repo".into()),
            file_path: Some("src/main.rs".into()),
        };
        let open_json = serde_json::to_string(&open_editor).unwrap();
        assert_eq!(
            open_json,
            r#"{"type":"open_editor_window","payload":{"project_path":"E:/repo","file_path":"src/main.rs"}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&open_json).unwrap(),
            open_editor
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(
                r#"{"type":"open_editor_window","payload":{}}"#
            )
            .unwrap(),
            FrontendCommand::OpenEditorWindow {
                project_path: None,
                file_path: None,
            }
        );

        let set_mode = FrontendCommand::SetStartupMode {
            mode: StartupMode::RestoreLast,
        };
        let mode_json = serde_json::to_string(&set_mode).unwrap();
        assert_eq!(
            mode_json,
            r#"{"type":"set_startup_mode","payload":{"mode":"restore_last"}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&mode_json).unwrap(),
            set_mode
        );

        let set_tray = FrontendCommand::SetKeepRunningInTray { enabled: true };
        let tray_json = serde_json::to_string(&set_tray).unwrap();
        assert_eq!(
            tray_json,
            r#"{"type":"set_keep_running_in_tray","payload":{"enabled":true}}"#
        );
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&tray_json).unwrap(),
            set_tray
        );

        let mut boot_val = serde_json::to_value(sample()).unwrap();
        let obj = boot_val.as_object_mut().unwrap();
        obj.remove("startup_mode");
        obj.remove("last_active_surface");
        obj.remove("keep_running_in_tray");
        let parsed_boot: BootstrapState = serde_json::from_value(boot_val).unwrap();
        assert_eq!(parsed_boot.startup_mode, StartupMode::EditorSplit);
        assert_eq!(parsed_boot.last_active_surface, "editor");
        assert!(!parsed_boot.keep_running_in_tray);
    }

    #[test]
    fn context_window_usage_dto_defaults_and_round_trips() {
        let legacy: ContextWindowUsageDto = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.used_tokens, 0);
        assert_eq!(legacy.context_window, 0);
        assert!((legacy.compaction_threshold_ratio - 0.85).abs() < f32::EPSILON);
        assert!(!legacy.is_estimated);

        let full = ContextWindowUsageDto {
            used_tokens: 68_400,
            context_window: 200_000,
            compaction_threshold_ratio: 0.85,
            system_and_tools_tokens: 4_200,
            system_and_rules_tokens: 1_200,
            tools_tokens: 3_000,
            messages_tokens: 61_000,
            attachments_tokens: 3_200,
            is_estimated: false,
        };
        let encoded = serde_json::to_string(&full).unwrap();
        let decoded: ContextWindowUsageDto = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, full);
    }

    #[test]
    fn legacy_v013_session_dtos_default_plane_id_to_native_skarn() {
        let legacy_summary_json = r#"{
            "session_id": "sess-v013",
            "title": "Legacy Session",
            "updated_at": 1700000000000,
            "mode": "ask_before_changes",
            "compacted": false,
            "message_count": 2
        }"#;
        let summary: AgentSessionSummaryDto = serde_json::from_str(legacy_summary_json).unwrap();
        assert_eq!(summary.plane_id, PlaneId::native_skarn());
        assert!(summary.plane_id.is_native_skarn());

        let legacy_live_json = r#"{
            "session_id": "sess-v013",
            "title": "Legacy Live Session",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model_id": "gpt-4o",
            "mode": "ask_before_changes",
            "durable": true,
            "active_request_id": null,
            "active_turn_id": null,
            "state": null,
            "messages": [],
            "timeline": [],
            "approvals": [],
            "plan_phase": "executing",
            "plan": null,
            "todos": [],
            "queue": [],
            "subagents": []
        }"#;
        let live: AgentSessionLiveDto = serde_json::from_str(legacy_live_json).unwrap();
        assert_eq!(live.plane_id, PlaneId::native_skarn());

        let unknown_kind: PlaneKind = serde_json::from_str(r#""future_acp_plane""#).unwrap();
        assert_eq!(unknown_kind, PlaneKind::Unknown);

        let desc = PlaneDescriptor::native_skarn();
        let encoded = serde_json::to_string(&desc).unwrap();
        let decoded: PlaneDescriptor = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, desc);
        assert_eq!(decoded.kind, PlaneKind::NativeSkarn);
        assert!(decoded.available);
        assert!(decoded.capabilities.streaming);
        assert!(decoded.capabilities.checkpoints);
        assert!(decoded.capabilities.approvals);
        assert!(decoded.capabilities.vision);
        assert!(decoded.capabilities.worktrees);
    }

    #[test]
    fn legacy_v013_session_dtos_default_to_direct_workspace_isolation() {
        let legacy_summary_json = r#"{
            "session_id": "sess-v013-wt",
            "title": "Legacy Summary",
            "updated_at": 1700000000000,
            "mode": "ask_before_changes",
            "compacted": false,
            "message_count": 0,
            "project_path": "E:/repo"
        }"#;
        let summary: AgentSessionSummaryDto = serde_json::from_str(legacy_summary_json).unwrap();
        assert_eq!(summary.workspace_isolation, WorkspaceIsolation::Direct);
        assert_eq!(summary.worktree_path, None);
        assert_eq!(summary.worktree_branch, None);
        assert_eq!(summary.base_repo_root, None);
        assert_eq!(summary.effective_workspace_root(), Some("E:/repo"));

        let legacy_live_json = r#"{
            "session_id": "sess-v013-wt",
            "title": "Legacy Live",
            "created_at": 1700000000000,
            "updated_at": 1700000001000,
            "model_id": "gpt-4o",
            "mode": "ask_before_changes",
            "durable": true,
            "active_request_id": null,
            "active_turn_id": null,
            "state": null,
            "messages": [],
            "timeline": [],
            "approvals": [],
            "plan_phase": "executing",
            "plan": null,
            "todos": [],
            "queue": [],
            "subagents": [],
            "project_path": "E:/repo"
        }"#;
        let live: AgentSessionLiveDto = serde_json::from_str(legacy_live_json).unwrap();
        assert!(live.workspace_isolation == WorkspaceIsolation::Direct);
        assert_eq!(live.worktree_path, None);
        assert_eq!(live.worktree_branch, None);
        assert_eq!(live.base_repo_root, None);
        assert_eq!(live.effective_workspace_root(), Some("E:/repo"));

        let mut isolated = live;
        isolated.workspace_isolation = WorkspaceIsolation::Worktree;
        isolated.worktree_path = Some("C:/data/worktrees/abc/s1".into());
        isolated.worktree_branch = Some("skarn/s1".into());
        isolated.base_repo_root = Some("E:/repo".into());
        assert_eq!(
            isolated.effective_workspace_root(),
            Some("C:/data/worktrees/abc/s1")
        );
    }

    #[test]
    fn v020_pr3_plane_kinds_constants_and_set_session_plane_serde() {
        assert_eq!(CLAUDE_AGENT_PLANE_ID, "claude_agent_cli");
        assert_eq!(CODEX_APP_SERVER_PLANE_ID, "codex_app_server");
        assert_eq!(ANTIGRAVITY_ACP_PLANE_ID, "antigravity_acp");
        assert_eq!(GEMINI_CLI_ACP_PLANE_ID, "gemini_cli_acp");

        assert_eq!(PlaneId::claude_agent_cli().as_str(), CLAUDE_AGENT_PLANE_ID);
        assert_eq!(
            PlaneId::codex_app_server().as_str(),
            CODEX_APP_SERVER_PLANE_ID
        );
        assert_eq!(
            PlaneId::antigravity_acp().as_str(),
            ANTIGRAVITY_ACP_PLANE_ID
        );
        assert_eq!(PlaneId::gemini_cli_acp().as_str(), GEMINI_CLI_ACP_PLANE_ID);

        for (kind, wire) in [
            (PlaneKind::NativeSkarn, r#""native_skarn""#),
            (PlaneKind::ClaudeAgentCli, r#""claude_agent_cli""#),
            (PlaneKind::CodexAppServer, r#""codex_app_server""#),
            (PlaneKind::AntigravityAcp, r#""antigravity_acp""#),
            (PlaneKind::GeminiCliAcp, r#""gemini_cli_acp""#),
            (PlaneKind::CustomAcp, r#""custom_acp""#),
        ] {
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, wire);
            let decoded: PlaneKind = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, kind);
        }

        let cmd = FrontendCommand::SetSessionPlane {
            session_id: SessionId::new("sess-1").unwrap(),
            plane_id: PlaneId::antigravity_acp(),
        };
        let encoded = serde_json::to_string(&cmd).unwrap();
        let decoded: FrontendCommand = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn plane_usage_dtos_command_event_and_bootstrap_round_trip() {
        let win_5h = UsageWindowDto::new(
            UsageWindowKind::FiveHour,
            "5h",
            142.5, // clamped to 100.0
            Some(1_766_920_800),
            Some("allowed".into()),
        );
        assert_eq!(win_5h.remaining_percent, 100.0);

        let win_nan = UsageWindowDto::new(UsageWindowKind::Weekly, "7d", f32::NAN, None, None);
        assert_eq!(win_nan.remaining_percent, 0.0);

        let snap = PlaneUsageSnapshotDto {
            plane_id: PlaneId::codex_app_server(),
            status: PlaneUsageStatus::Available,
            groups: vec![UsageGroupDto {
                name: None,
                windows: vec![
                    UsageWindowDto::new(
                        UsageWindowKind::FiveHour,
                        "5h",
                        18.5,
                        Some(1_766_920_800),
                        None,
                    ),
                    UsageWindowDto::new(
                        UsageWindowKind::Weekly,
                        "7d",
                        84.0,
                        Some(1_767_400_000),
                        None,
                    ),
                ],
            }],
            credits_label: Some("120.5".into()),
            plan_label: Some("plus".into()),
            updated_at_epoch_secs: Some(1_766_910_000),
            note: None,
        };
        assert_eq!(
            snap.lowest_window().map(|w| w.kind),
            Some(UsageWindowKind::FiveHour)
        );

        let cmd = FrontendCommand::RefreshPlaneUsage {
            plane_id: PlaneId::antigravity_acp(),
        };
        let cmd_json = serde_json::to_string(&cmd).unwrap();
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&cmd_json).unwrap(),
            cmd
        );

        let ev = FrontendEvent::PlaneUsageUpdated {
            snapshot: snap.clone(),
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&ev_json).unwrap(), ev);

        // Backward compat: omitting `plane_usage` from legacy bootstrap JSON defaults to empty map.
        let mut bs = sample();
        bs.plane_usage.insert(snap.plane_id.clone(), snap);
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_usage").is_some());
        val.as_object_mut().unwrap().remove("plane_usage");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_usage.is_empty());
    }

    #[test]
    fn plane_launch_state_round_trips_and_omits_when_none() {
        let state = PlaneLaunchStateDto {
            plane_id: PlaneId::codex_app_server(),
            stage: PlaneLaunchStage::OpeningSession,
            started_at_ms: 1_766_910_000_000,
        };
        let ev = FrontendEvent::PlaneLaunchStateChanged {
            session_id: SessionId::new("sess_launch").unwrap(),
            request_id: Some(RequestId::new("req_launch").unwrap()),
            launch_state: Some(state.clone()),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("opening_session"));
        assert_eq!(serde_json::from_str::<FrontendEvent>(&json).unwrap(), ev);

        let clear = FrontendEvent::PlaneLaunchStateChanged {
            session_id: SessionId::new("sess_launch").unwrap(),
            request_id: None,
            launch_state: None,
        };
        let clear_json = serde_json::to_string(&clear).unwrap();
        assert!(!clear_json.contains("\"launch_state\""));
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&clear_json).unwrap(),
            clear
        );
    }

    #[test]
    fn plane_update_dtos_commands_event_and_bootstrap_round_trip() {
        let info = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: Some("1.6.4".into()),
            state: PlaneUpdateState::UpdateAvailable,
            can_self_update: true,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: Some(1_766_910_000),
            auth_state: PlaneAuthState::Authenticated,
            available_models: vec![PlaneModelOptionDto {
                id: "gemini-4-hydrogen-high".into(),
                display_name: "Gemini 4 Hydrogen".into(),
                description: None,
                base_id: Some("gemini-4-hydrogen".into()),
                effort: Some("high".into()),
                supported_efforts: Vec::new(),
                default_effort: None,
            }],
            slash_commands: Vec::new(),
            account_label: Some("alice@example.com (Google OAuth)".into()),
            models_refreshing: false,
            last_refresh_status: Some("Loaded 1 model".into()),
            login_flow: None,
        };
        let info_json = serde_json::to_string(&info).unwrap();
        assert!(info_json.contains("update_available"));
        assert_eq!(
            serde_json::from_str::<PlaneUpdateInfoDto>(&info_json).unwrap(),
            info
        );

        let check_cmd = FrontendCommand::CheckPlaneUpdates;
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&check_cmd).unwrap())
                .unwrap(),
            check_cmd
        );

        let upd_cmd = FrontendCommand::UpdatePlaneCli {
            plane_id: PlaneId::claude_agent_cli(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&upd_cmd).unwrap())
                .unwrap(),
            upd_cmd
        );

        let mut updates = BTreeMap::new();
        updates.insert(info.plane_id.clone(), info.clone());
        let ev = FrontendEvent::PlaneUpdatesChanged {
            updates: updates.clone(),
        };
        let ev_json = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<FrontendEvent>(&ev_json).unwrap(), ev);

        // Backward compat: omitting `plane_updates` from legacy bootstrap JSON defaults to empty map.
        let mut bs = sample();
        bs.plane_updates = updates;
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_updates").is_some());
        val.as_object_mut().unwrap().remove("plane_updates");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_updates.is_empty());

        for state in [
            PlaneUpdateState::Unknown,
            PlaneUpdateState::Checking,
            PlaneUpdateState::UpToDate,
            PlaneUpdateState::UpdateAvailable,
            PlaneUpdateState::Updating,
            PlaneUpdateState::Updated,
            PlaneUpdateState::ManualRequired,
            PlaneUpdateState::Failed,
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneUpdateState>(&encoded).unwrap(),
                state
            );
        }
    }

    #[test]
    fn plane_install_dtos_commands_event_and_bootstrap_round_trip() {
        let install_cmd = FrontendCommand::InstallPlaneCli {
            plane_id: PlaneId::codex_app_server(),
            target_dir: Some("X:\\skarn-tools".into()),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&install_cmd).unwrap())
                .unwrap(),
            install_cmd
        );

        let login_cmd = FrontendCommand::LoginPlaneCli {
            plane_id: PlaneId::gemini_cli_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&login_cmd).unwrap())
                .unwrap(),
            login_cmd
        );

        let uninstall_cmd = FrontendCommand::UninstallPlaneCli {
            plane_id: PlaneId::antigravity_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(
                &serde_json::to_string(&uninstall_cmd).unwrap()
            )
            .unwrap(),
            uninstall_cmd
        );

        for state in [
            PlaneInstallState::Idle,
            PlaneInstallState::Installing {
                message: "Installing Codex…".into(),
            },
            PlaneInstallState::Uninstalling {
                message: "Uninstalling Antigravity…".into(),
            },
            PlaneInstallState::Failed {
                error: "npm not found".into(),
                output_snippet: Some("stderr tail".into()),
            },
            PlaneInstallState::Installed {
                resolved_path: "X:\\skarn-tools\\codex\\node_modules\\.bin\\codex.cmd".into(),
            },
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneInstallState>(&encoded).unwrap(),
                state
            );
        }

        let mut installs = BTreeMap::new();
        installs.insert(
            PlaneId::codex_app_server(),
            PlaneInstallState::Installing {
                message: "Installing Codex…".into(),
            },
        );
        let ev = FrontendEvent::PlaneInstallsChanged {
            installs: installs.clone(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&ev).unwrap()).unwrap(),
            ev
        );

        let login_ev = FrontendEvent::PlaneLoginCommandReady {
            plane_id: PlaneId::antigravity_acp(),
            command: "& 'X:\\skarn-tools\\agy\\agy.exe' acp --login".into(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendEvent>(&serde_json::to_string(&login_ev).unwrap())
                .unwrap(),
            login_ev
        );

        let mut bs = sample();
        bs.plane_installs = installs;
        let mut val = serde_json::to_value(&bs).unwrap();
        assert!(val.get("plane_installs").is_some());
        val.as_object_mut().unwrap().remove("plane_installs");
        let decoded: BootstrapState = serde_json::from_value(val).unwrap();
        assert!(decoded.plane_installs.is_empty());
    }

    #[test]
    fn plane_login_flow_state_and_commands_round_trip_and_backward_compat() {
        for state in [
            PlaneLoginFlowState::Idle,
            PlaneLoginFlowState::Starting {
                message: "Starting Antigravity sign-in…".into(),
            },
            PlaneLoginFlowState::AwaitingCode {
                auth_url: "https://example.invalid/oauth".into(),
                message: "Paste authorization code or redirect URL".into(),
            },
            PlaneLoginFlowState::Verifying {
                message: "Completing sign-in & loading models…".into(),
            },
            PlaneLoginFlowState::Failed {
                message: "Sign-in failed".into(),
            },
        ] {
            let encoded = serde_json::to_string(&state).unwrap();
            assert_eq!(
                serde_json::from_str::<PlaneLoginFlowState>(&encoded).unwrap(),
                state
            );
        }
        assert_eq!(PlaneLoginFlowState::default(), PlaneLoginFlowState::Idle);
        assert_eq!(
            serde_json::to_string(&PlaneLoginFlowState::Idle).unwrap(),
            r#"{"state":"idle"}"#
        );

        let info_with_flow = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.3".into()),
            latest_version: None,
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: PlaneAuthState::AuthRequired,
            available_models: Vec::new(),
            slash_commands: Vec::new(),
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: Some(PlaneLoginFlowState::AwaitingCode {
                auth_url: "https://example.invalid/oauth".into(),
                message: "Paste code".into(),
            }),
        };
        let encoded_with = serde_json::to_value(&info_with_flow).unwrap();
        assert!(encoded_with.get("login_flow").is_some());
        assert_eq!(
            serde_json::from_value::<PlaneUpdateInfoDto>(encoded_with.clone()).unwrap(),
            info_with_flow
        );

        // Backward compat: omitting `login_flow` deserializes cleanly to `None`,
        // and `None` is omitted on serialization.
        let mut legacy = encoded_with;
        legacy.as_object_mut().unwrap().remove("login_flow");
        let decoded_legacy: PlaneUpdateInfoDto = serde_json::from_value(legacy).unwrap();
        assert_eq!(decoded_legacy.login_flow, None);
        let reencoded_legacy = serde_json::to_value(&decoded_legacy).unwrap();
        assert!(reencoded_legacy.get("login_flow").is_none());

        let submit_cmd = FrontendCommand::SubmitPlaneLoginCode {
            plane_id: PlaneId::antigravity_acp(),
            code: "test-auth-code-placeholder".into(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&submit_cmd).unwrap())
                .unwrap(),
            submit_cmd
        );

        let cancel_cmd = FrontendCommand::CancelPlaneLogin {
            plane_id: PlaneId::antigravity_acp(),
        };
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&serde_json::to_string(&cancel_cmd).unwrap())
                .unwrap(),
            cancel_cmd
        );
    }

    #[test]
    fn last_execution_plane_and_create_session_options_backward_compat() {
        let legacy_create: FrontendCommand =
            serde_json::from_str(r#"{"type":"create_session","payload":{"isolation":"direct"}}"#)
                .expect("legacy create_session");
        assert_eq!(
            legacy_create,
            FrontendCommand::CreateSession {
                isolation: WorkspaceIsolation::Direct,
                base_ref: None,
                plane_id: None,
                model_id: None,
                reasoning_effort: None,
            }
        );

        let full_create = FrontendCommand::CreateSession {
            isolation: WorkspaceIsolation::Worktree,
            base_ref: Some("main".into()),
            plane_id: Some(PlaneId::antigravity_acp()),
            model_id: Some("gemini-4-hydrogen-high".into()),
            reasoning_effort: Some("high".into()),
        };
        let encoded_create = serde_json::to_string(&full_create).unwrap();
        assert_eq!(
            serde_json::from_str::<FrontendCommand>(&encoded_create).unwrap(),
            full_create
        );

        let empty_patch: SettingsPatchDto = serde_json::from_str("{}").unwrap();
        assert_eq!(empty_patch.last_execution_plane, None);

        let patch = SettingsPatchDto {
            last_execution_plane: Some("antigravity_acp".into()),
            ..Default::default()
        };
        assert_eq!(
            serde_json::from_str::<SettingsPatchDto>(&serde_json::to_string(&patch).unwrap())
                .unwrap(),
            patch
        );

        let mut view = sample().settings;
        view.last_execution_plane = None;
        let view_json = serde_json::to_value(&view).unwrap();
        assert!(view_json.get("last_execution_plane").is_none());
        let decoded_view: SettingsViewDto = serde_json::from_value(view_json).unwrap();
        assert_eq!(decoded_view.last_execution_plane, None);
    }

    #[test]
    fn plane_slash_command_serde_round_trip_and_backward_compat() {
        let cmd = PlaneSlashCommand {
            name: "swarm".into(),
            description: "Run parallel agents on a task.".into(),
            input_hint: Some("<goal>".into()),
        };
        let encoded = serde_json::to_value(&cmd).unwrap();
        assert_eq!(
            serde_json::from_value::<PlaneSlashCommand>(encoded).unwrap(),
            cmd
        );

        let no_hint = PlaneSlashCommand {
            name: "boost".into(),
            description: "Invoke multi-agent orchestrator.".into(),
            input_hint: None,
        };
        let no_hint_val = serde_json::to_value(&no_hint).unwrap();
        assert!(no_hint_val.get("input_hint").is_none());
        assert_eq!(
            serde_json::from_value::<PlaneSlashCommand>(no_hint_val).unwrap(),
            no_hint
        );

        let mut desc = PlaneDescriptor::native_skarn();
        desc.slash_commands = vec![cmd.clone()];
        let desc_json = serde_json::to_value(&desc).unwrap();
        assert!(desc_json.get("slash_commands").is_some());
        let mut legacy_desc = desc_json;
        legacy_desc
            .as_object_mut()
            .unwrap()
            .remove("slash_commands");
        let decoded_desc: PlaneDescriptor = serde_json::from_value(legacy_desc).unwrap();
        assert!(decoded_desc.slash_commands.is_empty());

        let update = PlaneUpdateInfoDto {
            plane_id: PlaneId::antigravity_acp(),
            installed_version: Some("1.6.5".into()),
            latest_version: None,
            state: PlaneUpdateState::UpToDate,
            can_self_update: false,
            manual_command: None,
            message: None,
            checked_at_epoch_secs: None,
            auth_state: PlaneAuthState::Authenticated,
            available_models: Vec::new(),
            slash_commands: vec![cmd],
            account_label: None,
            models_refreshing: false,
            last_refresh_status: None,
            login_flow: None,
        };
        let mut update_json = serde_json::to_value(&update).unwrap();
        assert!(update_json.get("slash_commands").is_some());
        assert_eq!(
            serde_json::from_value::<PlaneUpdateInfoDto>(update_json.clone()).unwrap(),
            update
        );
        update_json
            .as_object_mut()
            .unwrap()
            .remove("slash_commands");
        let decoded_update: PlaneUpdateInfoDto = serde_json::from_value(update_json).unwrap();
        assert!(decoded_update.slash_commands.is_empty());
        assert!(serde_json::to_value(&decoded_update)
            .unwrap()
            .get("slash_commands")
            .is_none());
    }
}
