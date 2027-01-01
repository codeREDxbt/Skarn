use crate::ids::{
    PlaneId, ANTIGRAVITY_ACP_PLANE_ID, CLAUDE_AGENT_PLANE_ID, CODEX_APP_SERVER_PLANE_ID,
    GEMINI_CLI_ACP_PLANE_ID,
};
use serde::{Deserialize, Serialize};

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
