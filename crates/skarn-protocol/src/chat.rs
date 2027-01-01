use crate::decision::{GrantDecisionDto, RuleSourceDto};
use crate::editor::Selection;
use crate::ids::{MessageId, RequestId, SessionId, TurnId, WorkspacePath};
use crate::layout::ConnectionStatus;
use crate::{default_cost_usd, default_tokens, is_false};
use serde::{Deserialize, Serialize};
use std::fmt;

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
