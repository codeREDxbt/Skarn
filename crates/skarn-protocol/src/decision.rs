use crate::ids::{ApprovalId, RequestId, SessionId, TurnId};
use serde::{Deserialize, Serialize};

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
