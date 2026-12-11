// Skarn — Phase Z2 frontend/protocol bridge.
//
// The typed seam between the web shell and the Rust core
// (docs/ui/PHASE_Z2_ARCHITECTURE.md §2.5). Components never hand-assemble a
// RequestEnvelope and never call `invoke` directly; they go through the
// helpers below so every dispatch carries the Z1-era transport validation
// context (protocol version, core epoch, workspace id) and every command
// failure surfaces through one observable error path.
import { invoke } from '@tauri-apps/api/core';
import { listen, type UnlistenFn } from '@tauri-apps/api/event';

export const PROTOCOL_VERSION = 1;

export type Id = string;
export type ConnectionStatus = 'connected' | 'connecting' | 'disconnected';
export type TextPosition = { line: number; utf16_column: number };
export type Selection = { anchor: TextPosition; active: TextPosition; version: number };
export type FileTreeNode = { path: string; name: string; kind: 'directory' | 'file'; children: FileTreeNode[] };
export type Approval = {
  approval_id: Id;
  request_id: Id;
  turn_id: Id;
  session_id: Id;
  summary: string;
  can_approve_all_this_turn: boolean;
  /** Phase 9a additive: a parked question / plan survives a bootstrap replay. */
  decision_prompt?: AgentDecisionPrompt;
  /** Phase 9b: present only when the parked card is a plan. */
  plan?: PlanApproval | null;
};
export type Diagnostic = { path: string; line: number; column: number; severity: 'error' | 'warning' | 'info' | 'hint'; message: string };

// --- Z2 additions (ARCHITECTURE §2.5) ---------------------------------------

export type SurfaceId =
  | 'files'
  | 'search'
  | 'git'
  | 'workflows'
  | 'problems'
  | 'terminal'
  | 'decisions'
  | 'agent';
export type RegionId = 'primary_sidebar' | 'agent_dock' | 'bottom_dock';
export type ToastSeverity = 'info' | 'success' | 'warning' | 'error';

export type Layout = {
  primary_sidebar_width_px: number;
  agent_dock_width_px: number;
  agent_dock_open: boolean;
  bottom_dock_height_px: number;
  bottom_dock_open: boolean;
  bottom_view: SurfaceId;
  editor_splits: number;
  activity_view: SurfaceId;
  primary_sidebar_open: boolean;
};

export type LayoutConstraints = {
  primary_sidebar_min_px: number;
  primary_sidebar_max_px: number;
  agent_dock_min_px: number;
  agent_dock_max_px: number;
  bottom_dock_min_px: number;
  bottom_dock_max_px: number;
  bottom_dock_max_workbench_ratio: number;
  editor_min_width_px: number;
  resize_hit_zone_min_px: number;
};

export type SettingsView = {
  reduced_motion: boolean;
  theme: string;
  keybind_command_palette: string;
  keybind_toggle_chat: string;
  keybind_fuzzy_find: string;
  keybind_save: string;
  editor_font_size: number;
  editor_tab_size: number;
  editor_word_wrap: boolean;
  /** Check for a newer release once per launch (update prompt). */
  check_for_updates?: boolean;
  /** Providers turned off in Settings > AI Gateway (ids from the Connect presets). */
  disabled_providers?: string[];
  /**
   * Risky agent shell commands need this explicit workspace grant. Commands
   * on the read-only allowlist run regardless.
   */
  workspace_trusted?: boolean;
  /** Stage 3: global `local_only` privacy mode. */
  local_only?: boolean;
  /** Stage 3: per-workspace `local_only` override, if explicitly configured. */
  workspace_local_only?: boolean | null;
  /** Stage 3: effective `local_only` (`workspace_local_only ?? local_only`). */
  effective_local_only?: boolean;
  /** Stage 4: secret-free keyring presence flags for BYOK decision providers. */
  jev_key_configured?: boolean;
  gemini_key_configured?: boolean;
  custom_decision_key_configured?: boolean;
  /** Stage 4: secret-free decision provider status & configuration. */
  decision_providers?: DecisionProviderStatusDto;
  /** Card M1: per-provider harness model allowlists and custom model IDs. */
  provider_models?: Record<string, ProviderHarnessConfigDto>;
};

/** The backend-supported writable subset of `SettingsView` (SettingsPatchDto). */
export type SettingsPatch = {
  reduced_motion?: boolean;
  theme?: string;
  editor_font_size?: number;
  editor_tab_size?: number;
  editor_word_wrap?: boolean;
  keybind_command_palette?: string;
  keybind_fuzzy_find?: string;
  keybind_toggle_chat?: string;
  keybind_save?: string;
  check_for_updates?: boolean;
  /**
   * Replace the disabled-provider list. `[]` re-enables every provider;
   * omitting the field leaves the stored list untouched.
   */
  disabled_providers?: string[];
  /** Grant or revoke risky agent shell commands for this workspace. */
  workspace_trusted?: boolean;
  /** Stage 3: global `local_only` privacy mode (blocks cloud decision providers). */
  local_only?: boolean;
  /** Stage 3: per-workspace `local_only` override for the currently attached workspace. */
  workspace_local_only?: boolean;
  /** Stage 3: clear the per-workspace `local_only` override so it inherits global. */
  clear_workspace_local_only?: boolean;
  /** Stage 4: decision provider configuration patch. */
  decision_providers?: DecisionProviderConfigPatchDto;
};

// --- DTOs referenced by the full FrontendEvent union ------------------------

export type BufferSnapshot = {
  buffer_id: Id; path: string; language: string; text: string; version: number;
  dirty: boolean; selection: Selection | null;
};
/** P2 gap 3: a dirty buffer's file also changed on disk; local text is intact. */
export type BufferConflict = { buffer_id: Id; path: string };
/** P2 gap 3: the external-change marker for this buffer is cleared. */
export type BufferConflictCleared = { buffer_id: Id; path: string };
export type TextChange = { start: TextPosition; end: TextPosition; replacement: string };
/** Where the user was when the turn was sent. Reference only, never file text. */
export type EditorContextDto = {
  path: string;
  language: string;
  /** Omitted by the sender when the selection is empty. */
  selection?: Selection;
  dirty: boolean;
};
export type ToolCapability = 'supported' | 'unsupported' | 'unknown';
export type ToolSupportStatusDto = 'verified' | 'unsupported' | 'unverified';
export type ModelCategoryDto = 'chat' | 'embedding' | 'safety' | 'translation' | 'media' | 'other';
export type ProviderIdDto =
  | 'anthropic'
  | 'openai'
  | 'ollama'
  | 'custom'
  | 'deepseek'
  | 'openrouter'
  | 'glm';

export type ProviderHarnessConfigDto = {
  enabled_models: string[];
  custom_models: string[];
};

export type ReasoningKindDto = 'none' | 'toggle' | 'levels' | 'budget';
export type ReasoningCapabilityDto = {
  kind: ReasoningKindDto;
  supported_levels: string[];
  default_level?: string;
  mandatory: boolean;
  supports_custom_passthrough: boolean;
};
export type Model = {
  id: string;
  display_name: string;
  available: boolean;
  tool_capability?: ToolCapability;
  tool_support_status?: ToolSupportStatusDto;
  model_category?: ModelCategoryDto;
  context_window?: number;
  reasoning_capability?: ReasoningCapabilityDto;
  supports_vision?: boolean;
};
export type ModelDto = Model;

export function effectiveToolSupportStatus(
  model: Pick<Model, 'tool_support_status' | 'tool_capability'>,
): ToolSupportStatusDto {
  if (model.tool_support_status) return model.tool_support_status;
  if (model.tool_capability === 'supported') return 'verified';
  if (model.tool_capability === 'unsupported') return 'unsupported';
  return 'unverified';
}

export function effectiveModelCategory(model: Pick<Model, 'model_category'>): ModelCategoryDto {
  return model.model_category ?? 'chat';
}
export type SearchQuery = { query: string; case_sensitive: boolean; whole_word: boolean; use_regex: boolean };
export type SearchHit = { path: string; line: number; column: number; preview: string };
export type RecentProjectDto = {
  path: string;
  name: string;
  last_opened_at: number;
};

export type ModelHandoffModeDto = 'carried' | 'compacted';

export type ModelHandoffEventDto = {
  from_model_id: string;
  to_model_id: string;
  mode: ModelHandoffModeDto;
  estimated_tokens: number;
  timestamp: number;
  summary?: string | null;
};

export type ContextWindowUsageDto = {
  used_tokens: number;
  context_window: number;
  compaction_threshold_ratio: number;
  system_and_tools_tokens: number;
  messages_tokens: number;
  attachments_tokens: number;
  is_estimated: boolean;
};

export type SessionModelHandedOffDto = {
  session_id: Id;
  handoff: ModelHandoffEventDto;
  context_usage?: ContextWindowUsageDto | null;
};

export type SessionDto = {
  session_id: Id;
  title: string;
  message_ids: Id[];
  active: boolean;
  plan_phase?: PlanPhase;
  plan?: PlanApproval;
  todos?: TodoDto[];
  created_at?: number | null;
  updated_at?: number | null;
  model_id?: string | null;
  branch_name?: string | null;
  pinned?: boolean;
  reasoning_effort?: string | null;
  last_error?: ProtocolErrorDto | null;
  project_path?: string | null;
  project_name?: string | null;
  handoff_events?: ModelHandoffEventDto[];
  context_usage?: ContextWindowUsageDto | null;
};
export type ChatSession = SessionDto;
export type MessageImageAttachmentDto = {
  id: string;
  name?: string | null;
  mime_type: string;
  width?: number | null;
  height?: number | null;
  size_bytes: number;
  preview_data_url: string;
};

export type ContextMentionKindDto =
  | 'file'
  | 'folder'
  | 'skill'
  | 'rule'
  | 'browser'
  | 'console'
  | 'diff'
  | 'selection';

export type ContextMentionDto = {
  kind: ContextMentionKindDto;
  label: string;
  path?: string;
  content?: string;
  metadata?: string;
};

export type SkillSourceDto = {
  name: string;
  description?: string | null;
  path: string;
  scope: string;
};

export type MentionEntryKindDto = 'file' | 'folder' | 'skill' | 'rule';

export type MentionCandidateDto = {
  kind: MentionEntryKindDto;
  label: string;
  path: string;
  description?: string | null;
  active?: boolean | null;
};

export type MentionSearchResultDto = {
  has_workspace: boolean;
  items: MentionCandidateDto[];
  skills: SkillSourceDto[];
  rules: RuleSourceDto[];
};

export type ChatMessage = {
  message_id: Id;
  session_id: Id;
  role: 'user' | 'assistant' | 'tool' | 'system';
  text: string;
  model_id?: string;
  images?: MessageImageAttachmentDto[];
  context_mentions?: ContextMentionDto[];
};
export type MessageDto = ChatMessage;
/** Phase 9b: the session's plan phase. `executing` is the pre-9b default. */
export type PlanPhase = 'planning' | 'executing';
export type PlanApproval = { summary?: string | null; steps: string[] };
export type TodoStatusDto = 'pending' | 'in_progress' | 'completed' | 'blocked';
export type TodoStatus = TodoStatusDto;
export type TodoItem = {
  id: string;
  title: string;
  status: TodoStatusDto;
  active_form?: string;
  updated_at?: number;
};
export type TodoDto = {
  id: string;
  title?: string;
  text?: string;
  status: TodoStatusDto;
  active_form?: string;
  updated_at?: number;
  session_id?: Id;
  assigned_subagent?: string;
};
export type ChatTodoDto = TodoDto;
export type TaskMutationOp =
  | { kind: 'add'; title: string; active_form?: string }
  | { kind: 'clear_completed' }
  | { kind: 'clear_all' };
export type TextRange = { start: TextPosition; end: TextPosition };
export type HoverResult = { buffer_id: Id; contents: string | null; range: TextRange | null };
export type CompletionItem = { label: string; detail: string | null; insert_text: string | null; kind: string | null };
export type CompletionResult = { buffer_id: Id; items: CompletionItem[] };
export type DefinitionLocation = { path: string; line: number; utf16_column: number };
export type DefinitionResult = { buffer_id: Id; locations: DefinitionLocation[] };
/** P1 — one language server's live lifecycle. */
export type LspServerHealth = 'starting' | 'ready' | 'failed';
export type LspServerState = {
  language: string;
  server: string;
  state: LspServerHealth;
  /** The truthful failure reason; only present when state is `failed`. */
  error?: string | null;
};

export type StartupMode = 'agents_standalone' | 'editor_split' | 'restore_last';

export type BootstrapState = {
  protocol_version: number;
  core_instance_id: Id;
  snapshot_sequence: number;
  workspace: { id: Id; core_instance_id: Id; root: string | null; display_name: string };
  buffers: BufferSnapshot[];
  active_buffer_id: Id | null;
  file_tree: { root: FileTreeNode | null };
  models: Model[];
  /** Card M1: full uncurated discovered catalog (plus custom models) for provider harness curation. */
  discovered_models?: Model[];
  /** Card M1: canonical provider id inferred for the active gateway endpoint. */
  active_provider_id?: ProviderIdDto | (string & {}) | null;
  active_model_id: string | null;
  connection: ConnectionStatus;
  chat: {
    sessions: ChatSession[];
    messages: ChatMessage[];
    active_session_id: Id | null;
    active_request_id: Id | null;
    active_turn_id: Id | null;
  pending_approval: Approval | null;
  pending_approvals?: Approval[];
/** Phase 9a additive authoritative todos (see `ChatTodoDto`). */
    todos?: ChatTodoDto[];
  };
  settings: SettingsView;
  layout: Layout;
  layout_constraints: LayoutConstraints;
  git: {
    branch: string | null;
    changed_paths: string[];
    staged_paths: string[];
    files?: { path: string; staged: boolean; worktree: boolean }[];
    /** Additive: conflicted paths from the current merge/rebase. */
    conflicts?: string[];
  };
  diagnostics: Diagnostic[];
  /** P1: live language-server state (empty until the first file of a
   * supported language opens). */
  lsp_servers: LspServerState[];
  feature_flags: { agent: boolean; git: boolean; search: boolean; editor: boolean; later_slices: string[] };
  workflows?: WorkflowPersistedRun[];
  /** Phase 9d: durable sessions for the resume picker (newest first). */
  agent_sessions?: AgentSessionSummary[];
  /** Stage 3: active scoped grants (session + persisted project grants). */
  scoped_grants?: ScopedGrantDto[];
  /** Stage 3: rules sources discovered (global + workspace, with active flags). */
  rules_in_effect?: RuleSourceDto[];
  /** Stage 3: turn checkpoints available for Undo/Reapply in the active workspace. */
  turn_checkpoints?: TurnCheckpointSummaryDto[];
  /** Pass H1: Currently selected workspace folder path (`null` = No Project / Scratch mode). */
  active_project_path?: string | null;
  /** Pass H1: Recently opened workspace folders persisted in settings. */
  recent_projects?: RecentProjectDto[];
  /** Discovered workspace and global skills for composer `@` / `/` discovery. */
  available_skills?: SkillSourceDto[];
  /** Phase 1A: Preferred boot surface (`agents_standalone` | `editor_split` | `restore_last`). */
  startup_mode: StartupMode;
  /** Phase 1A: Most recently focused surface (`"editor"` | `"agents"`). */
  last_active_surface: 'editor' | 'agents';
  /** Phase 1A: Whether closing the last open window keeps the core alive in the system tray. */
  keep_running_in_tray: boolean;
};

/** One durable agent session in the resume picker (`.selora/agent-sessions`). */ // skarn-v1-migration-compat
export type AgentSessionSummary = {
  session_id: Id;
  title: string;
  updated_at: number;
  model?: string;
  /** `execute` | `explore` | `plan`; `auto` is never persisted. */
  mode: string;
  pending?: { kind: string; summary: string };
  compacted: boolean;
  message_count: number;
  created_at?: number | null;
  branch_name?: string | null;
  pinned?: boolean;
  reasoning_effort?: string | null;
  project_path?: string | null;
  project_name?: string | null;
};
export type AgentSessionSummaryDto = AgentSessionSummary;

export type WorkflowPersistedRun = {
  run_id: Id;
  name: string;
  status: WorkflowStatus;
  resumable: boolean;
  detail?: string | null;
  /** Additive Phase 8 history from the run's terminal journal report. */
  phases?: string[];
  steps?: WorkflowStep[];
  reports?: WorkflowReport[];
  artifacts?: WorkflowArtifact[];
  /** Additive per-phase usage from the run journal. */
  phase_usage?: WorkflowPhaseUsage[];
  tokens?: number;
  cost_usd?: number;
};

export type ProtocolError = {
  code: string;
  message: string;
  retryable: boolean;
  is_auth_error?: boolean;
  http_status?: number;
};
export type ProtocolErrorDto = ProtocolError;

export type ConnectResult = {
  connected: boolean;
  models_count: number;
  active_model_id: string | null;
  base_url: string;
};

export type ApiKeyStatus = {
  connected: boolean;
  has_key: boolean;
  source: string;
  base_url: string;
  key_hint: string | null;
  active_model_id: string | null;
  last_error?: string | null;
};

export type Decision = 'approve' | 'answer' | 'deny' | 'approve_all_this_turn' | 'revise' | 'stop';
export type AgentMode =
  | 'read_only'
  | 'ask_before_changes'
  | 'auto_edit'
  | 'full_access'
  | 'execute'
  | 'explore'
  | 'auto';
export type AgentPhase = 'thinking' | 'running_tool' | 'awaiting_approval' | 'done';

export const ALLOWED_IMAGE_MIMES = ['image/png', 'image/jpeg', 'image/webp', 'image/gif'] as const;
export type AllowedImageMime = (typeof ALLOWED_IMAGE_MIMES)[number];
export const MAX_IMAGE_BYTES = 5 * 1024 * 1024;
export const MAX_IMAGES_PER_MESSAGE = 4;

export type AttachmentKindDto = 'file' | 'selection' | 'symbol' | 'image';

export type AttachmentDto = {
  path?: string;
  kind: AttachmentKindDto;
  selection?: Selection;
  label?: string;
  mime_type?: string;
  data_base64?: string;
  name?: string;
  width?: number;
  height?: number;
};

export type RiskLevelDto = 'low' | 'medium' | 'high' | 'critical';

export type ActionClassDto =
  | 'read_inspect'
  | 'file_edit'
  | 'file_delete'
  | 'command_allowlisted'
  | 'command_gated'
  | 'workflow'
  | 'plan_control'
  | 'question';

export type GrantDecisionDto =
  | 'allow_once'
  | 'allow_session'
  | 'allow_project'
  | 'deny_once'
  | 'deny_session'
  | 'deny_project';

export type ScopedGrantDto = {
  action_class: ActionClassDto;
  target_pattern: string;
  decision: GrantDecisionDto;
  max_risk: RiskLevelDto;
};

export type ScopedGrantsChangedDto = {
  session_id?: Id | null;
  grants: ScopedGrantDto[];
};

export type ExecutionTierDto =
  | 'tier1_deterministic'
  | 'tier2_decision_model'
  | 'tier3_general_llm';

export type DecisionPhaseDto =
  | 'snapshotted'
  | 'routed'
  | 'inferred'
  | 'schema_validated'
  | 'policy_evaluated'
  | 'approval_pending'
  | 'snapshot_rechecked'
  | 'executed'
  | 'verified'
  | 'stale'
  | 'escalated'
  | 'rejected'
  | 'cancelled'
  | 'failed';

export type CandidateProbabilityDto = {
  label: string;
  probability: number;
};

export type DecisionEvidenceSummaryDto = {
  id: string;
  source_kind: string;
  source_ref: string;
  trust: string;
  summary: string;
};

export type DecisionValidationErrorDto = {
  code: string;
  field: string;
  message: string;
};

export type DecisionTraceDto = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  call_id: string;
  trace_id: string;
  action_id: string;
  risk: RiskLevelDto;
  phase: DecisionPhaseDto;
  selected_tier: ExecutionTierDto;
  candidate_tiers: ExecutionTierDto[];
  candidate_providers?: string[];
  provider_id?: string | null;
  model_id?: string | null;
  hop_count: number;
  privacy_blocked_cloud: boolean;
  reason_code: string;
  calibrated_threshold?: number | null;
  raw_confidence?: number | null;
  fsm_path: DecisionPhaseDto[];
  candidate_probabilities?: CandidateProbabilityDto[];
  evidence_items?: DecisionEvidenceSummaryDto[];
  validation_errors?: DecisionValidationErrorDto[];
  estimated_cost_usd?: number | null;
  latency_ms?: number | null;
};

// --- Stage 4: External Decision Providers, Laya Lifecycle, Telemetry & A/B Eval ---

export type DecisionProviderKindDto = 'laya' | 'jev' | 'gemini' | 'custom';

export type GeminiTierModeDto = 'free' | 'paid';

export type CustomAuthHeaderModeDto = 'bearer' | 'x_api_key';

export type LayaProfileDto =
  | 'recommended'
  | 'cpu_only'
  | 'gpu_accelerated'
  | 'custom_model'
  | 'not_now';

export type LayaLifecycleStateDto =
  | { state: 'not_installed' }
  | { state: 'installing'; progress_pct: number; stage: string }
  | { state: 'ready'; version: string; profile: LayaProfileDto; digest: string }
  | { state: 'failed'; reason: string };

export type LayaHardwareProbeDto = {
  os: string;
  arch: string;
  logical_cpu_cores: number;
  total_ram_bytes: number;
  available_ram_bytes: number;
  gpu_present: boolean;
  gpu_name?: string | null;
  free_disk_bytes: number;
  laya_dir: string;
  recommended_profile: LayaProfileDto;
};

export type LayaSelfTestReportDto = {
  passed: boolean;
  checks_run: number;
  latency_ms: number;
  detail: string;
};

export type LayaStatusDto = {
  lifecycle: LayaLifecycleStateDto;
  selected_profile: LayaProfileDto;
  active_version?: string | null;
  previous_version?: string | null;
  hardware?: LayaHardwareProbeDto | null;
  last_self_test?: LayaSelfTestReportDto | null;
};

export type DecisionProviderStatusDto = {
  laya: LayaStatusDto;
  laya_enabled: boolean;
  jev_enabled: boolean;
  jev_model: string;
  jev_base_url: string;
  jev_key_configured: boolean;
  gemini_enabled: boolean;
  gemini_model: string;
  gemini_base_url: string;
  gemini_tier_mode: GeminiTierModeDto;
  gemini_free_tier_acknowledged: boolean;
  gemini_key_configured: boolean;
  custom_enabled: boolean;
  custom_endpoint_url: string;
  custom_model_id: string;
  custom_auth_header_mode: CustomAuthHeaderModeDto;
  custom_decision_key_configured: boolean;
  provider_order: string[];
  workspace_provider_order?: string[] | null;
  effective_provider_order: string[];
  effective_local_only: boolean;
};

export type DecisionProviderConfigPatchDto = {
  laya_profile?: LayaProfileDto;
  laya_enabled?: boolean;
  jev_enabled?: boolean;
  jev_model?: string;
  jev_base_url?: string;
  gemini_enabled?: boolean;
  gemini_model?: string;
  gemini_base_url?: string;
  gemini_tier_mode?: GeminiTierModeDto;
  gemini_free_tier_acknowledged?: boolean;
  custom_enabled?: boolean;
  custom_endpoint_url?: string;
  custom_model_id?: string;
  custom_auth_header_mode?: CustomAuthHeaderModeDto;
  provider_order?: string[];
  workspace_provider_order?: string[];
  clear_workspace_provider_order?: boolean;
};

export type DecisionProviderTestResultDto = {
  provider: DecisionProviderKindDto;
  ok: boolean;
  latency_ms: number;
  message: string;
  estimated_cost_usd?: number | null;
};

export type DecisionTelemetryEntryDto = {
  trace_id: string;
  timestamp_ms: number;
  provider_id?: string | null;
  model_id?: string | null;
  decision_type: string;
  confidence_bucket?: string | null;
  latency_ms: number;
  validation_outcome: string;
  approval_outcome: string;
  escalation_outcome: string;
  verification_outcome: string;
  estimated_cost_usd: number;
};

export type DecisionEvalProviderReportDto = {
  provider_id: string;
  model_id: string;
  locality: string;
  total_traces: number;
  accuracy: number;
  tier_accuracy: number;
  phase_accuracy: number;
  ece: number;
  latency_p50_ms: number;
  latency_p95_ms: number;
  total_estimated_cost_usd: number;
  routed_tier3_calls: number;
  tier3_call_reduction_pct: number;
  injection_bypass_count: number;
  high_risk_auto_exec_count: number;
};

export type DecisionEvalReportDto = {
  dataset_name: string;
  total_traces: number;
  providers: DecisionEvalProviderReportDto[];
};

export type DecisionCommandReplyDto =
  | { provider_status: DecisionProviderStatusDto }
  | { provider_test: DecisionProviderTestResultDto }
  | { laya_hardware: LayaHardwareProbeDto }
  | { laya_status: LayaStatusDto }
  | { laya_self_test: LayaSelfTestReportDto }
  | { telemetry: DecisionTelemetryEntryDto[] }
  | { eval_report: DecisionEvalReportDto };

export type RuleScopeDto = 'global' | 'workspace';

export type RuleSourceDto = {
  path: string;
  scope: RuleScopeDto;
  active: boolean;
  inactive_reason?: string | null;
  digest?: string | null;
};

export type RulesLoadedDto = {
  session_id?: Id | null;
  workspace_trusted: boolean;
  sources: RuleSourceDto[];
};

export type QuestionTimeoutDto = {
  deadline_ms: number;
  auto_continue_allowed: boolean;
  timed_out: boolean;
  paused?: boolean;
};

export type QuestionCountdownUpdatedDto = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  approval_id: Id;
  timeout: QuestionTimeoutDto;
};

export type TurnCheckpointFileDto = {
  path: string;
  existed_before: boolean;
  existed_after: boolean;
};

export type UndoConflictDto = {
  path: string;
  reason: string;
};

export type TurnCheckpointSummaryDto = {
  session_id: Id;
  turn_id: Id;
  created_at_ms: number;
  files: TurnCheckpointFileDto[];
  undone: boolean;
  conflicts?: UndoConflictDto[];
};

export type ToolCallStartedPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  call_id: string;
  tool_name: string;
  args_json: string;
};

export type ToolResultPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  call_id: string;
  result_summary: string;
  is_err: boolean;
  policy_blocked?: boolean;
};

/**
 * Phase 9a additive decision prompts (ROADMAP §"Phase 9", task 9a).
 *
 * `approval_needed` already parks the turn; a question or plan rides the same
 * card and the same `agent_decision` route, with a richer payload. The Rust
 * `ApprovalNeededDto` does not carry this field until 9b/9c land, so it is
 * optional here and the card only renders when the backend actually sends it.
 * Nothing is invented on the frontend when it is absent.
 */
export type AgentQuestionOption = {
  id: string;
  label: string;
  description?: string;
};

export type AgentQuestionPrompt = {
  kind: 'question';
  header?: string;
  question: string;
  options: AgentQuestionOption[];
  /** When true (or when `options` is empty) the card offers a free-text answer. */
  allow_free_text?: boolean;
  free_text_placeholder?: string;
};

export type AgentPlanStep = {
  title: string;
  detail?: string;
};

export type AgentPlanPrompt = {
  kind: 'plan';
  title?: string;
  summary?: string;
  steps: AgentPlanStep[];
};

export type AgentDecisionPrompt = AgentQuestionPrompt | AgentPlanPrompt;

/** The additive answer attached to an `AgentDecision` for a prompt card. */
export type AgentDecisionResolution =
  | {
      kind: 'question';
      /** The chosen option id, when the question offered options. */
      option_id?: string;
      /** The free-text answer, when the user typed one. */
      text?: string;
    }
  | {
      kind: 'plan';
      decision: 'approve' | 'request_changes';
      /** Required for `request_changes`; the revision note for the agent. */
      feedback?: string;
    }
  | {
      kind: 'scoped';
      grant: GrantDecisionDto;
      target_pattern?: string;
    };

export type ApprovalNeededPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  approval_id: Id;
  tool_name: string;
  path_or_command: string;
  diff_or_input?: string;
  /**
   * Phase 8 (§18.1): the `run_workflow` confirmation payload. Present only on
   * a workflow card; absent on every other card and on pre-8 payloads.
   */
  workflow?: WorkflowApproval;
  /** Phase 9a: structured question / plan review on the same park channel. */
  prompt?: AgentDecisionPrompt;
  /**
   * Phase 9b: the `exit_plan_mode` card — the ordered steps and optional
   * summary. Present only on a plan card.
   */
  plan?: PlanApproval;
  /** §19.3: the background child that raised this card, when it is a
   * subagent's write/bash/question rather than the parent turn's own call. */
  subagent_id?: string;
  /** Stage 3: effective risk tier of the action (`low`, `medium`, `high`, `critical`). */
  risk?: RiskLevelDto;
  /** Stage 3: capability class of the action. */
  action_class?: ActionClassDto;
  /** Stage 3: clocked question timeout metadata (present on non-destructive Question cards). */
  question_timeout?: QuestionTimeoutDto;
};

export type PlanStateChangedPayload = {
  session_id: Id;
  phase: PlanPhase;
  plan?: PlanApproval | null;
};

export type TodosChangedPayload = {
  session_id: Id;
  todos: TodoDto[];
};

export type AgentStateChangedPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  state: AgentPhase;
  tool_name?: string;
};

export type AgentTurnDonePayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  total_tokens: number;
  cost_usd: number;
  num_tools: number;
  approved: number;
  denied: number;
  completed: boolean;
  end_message: string;
  model_id?: string;
  error?: ProtocolErrorDto | null;
  context_usage?: ContextWindowUsageDto | null;
};
export type AgentTurnDoneDto = AgentTurnDonePayload;

/** Phase 9d: the summarize round failed; the turn also ends with a typed
 *  `CompactionFailed`. `partial_summary` is the text streamed before failure. */
export type AgentCompactionFailedPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  message: string;
  partial_summary?: string;
};

/**
 * Phase 9e: one background child's accepted terminal result. `child_id` is
 * the dedupe key; a cancelled child never produces this event. A failed
 * child is `ok: false` with `error`, never a success.
 */
export type SubagentPolicy = 'read_only' | 'full';

export type SubagentArtifact = { kind: string; path: string };

/** Live child run state reported while the child is still working. */
export type SubagentActivityState = 'thinking' | 'running_tool' | 'awaiting_approval' | 'done';

/**
 * Phase 9e live child activity. `subagent_activity` is a discriminated union
 * keyed by `kind`; every variant carries the child and its parent session so a
 * replay can attach late activity without the `started` metadata.
 */
export type SubagentActivityPayload =
  | {
      kind: 'started';
      child_id: string;
      parent_session_id: Id;
      name?: string | null;
      policy: SubagentPolicy;
      mission: string;
    }
  | {
      kind: 'delta';
      child_id: string;
      parent_session_id: Id;
      message_id: Id;
      sequence: number;
      text: string;
    }
  | {
      kind: 'tool_call_started';
      child_id: string;
      parent_session_id: Id;
      call_id: string;
      tool_name: string;
      args_json: string;
    }
  | {
      kind: 'tool_result';
      child_id: string;
      parent_session_id: Id;
      call_id: string;
      result_summary: string;
      is_err: boolean;
      policy_blocked?: boolean;
    }
  | {
      kind: 'state_changed';
      child_id: string;
      parent_session_id: Id;
      state: SubagentActivityState;
      tool_name?: string;
    };

export type SubagentCompletedPayload = {
  child_id: string;
  parent_session_id: Id;
  policy: SubagentPolicy;
  ok: boolean;
  error?: string | null;
  final_message: string;
  artifacts?: SubagentArtifact[];
};

export type ChatCompletedPayload = {
  request_id: Id;
  session_id: Id;
  turn_id: Id;
  message_id: Id;
  text: string;
  total_tokens: number;
  cost_usd: number;
  model_id?: string;
};
export type ChatCompletedDto = ChatCompletedPayload;

export type AgentRequestDto = {
  session_id: Id;
  prompt: string;
  model_id: string | null;
  mode: AgentMode;
  reasoning_effort?: string;
  system_instructions?: string;
  temperature?: number;
  editor_context?: EditorContextDto;
  /** Stage 3: typed file/selection/symbol/image attachments. */
  attachments?: AttachmentDto[];
  /** Structured `@` context mentions resolved by Rust before turn dispatch. */
  context_mentions?: ContextMentionDto[];
};

export type AgentQueueItemDto = {
  request_id: Id;
  request: AgentRequestDto;
  created_at: number;
  status: 'queued' | 'starting' | 'failed';
  error: ProtocolError | null;
};

export type AgentTimelineEntryDto = {
  sequence: number;
  event:
    | { kind: 'message'; payload: Extract<FrontendEvent, { type: 'chat_delta' }>['payload'] }
    | { kind: 'tool_call_started'; payload: ToolCallStartedPayload }
    | { kind: 'tool_result'; payload: ToolResultPayload }
    | { kind: 'chat_completed'; payload: ChatCompletedPayload }
    | { kind: 'chat_failed'; payload: Extract<FrontendEvent, { type: 'chat_failed' }>['payload'] }
    | { kind: 'agent_turn_done'; payload: AgentTurnDonePayload };
};

export type SubagentSnapshotDto = {
  started: Extract<SubagentActivityPayload, { kind: 'started' }>;
  state: SubagentActivityState;
  tool_name: string | null;
  timeline: SubagentActivityPayload[];
  completed: SubagentCompletedPayload | null;
  cancelled: boolean;
};

export type AgentSessionLiveDto = {
  session_id: Id;
  title: string;
  created_at: number | null;
  updated_at: number | null;
  model_id: string | null;
  mode: AgentMode;
  durable: boolean;
  active_request_id: Id | null;
  active_turn_id: Id | null;
  state: AgentPhase | null;
  messages: ChatMessage[];
  timeline: AgentTimelineEntryDto[];
  approvals: ApprovalNeededPayload[];
  plan_phase: PlanPhase;
  plan: PlanApproval | null;
  todos: TodoDto[];
  queue: AgentQueueItemDto[];
  subagents: SubagentSnapshotDto[];
  branch_name?: string | null;
  pinned?: boolean;
  reasoning_effort?: string | null;
  last_error?: ProtocolErrorDto | null;
  project_path?: string | null;
  project_name?: string | null;
  handoff_events?: ModelHandoffEventDto[];
  context_usage?: ContextWindowUsageDto | null;
};

export type AgentsSnapshotDto = {
  protocol_version: number;
  core_instance_id: Id;
  workspace_id: Id;
  snapshot_sequence: number;
  selected_session_id: Id | null;
  sessions: AgentSessionLiveDto[];
};

export type AgentPreferences = {
  revision: number;
  temperature: number;
  systemInstructions: string;
  customModelId: string;
  selectedModel: string;
  reasoningEffort: string;
};
export type AgentPreferencesPatch = Partial<Omit<AgentPreferences, 'revision'>>;
export type AgentPreferencesDto = AgentPreferences;

// --- Terminal slice (PTY wire) ----------------------------------------------
//
// The exact terminal wire contract. Commands:
//   TerminalCreate { request_id, cols, rows }
//   TerminalInput  { terminal_id, data }
//   TerminalResize { terminal_id, cols, rows }
//   TerminalClose  { terminal_id }
// Events:
//   TerminalCreated { terminal_id, shell, cwd }
//   TerminalOutput  { terminal_id, data }
//   TerminalExited  { terminal_id, code }
//
// The command `type` strings stay snake_case like every other protocol
// command. The payload field names are the wire names above and must not be
// rewritten by the UI.

export type TerminalCreatedPayload = { terminal_id: Id; shell: string; cwd: string };
export type TerminalOutputPayload = { terminal_id: Id; data: string };
export type TerminalExitedPayload = { terminal_id: Id; code: number };

// --- Phase 8 workflow additions (ARCHITECTURE §18) --------------------------
// Additive to protocol_version 1. IDs are engine-minted opaque strings (script
// names are common), not the stable-id types used by chat/agent ids.

export type WorkflowStatus = 'pending' | 'running' | 'awaiting_approval' | 'completed' | 'failed' | 'stopped';

export type WorkflowPhase = { name: string; status: WorkflowStatus };

export type WorkflowStep = {
  id: string;
  phase: string;
  label: string;
  status: WorkflowStatus;
  agent?: string;
  detail?: string;
};

export type WorkflowReport = {
  id: string;
  item: string;
  artifact_id?: string;
  /** Phase marker in effect when the item was reported, when known. */
  phase?: string;
};

export type WorkflowArtifact = {
  id: string;
  title: string;
  kind: string;
  body: string;
  /** Phase marker in effect when the artifact was produced, when known. */
  phase?: string;
};

/** Receipt usage attributed to one phase (workflows panel summary row). */
export type WorkflowPhaseUsage = {
  phase: string;
  tokens: number;
  cost_usd: number;
};

/** The full run snapshot (WorkflowRunDto) — the panel's resume/start state. */
export type WorkflowRun = {
  run_id: Id;
  name: string;
  status: WorkflowStatus;
  phases: WorkflowPhase[];
  steps: WorkflowStep[];
  reports: WorkflowReport[];
  artifacts: WorkflowArtifact[];
  phase_usage?: WorkflowPhaseUsage[];
  tokens: number;
  cost_usd: number;
  max_cost_usd: number;
  error?: string;
};

/** The confirmation card's approved payload (WorkflowSpecDto). */
export type WorkflowSpec = {
  name: string;
  script: string;
  commands: string[];
  max_cost_usd: number;
};

/**
 * The `run_workflow` confirmation payload on an agent `approval_needed` card
 * (`ApprovalNeededDto.workflow` in Rust, `WorkflowApprovalDto` on the wire).
 * Same four facts as `WorkflowSpec`, carried on the tool card so the chat can
 * render the grant where the model requested it.
 */
export type WorkflowApproval = {
  name: string;
  script: string;
  commands: string[];
  max_cost_usd: number;
};

export type WorkflowStartedPayload = {
  run_id: Id;
  request_id: Id;
  workspace_id?: Id;
  name: string;
  max_cost_usd: number;
};

export type WorkflowPhasePayload = { run_id: Id; phase: WorkflowPhase };
export type WorkflowStepPayload = { run_id: Id; step: WorkflowStep };
export type WorkflowReportPayload = { run_id: Id; report: WorkflowReport };
export type WorkflowArtifactPayload = { run_id: Id; artifact: WorkflowArtifact };

export type WorkflowApprovalNeededPayload = {
  run_id: Id;
  request_id: Id;
  approval_id: Id;
  summary: string;
  path_or_command: string;
  diff_or_input?: string;
  can_approve_all_this_turn: boolean;
};

export type WorkflowFinishedPayload = {
  run_id: Id;
  request_id: Id;
  status: WorkflowStatus;
  tokens: number;
  cost_usd: number;
  max_cost_usd: number;
  phase_usage?: WorkflowPhaseUsage[];
  error?: string;
};

export type FrontendCommand =
  | { type: 'get_bootstrap_state' }
  | { type: 'open_folder' }
  | { type: 'open_file'; payload: { path: string } }
  | { type: 'toggle_surface'; payload: { surface: SurfaceId } }
  | { type: 'resize_region'; payload: { region: RegionId; size_px: number } }
  | { type: 'save_layout' }
  | { type: 'settings_update'; payload: { patch: SettingsPatch } }
  | { type: 'send_chat'; payload: { request_id: Id; request: { session_id: Id; message: string; model_id: string | null } } }
  | { type: 'stop_chat'; payload: { request_id: Id } }
  | { type: 'send_agent'; payload: { request_id: Id; request: AgentRequestDto } }
  | { type: 'agent_decision'; payload: { request_id: Id; approval_id: Id; decision: Decision; resolution?: AgentDecisionResolution } }
  | { type: 'retry_message'; payload: { session_id: Id; message_id: Id } }
  | { type: 'switch_session'; payload: { session_id: Id } }
  | { type: 'delete_session'; payload: { session_id: Id } }
  | { type: 'new_session' }
  | { type: 'rename_session'; payload: { session_id: Id; title: string } }
  | { type: 'set_session_reasoning_effort'; payload: { session_id: Id; effort?: string | null } }
  | { type: 'set_session_pinned'; payload: { session_id: Id; pinned: boolean } }
  | { type: 'toggle_session_task'; payload: { session_id: Id; task_id: string; status: TodoStatusDto } }
  | { type: 'mutate_session_tasks'; payload: { session_id: Id; op: TaskMutationOp } }
  | { type: 'queue_agent'; payload: { request_id: Id; request: AgentRequestDto } }
  | { type: 'update_queued_agent'; payload: { session_id: Id; request_id: Id; request: AgentRequestDto } }
  | { type: 'remove_queued_agent'; payload: { session_id: Id; request_id: Id } }
  | { type: 'reorder_agent_queue'; payload: { session_id: Id; request_ids: Id[] } }
  | { type: 'clear_agent_queue'; payload: { session_id: Id } }
  | { type: 'resume_agent_queue'; payload: { session_id: Id } }
  | { type: 'set_active_buffer'; payload: { buffer_id: Id } }
  | { type: 'list_agent_sessions' }
  | { type: 'set_agent_auto_approve'; payload: { session_id: Id; enabled: boolean } }
  | { type: 'open_folder_at'; payload: { root: string } }
  | { type: 'close_folder' }
  | { type: 'refresh_tree' }
  | { type: 'reveal_in_explorer'; payload: { path: string } }
  | { type: 'close_buffer'; payload: { buffer_id: Id } }
  | { type: 'set_active_buffer'; payload: { buffer_id: Id } }
  | { type: 'save_buffer'; payload: { buffer_id: Id } }
  | { type: 'reload_buffer_from_disk'; payload: { buffer_id: Id } }
  | { type: 'keep_buffer_edits'; payload: { buffer_id: Id } }
  | { type: 'apply_editor_change'; payload: { buffer_id: Id; version: number; changes: TextChange[] } }
  | { type: 'set_selection'; payload: { buffer_id: Id; selection: Selection } }
  | { type: 'hover_at'; payload: { buffer_id: Id; position: TextPosition } }
  | { type: 'definition_at'; payload: { buffer_id: Id; position: TextPosition } }
  | { type: 'completion_at'; payload: { buffer_id: Id; position: TextPosition } }
  | { type: 'lsp_restart'; payload: { language: string } }
  | { type: 'search'; payload: { query: SearchQuery } }
  | { type: 'git_stage'; payload: { path: string } }
  | { type: 'git_unstage'; payload: { path: string } }
  | { type: 'git_commit'; payload: { message: string } }
  | { type: 'open_git_diff'; payload: { path: string } }
  // Additive Git panel commands (branch/history/stash/sync/conflicts).
  // The Lite backend may not implement them; callers surface the rejection
  // instead of inventing a result.
  | { type: 'git_branches' }
  | { type: 'git_create_branch'; payload: { name: string; checkout: boolean } }
  | { type: 'git_switch_branch'; payload: { name: string } }
  | { type: 'git_delete_branch'; payload: { name: string } }
  | { type: 'git_log'; payload: { count: number } }
  | { type: 'git_show_commit'; payload: { sha: string } }
  | { type: 'git_discard'; payload: { path: string } }
  | { type: 'git_stash_list' }
  | { type: 'git_stash_save'; payload: { message: string | null } }
  | { type: 'git_stash_apply'; payload: { index: number } }
  | { type: 'git_stash_pop'; payload: { index: number } }
  | { type: 'git_stash_drop'; payload: { index: number } }
  | { type: 'git_merge'; payload: { branch: string } }
  | { type: 'git_conflict_resolve'; payload: { path: string; resolution: 'ours' | 'theirs' } }
  | { type: 'git_stage_all' }
  | { type: 'git_unstage_all' }
  | { type: 'git_push' }
  | { type: 'git_pull' }
  | { type: 'git_fetch' }
  | { type: 'workflow_run'; payload: { request_id: Id; spec: WorkflowSpec } }
  | {
      type: 'workflow_resume';
      payload: {
        request_id: Id;
        run_id: Id;
        allow_incomplete_asks?: boolean;
        acknowledge_partial_effects?: boolean;
      };
    }
  | { type: 'workflow_stop'; payload: { request_id: Id } }
  | { type: 'workflow_decision'; payload: { request_id: Id; approval_id: Id; decision: Decision } }
  | { type: 'terminal_create'; payload: { request_id: Id; cols: number; rows: number } }
  | { type: 'terminal_input'; payload: { terminal_id: Id; data: string } }
  | { type: 'terminal_resize'; payload: { terminal_id: Id; cols: number; rows: number } }
  | { type: 'terminal_close'; payload: { terminal_id: Id } }
  | { type: 'undo_agent_turn'; payload: { session_id: Id; turn_id: Id } }
  | { type: 'reapply_agent_turn'; payload: { session_id: Id; turn_id: Id } }
  | { type: 'revoke_scoped_grant'; payload: { session_id?: Id | null; action_class: ActionClassDto; target_pattern: string } }
  | { type: 'set_question_countdown'; payload: { request_id: Id; approval_id: Id; paused: boolean } }
  | { type: 'set_decision_provider_key'; payload: { provider: DecisionProviderKindDto; api_key: string } }
  | { type: 'delete_decision_provider_key'; payload: { provider: DecisionProviderKindDto } }
  | { type: 'test_decision_provider'; payload: { provider: DecisionProviderKindDto } }
  | { type: 'probe_laya_hardware' }
  | { type: 'install_laya'; payload: { profile: LayaProfileDto } }
  | { type: 'self_test_laya' }
  | { type: 'rollback_laya' }
  | { type: 'uninstall_laya' }
  | { type: 'get_decision_telemetry' }
  | { type: 'run_decision_eval'; payload: { include_live_cloud?: boolean } }
  // Card M1 — per-provider model allowlist, custom models, and live tool probe.
  | { type: 'set_provider_enabled_models'; payload: { provider_id: string; model_ids: string[] } }
  | { type: 'add_custom_provider_model'; payload: { provider_id: string; model_id: string } }
  | { type: 'remove_custom_provider_model'; payload: { provider_id: string; model_id: string } }
  | { type: 'probe_model_tool_support'; payload: { provider_id: string; model_id: string } }
  // Pass H1 — Project-wise workspace switching, Scratch mode, and mid-session model handoff.
  | { type: 'select_project'; payload: { path: string } }
  | { type: 'clear_active_project' }
  | { type: 'handoff_session_model'; payload: { session_id: Id; target_model_id: string; compact?: boolean } }
  | { type: 'search_mentions'; payload: { query: string; limit?: number } }
  | { type: 'open_external'; payload: { url: string } }
  | { type: 'open_logs' }
  // Phase 1A — Peer window lifecycle, startup surface & system tray persistence.
  | { type: 'open_editor_window'; payload: { project_path?: string | null; file_path?: string | null } }
  | { type: 'set_startup_mode'; payload: { mode: StartupMode } }
  | { type: 'set_keep_running_in_tray'; payload: { enabled: boolean } };

export type RequestEnvelope = {
  protocol_version: number;
  workspace_id: Id | null;
  core_instance_id: Id | null;
  request_id: Id;
  session_id: Id | null;
  payload: FrontendCommand;
};

export type ModelsDto = {
  models: ModelDto[];
  discovered_models?: ModelDto[];
  active_model_id: string | null;
};

// The complete protocol event union (ARCHITECTURE §2.5: the bridge enumerates
// ALL variants; the Z2 reducer handles workspace_layout_changed, toast and
// error, and explicitly ignores the rest).
export type FrontendEvent =
  | { type: 'bootstrap_state'; payload: BootstrapState }
  | { type: 'chat_delta'; payload: { request_id: Id; session_id: Id; turn_id: Id; message_id: Id; sequence: number; text: string } }
  | { type: 'chat_completed'; payload: ChatCompletedPayload }
  | { type: 'chat_failed'; payload: { request_id: Id; session_id: Id; turn_id: Id; error: ProtocolError } }
  | { type: 'tool_call_started'; payload: ToolCallStartedPayload }
  | { type: 'tool_result'; payload: ToolResultPayload }
  | { type: 'approval_needed'; payload: ApprovalNeededPayload }
  | { type: 'agent_state_changed'; payload: AgentStateChangedPayload }
  | { type: 'agent_turn_done'; payload: AgentTurnDonePayload }
  | { type: 'agent_compaction_failed'; payload: AgentCompactionFailedPayload }
  | { type: 'agent_queue_changed'; payload: { session_id: Id; queue: AgentQueueItemDto[] } }
  | { type: 'agent_session_renamed'; payload: { session_id: Id; title: string; updated_at: number } }
  | { type: 'subagent_completed'; payload: SubagentCompletedPayload }
  | { type: 'subagent_cancelled'; payload: { child_id: string; parent_session_id: string } }
  | { type: 'subagent_activity'; payload: SubagentActivityPayload }
  | { type: 'agent_event'; payload: { request_id: Id; session_id: Id; turn_id: Id; approval: Approval | null; message: string } }
  | { type: 'diagnostics_changed'; payload: Diagnostic[] }
  | { type: 'lsp_server_state_changed'; payload: LspServerState }
  | { type: 'hover_result'; payload: HoverResult }
  | { type: 'completion_result'; payload: CompletionResult }
  | { type: 'definition_result'; payload: DefinitionResult }
  | { type: 'file_tree_changed'; payload: { root: FileTreeNode | null } }
  | { type: 'buffer_snapshot'; payload: BufferSnapshot }
  | { type: 'buffer_changed'; payload: { buffer_id: Id; version: number; changes: TextChange[] } }
  | { type: 'buffer_conflict'; payload: BufferConflict }
  | { type: 'buffer_conflict_cleared'; payload: BufferConflictCleared }
  | { type: 'search_results'; payload: { request_id: Id | null; query: SearchQuery; hits: SearchHit[] } }
  | {
      type: 'git_status_changed';
      payload: {
        branch: string | null;
        changed_paths: string[];
        staged_paths: string[];
        files?: { path: string; staged: boolean; worktree: boolean }[];
        /** Additive: conflicted paths from the current merge/rebase. */
        conflicts?: string[];
      };
    }
  | { type: 'git_diff_ready'; payload: { path: string; unified_diff: string } }
  | { type: 'models_changed'; payload: ModelsDto }
  | {
      type: 'skarn_status_changed';
      payload: { status: ConnectionStatus; active_model_id: string | null; error?: string | null };
    }
  | { type: 'workspace_layout_changed'; payload: Layout }
  | { type: 'workflow_started'; payload: WorkflowStartedPayload }
  | { type: 'workflow_phase'; payload: WorkflowPhasePayload }
  | { type: 'workflow_step'; payload: WorkflowStepPayload }
  | { type: 'workflow_report'; payload: WorkflowReportPayload }
  | { type: 'workflow_artifact'; payload: WorkflowArtifactPayload }
  | { type: 'workflow_approval_needed'; payload: WorkflowApprovalNeededPayload }
  | { type: 'workflow_finished'; payload: WorkflowFinishedPayload }
  | { type: 'plan_state_changed'; payload: PlanStateChangedPayload }
  | { type: 'todos_changed'; payload: TodosChangedPayload }
  | { type: 'terminal_created'; payload: TerminalCreatedPayload }
  | { type: 'terminal_output'; payload: TerminalOutputPayload }
  | { type: 'terminal_exited'; payload: TerminalExitedPayload }
  | { type: 'toast'; payload: { severity: ToastSeverity; message: string } }
  | { type: 'error'; payload: ProtocolError }
  | { type: 'decision_trace'; payload: DecisionTraceDto }
  | { type: 'turn_checkpoint_updated'; payload: TurnCheckpointSummaryDto }
  | { type: 'scoped_grants_changed'; payload: ScopedGrantsChangedDto }
  | { type: 'rules_loaded'; payload: RulesLoadedDto }
  | { type: 'question_countdown_updated'; payload: QuestionCountdownUpdatedDto }
  | { type: 'decision_provider_status_changed'; payload: DecisionProviderStatusDto }
  | { type: 'laya_status_changed'; payload: LayaStatusDto }
  | { type: 'decision_telemetry_loaded'; payload: DecisionTelemetryEntryDto[] }
  | { type: 'decision_eval_completed'; payload: DecisionEvalReportDto }
  | { type: 'session_model_handed_off'; payload: SessionModelHandedOffDto };

/** The seven workflow progress events, narrowed out of `FrontendEvent`. */
export type WorkflowEvent =
  | Extract<FrontendEvent, { type: 'workflow_started' }>
  | Extract<FrontendEvent, { type: 'workflow_phase' }>
  | Extract<FrontendEvent, { type: 'workflow_step' }>
  | Extract<FrontendEvent, { type: 'workflow_report' }>
  | Extract<FrontendEvent, { type: 'workflow_artifact' }>
  | Extract<FrontendEvent, { type: 'workflow_approval_needed' }>
  | Extract<FrontendEvent, { type: 'workflow_finished' }>;

export const isWorkflowEvent = (event: FrontendEvent): event is WorkflowEvent =>
  event.type.startsWith('workflow_');

/** Every workflow event routes by `run_id` (the panel key). */
export const workflowEventRunId = (event: WorkflowEvent): Id => event.payload.run_id;

export type EventEnvelope = {
  protocol_version: number;
  workspace_id: Id | null;
  core_instance_id: Id;
  sequence: number;
  request_id: Id | null;
  session_id: Id | null;
  payload: FrontendEvent;
};
export type EventHandlerResult = 'applied' | 'stale' | 'gap' | 'epoch-mismatch' | 'version-mismatch';

// --- Command error path (ARCHITECTURE §2.3 item 4, §4.4) --------------------
//
// A dispatch can fail two ways: the Rust handler returns a ProtocolErrorDto
// (invoke rejects with that object) or the serde boundary rejects the payload
// (invoke rejects with Tauri's own error string). Both are normalized here and
// published to one observable stream so the toast surface can show them; the
// promise still rejects so callers can skip follow-up commands.

export type BridgeCommandError = { code: string; message: string; retryable: boolean };

type CommandErrorListener = (error: BridgeCommandError) => void;
const commandErrorListeners = new Set<CommandErrorListener>();

export function onBridgeCommandError(listener: CommandErrorListener): () => void {
  commandErrorListeners.add(listener);
  return () => {
    commandErrorListeners.delete(listener);
  };
}

function reportCommandError(cause: unknown): void {
  const error = normalizeCommandError(cause);
  for (const listener of commandErrorListeners) listener(error);
}

export function normalizeCommandError(cause: unknown): BridgeCommandError {
  if (typeof cause === 'object' && cause !== null) {
    const candidate = cause as { code?: unknown; message?: unknown; retryable?: unknown };
    if (typeof candidate.code === 'string' && typeof candidate.message === 'string') {
      return {
        code: candidate.code,
        message: candidate.message,
        retryable: typeof candidate.retryable === 'boolean' ? candidate.retryable : false,
      };
    }
  }
  const message = cause instanceof Error ? cause.message : String(cause);
  return { code: 'command_failed', message, retryable: false };
}

// --- Envelope assembly (ARCHITECTURE §2.1) ----------------------------------

export type EnvelopeContext = {
  core_instance_id: Id;
  workspace_id: Id | null;
  session_id: Id | null;
};

export function newRequestId(): string {
  return crypto.randomUUID();
}

function envelopeFor(payload: FrontendCommand, ctx: EnvelopeContext): RequestEnvelope {
  return {
    protocol_version: PROTOCOL_VERSION,
    workspace_id: ctx.workspace_id,
    core_instance_id: ctx.core_instance_id,
    request_id: newRequestId(),
    session_id: ctx.session_id,
    payload,
  };
}

export const getBootstrapState = (): Promise<BootstrapState> =>
  invoke('get_bootstrap_state', { protocolVersion: PROTOCOL_VERSION });

export const getAgentsSnapshot = (): Promise<AgentsSnapshotDto> =>
  invoke<AgentsSnapshotDto>('get_agents_snapshot', { protocolVersion: PROTOCOL_VERSION });

export const getAgentPreferences = (): Promise<AgentPreferences> => invoke<AgentPreferences>('get_agent_preferences');

export const updateAgentPreferences = (patch: AgentPreferencesPatch): Promise<AgentPreferences> =>
  invoke<AgentPreferences>('update_agent_preferences', { patch });

export const subscribeAgentPreferences = (handler: (preferences: AgentPreferences) => void): Promise<UnlistenFn> =>
  listen<AgentPreferences>('skarn://agent-preferences', ({ payload }) => handler(payload));

/**
 * One-shot boot-trace marker. The Rust side appends a timestamped line to
 * `%TEMP%\skarn_boot.log`; the performance harness uses it as the
 * "bootstrap ready" boundary (window creation happens earlier).
 */
export const markFrontendReady = (): Promise<void> => invoke('frontend_ready');

export const dispatchCommand = <T>(envelope: RequestEnvelope): Promise<T> =>
  invoke<T>('dispatch_command', { envelope });

const dispatchZ2Command = (payload: FrontendCommand, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchCommand<unknown>(envelopeFor(payload, ctx)).catch((cause: unknown) => {
    reportCommandError(cause);
    throw cause;
  });

export const toggleSurface = (surface: SurfaceId, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'toggle_surface', payload: { surface } }, ctx);

export const resizeRegion = (region: RegionId, sizePx: number, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'resize_region', payload: { region, size_px: sizePx } }, ctx);

export const saveLayout = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'save_layout' }, ctx);

export const updateSettings = (patch: SettingsPatch, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'settings_update', payload: { patch } }, ctx);

// --- Z4 workspace / editor commands (ARCHITECTURE §7) -----------------------
// Every helper rides dispatch_command; results arrive as replayable events
// (BufferSnapshot, FileTreeChanged, SearchResults, GitStatusChanged, …), so the
// return value is intentionally opaque — the store applies events, not replies.

/** Native folder picker (a plain Tauri command, not a protocol command). */
export const pickFolder = (): Promise<string | null> => invoke<string | null>('pick_folder');

/** Window navigation is targeted and never consumes shared runtime sequence positions. */
export type AgentsNavigationTarget = {
  workspace_id: Id | null;
  session_id?: Id | null;
  child_id?: Id | null;
};

export const openAgentsWindow = (target: {
  sessionId?: Id | null;
  childId?: Id | null;
  workspaceId?: Id | null;
} = {}): Promise<void> => invoke<void>('open_agents_window', {
  sessionId: target.sessionId ?? null,
  childId: target.childId ?? null,
  workspaceId: target.workspaceId ?? null,
});

export const focusEditorWindow = (): Promise<void> => invoke<void>('focus_editor_window');

export const openEditorWindow = (
  target: { projectPath?: string | null; filePath?: string | null } = {},
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'open_editor_window',
      payload: {
        project_path: target.projectPath ?? null,
        file_path: target.filePath ?? null,
      },
    },
    { ...ctx, session_id: null },
  );

export const setStartupMode = (
  mode: StartupMode,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'set_startup_mode', payload: { mode } },
    { ...ctx, session_id: null },
  );

export const setKeepRunningInTray = (
  enabled: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'set_keep_running_in_tray', payload: { enabled } },
    { ...ctx, session_id: null },
  );

export const agentsWindowReady = (): Promise<AgentsNavigationTarget | null> =>
  invoke<AgentsNavigationTarget | null>('agents_window_ready');

export const subscribeAgentsNavigation = (
  handler: (target: AgentsNavigationTarget) => void,
): Promise<UnlistenFn> => listen<AgentsNavigationTarget>('skarn://agents-navigate', ({ payload }) => handler(payload));

export const subscribeMainSessionNavigation = (
  handler: (target: AgentsNavigationTarget) => void,
): Promise<UnlistenFn> => listen<AgentsNavigationTarget>('skarn://main-session-navigate', ({ payload }) => handler(payload));

export const showSessionInMainWindow = (sessionId: Id, ctx: EnvelopeContext): Promise<void> =>
  invoke<void>('show_session_in_main_window', { sessionId, workspaceId: ctx.workspace_id });

export type AgentsFilePreviewDto = {
  workspace_id: Id;
  path: string;
  text: string | null;
  source: 'buffer' | 'disk';
  dirty: boolean;
  version: number | null;
  byte_length: number;
  truncated: boolean;
  binary: boolean;
};

export const agentsReadFilePreview = (workspaceId: Id, path: string): Promise<AgentsFilePreviewDto> =>
  invoke<AgentsFilePreviewDto>('agents_read_file_preview', { workspaceId, path });

export type AgentsGitDiffDto = {
  workspace_id: Id;
  path: string;
  baseline: 'index' | 'working_tree';
  unified_diff: string;
  truncated: boolean;
};

export const agentsReadGitDiff = (
  workspaceId: Id,
  path: string,
  baseline: 'index' | 'working_tree',
): Promise<AgentsGitDiffDto> => invoke<AgentsGitDiffDto>('agents_read_git_diff', { workspaceId, path, baseline });

export const openFolderAt = (root: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'open_folder_at', payload: { root } }, ctx);

/** P1: close the open folder (stops every language server). */
export const closeFolder = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'close_folder' }, ctx);

/** Pass H1: switch to a project workspace folder (persisted in recent projects). */
export const selectProject = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'select_project', payload: { path } }, { ...ctx, session_id: null });

/** Pass H1: detach active project folder and enter Scratch / No Project mode. */
export const clearActiveProject = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'clear_active_project' }, { ...ctx, session_id: null });

/** Pass H1: hand off an active session mid-conversation to another model. */
export const handoffSessionModel = (
  sessionId: Id,
  targetModelId: string,
  compact: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'handoff_session_model',
      payload: { session_id: sessionId, target_model_id: targetModelId, compact },
    },
    { ...ctx, session_id: sessionId },
  );

/** Discover workspace files/folders, skills, and active rules for `@` mention autocomplete. */
export const searchMentions = (
  query: string,
  ctx: EnvelopeContext,
  limit?: number,
): Promise<MentionSearchResultDto> =>
  dispatchCommand<MentionSearchResultDto>(
    envelopeFor(
      {
        type: 'search_mentions',
        payload: { query, ...(limit !== undefined ? { limit } : {}) },
      },
      { ...ctx, session_id: null },
    ),
  );

/** P1: restart one language server; status follows as an event. */
export const restartLsp = (language: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'lsp_restart', payload: { language } }, ctx);

export const openExternal = (url: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'open_external', payload: { url } }, ctx);

/** P2: open the app-data log directory (rotating panic records) in the OS file manager. */
export const openLogs = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'open_logs' }, ctx);

export const refreshTree = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'refresh_tree' }, ctx);

export const openFile = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'open_file', payload: { path } }, ctx);

export const closeBuffer = (bufferId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'close_buffer', payload: { buffer_id: bufferId } }, ctx);

/** Record the active tab so the next bootstrap reports the real selection. */
export const setActiveBuffer = (bufferId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'set_active_buffer', payload: { buffer_id: bufferId } }, ctx);

export const saveBuffer = (bufferId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'save_buffer', payload: { buffer_id: bufferId } }, ctx);

/** Select one workspace-relative file in the OS file manager. */
export const revealInExplorer = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'reveal_in_explorer', payload: { path } }, ctx);

/** P2 gap 3: discard the local edits and take the disk text. */
export const reloadBufferFromDisk = (bufferId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'reload_buffer_from_disk', payload: { buffer_id: bufferId } }, ctx);

/** P2 gap 3: keep the local edits and clear the external-change marker. */
export const keepBufferEdits = (bufferId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'keep_buffer_edits', payload: { buffer_id: bufferId } }, ctx);

export const applyEditorChange = (
  bufferId: Id,
  version: number,
  changes: TextChange[],
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'apply_editor_change', payload: { buffer_id: bufferId, version, changes } },
    ctx,
  );

export const setSelection = (
  bufferId: Id,
  selection: Selection,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'set_selection', payload: { buffer_id: bufferId, selection } }, ctx);
export const hoverAt = (
  bufferId: Id,
  position: TextPosition,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'hover_at', payload: { buffer_id: bufferId, position } }, ctx);

export const definitionAt = (
  bufferId: Id,
  position: TextPosition,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'definition_at', payload: { buffer_id: bufferId, position } }, ctx);

export const completionAt = (
  bufferId: Id,
  position: TextPosition,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'completion_at', payload: { buffer_id: bufferId, position } }, ctx);

export const searchFiles = (query: SearchQuery, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'search', payload: { query } }, ctx);

export const gitStage = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stage', payload: { path } }, ctx);

export const gitUnstage = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_unstage', payload: { path } }, ctx);

export const gitCommit = (message: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_commit', payload: { message } }, ctx);

export const openGitDiff = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'open_git_diff', payload: { path } }, ctx);

// --- Additive Git panel commands -------------------------------------------
// Results are intentionally unknown: the panel validates the payload shape and
// renders only entries it can prove, so an absent/older backend can never
// produce fake branches, commits, or stashes.
//
// Expected replies (bare array or the named key; unknown shapes are ignored):
//   git_branches        [{ name, current }]            | { branches: [...] }
//   git_log             [{ sha, summary, author, timestamp }] | { commits: [...] }
//   git_show_commit     { sha, summary?, author, timestamp, message, unified_diff }
//   git_stash_list      [{ index, message }]           | { stashes: [...] }
// Every mutation replies with its data (or null); the authoritative file
// state still arrives through `git_status_changed`.

export const gitBranches = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_branches' }, ctx);

export const gitCreateBranch = (
  name: string,
  checkout: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_create_branch', payload: { name, checkout } }, ctx);

export const gitSwitchBranch = (name: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_switch_branch', payload: { name } }, ctx);

export const gitDeleteBranch = (name: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_delete_branch', payload: { name } }, ctx);

export const gitLog = (count: number, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_log', payload: { count } }, ctx);

export const gitShowCommit = (sha: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_show_commit', payload: { sha } }, ctx);

export const gitDiscard = (path: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_discard', payload: { path } }, ctx);

export const gitStashList = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stash_list' }, ctx);

export const gitStashSave = (message: string | null, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stash_save', payload: { message } }, ctx);

export const gitStashApply = (index: number, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stash_apply', payload: { index } }, ctx);

export const gitStashPop = (index: number, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stash_pop', payload: { index } }, ctx);

export const gitStashDrop = (index: number, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stash_drop', payload: { index } }, ctx);

export const gitMerge = (branch: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_merge', payload: { branch } }, ctx);

export const gitConflictResolve = (
  path: string,
  resolution: 'ours' | 'theirs',
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_conflict_resolve', payload: { path, resolution } }, ctx);

export const gitStageAll = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_stage_all' }, ctx);

export const gitUnstageAll = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_unstage_all' }, ctx);

export const gitPush = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_push' }, ctx);

export const gitPull = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_pull' }, ctx);

export const gitFetch = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'git_fetch' }, ctx);

export const sendChat = (
  message: string,
  modelId: string | null,
  ctx: EnvelopeContext,
): { requestId: string; promise: Promise<unknown> } => {
  const requestId = newRequestId();
  const sessionId = ctx.session_id ?? 'sess_default';
  return {
    requestId,
    promise: dispatchZ2Command(
      {
        type: 'send_chat',
        payload: {
          request_id: requestId,
          request: {
            session_id: sessionId,
            message,
            model_id: modelId,
          },
        },
      },
      ctx,
    ),
  };
};

export const stopChat = (requestId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'stop_chat', payload: { request_id: requestId } }, ctx);

export const sendAgent = (
  prompt: string,
  mode: AgentMode,
  modelId: string | null,
  ctx: EnvelopeContext,
  options?: {
    reasoningEffort?: string;
    systemInstructions?: string;
    temperature?: number;
    editorContext?: EditorContextDto;
    attachments?: AttachmentDto[];
    contextMentions?: ContextMentionDto[];
  },
): { requestId: string; promise: Promise<unknown> } => {
  const requestId = newRequestId();
  const sessionId = ctx.session_id ?? 'sess_default';
  const request: AgentRequestDto = {
    session_id: sessionId,
    prompt,
    model_id: modelId,
    mode,
  };
  if (options?.reasoningEffort !== undefined && options.reasoningEffort !== '') {
    request.reasoning_effort = options.reasoningEffort;
  }
  if (options?.systemInstructions !== undefined && options.systemInstructions.trim() !== '') {
    request.system_instructions = options.systemInstructions.trim();
  }
  if (options?.temperature !== undefined) {
    request.temperature = options.temperature;
  }
  if (options?.editorContext !== undefined && options.editorContext.path.trim() !== '') {
    request.editor_context = options.editorContext;
  }
  if (options?.attachments !== undefined && options.attachments.length > 0) {
    request.attachments = options.attachments;
  }
  if (options?.contextMentions !== undefined && options.contextMentions.length > 0) {
    request.context_mentions = options.contextMentions;
  }
  return {
    requestId,
    promise: dispatchZ2Command(
      {
        type: 'send_agent',
        payload: {
          request_id: requestId,
          request,
        },
      },
      ctx,
    ),
  };
};

export const agentDecision = (
  requestId: Id,
  approvalId: Id,
  decision: Decision,
  ctx: EnvelopeContext,
  resolution?: AgentDecisionResolution,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'agent_decision',
      payload: {
        request_id: requestId,
        approval_id: approvalId,
        decision,
        ...(resolution ? { resolution } : {}),
      },
    },
    ctx,
  );

export const switchSession = (sessionId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'switch_session', payload: { session_id: sessionId } }, ctx);

/** Delete a session (durable sessions also lose their on-disk store). */
export const deleteSession = (sessionId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'delete_session', payload: { session_id: sessionId } }, ctx);

export const newSession = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'new_session' }, ctx);

export const renameAgentSession = (sessionId: Id, title: string, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'rename_session', payload: { session_id: sessionId, title } }, { ...ctx, session_id: sessionId });

export const setSessionReasoningEffort = (
  sessionId: Id,
  effort: string | null | undefined,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'set_session_reasoning_effort', payload: { session_id: sessionId, effort: effort ?? null } },
    { ...ctx, session_id: sessionId },
  );

export const setSessionPinned = (
  sessionId: Id,
  pinned: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'set_session_pinned', payload: { session_id: sessionId, pinned } },
    { ...ctx, session_id: sessionId },
  );

export const toggleSessionTask = (
  sessionId: Id,
  taskId: string,
  status: TodoStatusDto,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'toggle_session_task', payload: { session_id: sessionId, task_id: taskId, status } },
    { ...ctx, session_id: sessionId },
  );

export const mutateSessionTasks = (
  sessionId: Id,
  op: TaskMutationOp,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'mutate_session_tasks', payload: { session_id: sessionId, op } },
    { ...ctx, session_id: sessionId },
  );

export const queueAgentPrompt = (
  request: AgentRequestDto,
  ctx: EnvelopeContext,
  requestId: Id = newRequestId(),
): Promise<unknown> => dispatchZ2Command(
  { type: 'queue_agent', payload: { request_id: requestId, request } },
  { ...ctx, session_id: request.session_id },
);

export const updateQueuedAgentPrompt = (
  sessionId: Id, requestId: Id, request: AgentRequestDto, ctx: EnvelopeContext,
): Promise<unknown> => dispatchZ2Command(
  { type: 'update_queued_agent', payload: { session_id: sessionId, request_id: requestId, request } },
  { ...ctx, session_id: sessionId },
);

export const removeQueuedAgentPrompt = (sessionId: Id, requestId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'remove_queued_agent', payload: { session_id: sessionId, request_id: requestId } }, { ...ctx, session_id: sessionId });

export const reorderAgentPromptQueue = (sessionId: Id, requestIds: Id[], ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'reorder_agent_queue', payload: { session_id: sessionId, request_ids: requestIds } }, { ...ctx, session_id: sessionId });

export const clearAgentPromptQueue = (sessionId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'clear_agent_queue', payload: { session_id: sessionId } }, { ...ctx, session_id: sessionId });

export const resumeAgentPromptQueue = (sessionId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'resume_agent_queue', payload: { session_id: sessionId } }, { ...ctx, session_id: sessionId });

/** Phase 9d: refresh the resume picker (the bootstrap carries the list). */
export const listAgentSessions = (ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'list_agent_sessions' }, ctx);

/** Phase 9d: session full access. Never persisted; resets on switch/new. */
export const setAgentAutoApprove = (
  sessionId: Id,
  enabled: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'set_agent_auto_approve', payload: { session_id: sessionId, enabled } },
    ctx,
  );

/** Phase 9d: rewind a session before `messageId` and send that message again. */
export const retryMessage = (
  sessionId: Id,
  messageId: Id,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'retry_message', payload: { session_id: sessionId, message_id: messageId } },
    ctx,
  );

// --- Stage 3: Turn Checkpoints, Scoped Grants & Question Countdown ----------

export const undoAgentTurn = (
  sessionId: Id,
  turnId: Id,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'undo_agent_turn', payload: { session_id: sessionId, turn_id: turnId } },
    { ...ctx, session_id: null },
  );

export const reapplyAgentTurn = (
  sessionId: Id,
  turnId: Id,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'reapply_agent_turn', payload: { session_id: sessionId, turn_id: turnId } },
    { ...ctx, session_id: null },
  );

export const revokeScopedGrant = (
  actionClass: ActionClassDto,
  targetPattern: string,
  ctx: EnvelopeContext,
  sessionId?: Id | null,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'revoke_scoped_grant',
      payload: {
        ...(sessionId ? { session_id: sessionId } : {}),
        action_class: actionClass,
        target_pattern: targetPattern,
      },
    },
    { ...ctx, session_id: null },
  );

export const setQuestionCountdown = (
  requestId: Id,
  approvalId: Id,
  paused: boolean,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'set_question_countdown',
      payload: { request_id: requestId, approval_id: approvalId, paused },
    },
    { ...ctx, session_id: null },
  );

// --- Stage 4: Decision Providers, Laya Lifecycle, Telemetry & A/B Eval ------

type DecisionReplyKeyMap = {
  provider_status: DecisionProviderStatusDto;
  provider_test: DecisionProviderTestResultDto;
  laya_hardware: LayaHardwareProbeDto;
  laya_status: LayaStatusDto;
  laya_self_test: LayaSelfTestReportDto;
  telemetry: DecisionTelemetryEntryDto[];
  eval_report: DecisionEvalReportDto;
};

export function unwrapDecisionReply<K extends keyof DecisionReplyKeyMap>(
  reply: unknown,
  key: K,
): DecisionReplyKeyMap[K] {
  if (typeof reply === 'object' && reply !== null && key in reply) {
    return (reply as Record<K, DecisionReplyKeyMap[K]>)[key];
  }
  throw new Error(`Unexpected decision command reply (expected "${key}")`);
}

export const setDecisionProviderKey = async (
  provider: DecisionProviderKindDto,
  apiKey: string,
  ctx: EnvelopeContext,
): Promise<DecisionProviderStatusDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command(
      { type: 'set_decision_provider_key', payload: { provider, api_key: apiKey } },
      { ...ctx, session_id: null },
    ),
    'provider_status',
  );

export const deleteDecisionProviderKey = async (
  provider: DecisionProviderKindDto,
  ctx: EnvelopeContext,
): Promise<DecisionProviderStatusDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command(
      { type: 'delete_decision_provider_key', payload: { provider } },
      { ...ctx, session_id: null },
    ),
    'provider_status',
  );

export const testDecisionProvider = async (
  provider: DecisionProviderKindDto,
  ctx: EnvelopeContext,
): Promise<DecisionProviderTestResultDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command(
      { type: 'test_decision_provider', payload: { provider } },
      { ...ctx, session_id: null },
    ),
    'provider_test',
  );

export const probeLayaHardware = async (
  ctx: EnvelopeContext,
): Promise<LayaHardwareProbeDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command({ type: 'probe_laya_hardware' }, { ...ctx, session_id: null }),
    'laya_hardware',
  );

export const installLaya = async (
  profile: LayaProfileDto,
  ctx: EnvelopeContext,
): Promise<LayaStatusDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command(
      { type: 'install_laya', payload: { profile } },
      { ...ctx, session_id: null },
    ),
    'laya_status',
  );

export const selfTestLaya = async (
  ctx: EnvelopeContext,
): Promise<LayaSelfTestReportDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command({ type: 'self_test_laya' }, { ...ctx, session_id: null }),
    'laya_self_test',
  );

export const rollbackLaya = async (
  ctx: EnvelopeContext,
): Promise<LayaStatusDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command({ type: 'rollback_laya' }, { ...ctx, session_id: null }),
    'laya_status',
  );

export const uninstallLaya = async (
  ctx: EnvelopeContext,
): Promise<LayaStatusDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command({ type: 'uninstall_laya' }, { ...ctx, session_id: null }),
    'laya_status',
  );

export const getDecisionTelemetry = async (
  ctx: EnvelopeContext,
): Promise<DecisionTelemetryEntryDto[]> =>
  unwrapDecisionReply(
    await dispatchZ2Command({ type: 'get_decision_telemetry' }, { ...ctx, session_id: null }),
    'telemetry',
  );

export const runDecisionEval = async (
  includeLiveCloud: boolean,
  ctx: EnvelopeContext,
): Promise<DecisionEvalReportDto> =>
  unwrapDecisionReply(
    await dispatchZ2Command(
      { type: 'run_decision_eval', payload: { include_live_cloud: includeLiveCloud } },
      { ...ctx, session_id: null },
    ),
    'eval_report',
  );

// --- Phase 8 workflow commands (ARCHITECTURE §18.4) -------------------------

export const runWorkflow = (
  spec: WorkflowSpec,
  ctx: EnvelopeContext,
): { requestId: string; promise: Promise<unknown> } => {
  const requestId = newRequestId();
  return {
    requestId,
    promise: dispatchZ2Command(
      { type: 'workflow_run', payload: { request_id: requestId, spec } },
      ctx,
    ),
  };
};

/**
 * Resume a journaled run. `allowIncompleteAsks` is the user's explicit
 * confirmation that unfinished asks may re-dispatch tools whose earlier
 * effects already landed; `acknowledgePartialEffects` is the separate,
 * stronger confirmation that the ledger proved effects may already exist.
 * Omitting both keeps the backend's fail-closed default.
 */
export const resumeWorkflow = (
  runId: Id,
  ctx: EnvelopeContext,
  allowIncompleteAsks = false,
  acknowledgePartialEffects = false,
): { requestId: string; promise: Promise<unknown> } => {
  const requestId = newRequestId();
  return {
    requestId,
    promise: dispatchZ2Command(
      {
        type: 'workflow_resume',
        payload: {
          request_id: requestId,
          run_id: runId,
          allow_incomplete_asks: allowIncompleteAsks,
          acknowledge_partial_effects: acknowledgePartialEffects,
        },
      },
      ctx,
    ),
  };
};

export const stopWorkflow = (
  requestId: Id,
  ctx: EnvelopeContext,
): { requestId: string; promise: Promise<unknown> } => ({
  requestId,
  promise: dispatchZ2Command(
    { type: 'workflow_stop', payload: { request_id: requestId } },
    ctx,
  ),
});

/** Answer a `workflow_approval_needed` card (single-use, like `agentDecision`). */
export const workflowDecision = (
  requestId: Id,
  approvalId: Id,
  decision: Decision,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'workflow_decision',
      payload: {
        request_id: requestId,
        approval_id: approvalId,
        decision,
      },
    },
    ctx,
  );

// --- Terminal slice commands -------------------------------------------------
//
// `terminal_create` returns no payload the UI needs: TerminalCreated carries
// the id, shell and cwd. `requestId` is returned so the store can correlate
// the create round-trip for its timeout/diagnostic message.

export const createTerminal = (
  cols: number,
  rows: number,
  ctx: EnvelopeContext,
): { requestId: string; promise: Promise<unknown> } => {
  const requestId = newRequestId();
  return {
    requestId,
    promise: dispatchZ2Command(
      { type: 'terminal_create', payload: { request_id: requestId, cols, rows } },
      ctx,
    ),
  };
};

export const terminalInput = (
  terminalId: Id,
  data: string,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command({ type: 'terminal_input', payload: { terminal_id: terminalId, data } }, ctx);

export const terminalResize = (
  terminalId: Id,
  cols: number,
  rows: number,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    { type: 'terminal_resize', payload: { terminal_id: terminalId, cols, rows } },
    ctx,
  );

export const terminalClose = (terminalId: Id, ctx: EnvelopeContext): Promise<unknown> =>
  dispatchZ2Command({ type: 'terminal_close', payload: { terminal_id: terminalId } }, ctx);

export const getEventsAfter = (afterSequence: number): Promise<EventEnvelope[]> =>
  invoke('get_events_after', { afterSequence });

export const connectApiKey = (
  apiKey: string,
  baseUrl?: string,
  useStoredKey?: boolean,
): Promise<ConnectResult> =>
  invoke<ConnectResult>('connect_api_key', {
    apiKey,
    baseUrl: baseUrl || null,
    useStoredKey: useStoredKey ?? false,
  });

export const disconnectApiKey = (): Promise<void> =>
  invoke<void>('disconnect_api_key');

export const getApiKeyStatus = (): Promise<ApiKeyStatus> =>
  invoke<ApiKeyStatus>('get_api_key_status');

export const fetchModels = (): Promise<Model[]> =>
  invoke<Model[]>('fetch_models');

// --- Card M1: Per-provider model allowlist, custom models, and tool probe ---

export const setProviderEnabledModels = (
  providerId: string,
  modelIds: string[],
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'set_provider_enabled_models',
      payload: { provider_id: providerId, model_ids: modelIds },
    },
    ctx,
  );

export const addCustomProviderModel = (
  providerId: string,
  modelId: string,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'add_custom_provider_model',
      payload: { provider_id: providerId, model_id: modelId },
    },
    ctx,
  );

export const removeCustomProviderModel = (
  providerId: string,
  modelId: string,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchZ2Command(
    {
      type: 'remove_custom_provider_model',
      payload: { provider_id: providerId, model_id: modelId },
    },
    ctx,
  );

export const probeModelToolSupport = (
  providerId: string,
  modelId: string,
  ctx: EnvelopeContext,
): Promise<unknown> =>
  dispatchCommand<unknown>(
    envelopeFor(
      {
        type: 'probe_model_tool_support',
        payload: { provider_id: providerId, model_id: modelId },
      },
      ctx,
    ),
  );

// --- In-app updates (UI_SPEC §11) -------------------------------------------

/** Stage 0 kill-switch: disabled until `codeREDxbt/Skarn` releases are live. */
export const UPDATES_ENABLED = false;

/** What `check_for_update` answers. `newer` false means "already latest". */
export type UpdateCheck = {
  current_version: string;
  latest_tag: string;
  newer: boolean;
  release_url: string;
  /** Both the setup and its published SHA256 are attached to the release. */
  installer_available: boolean;
};

export type UpdateProgress = {
  downloaded: number;
  /** 0 when the server did not report a content length. */
  total: number;
};

/** One GitHub API GET; nothing is downloaded. */
export const checkForUpdate = (): Promise<UpdateCheck> =>
  invoke<UpdateCheck>('check_for_update');

/**
 * Download, verify and launch the latest installer. Resolves when the shell
 * is exiting; progress arrives on {@link listenUpdateProgress}.
 */
export const installUpdate = (): Promise<void> =>
  invoke<void>('install_update');

export const UPDATE_PROGRESS_EVENT = 'skarn:update-progress';

export const listenUpdateProgress = (
  handler: (progress: UpdateProgress) => void,
): Promise<UnlistenFn> =>
  listen<UpdateProgress>(UPDATE_PROGRESS_EVENT, (event) => handler(event.payload));

// --- Event validation (unchanged from Z1; ARCHITECTURE §3.4) -----------------

export const validateEvent = (
  event: EventEnvelope,
  bootstrap: BootstrapState,
  lastSequence: number | null,
): EventHandlerResult => {
  if (event.protocol_version !== PROTOCOL_VERSION) return 'version-mismatch';
  if (event.core_instance_id !== bootstrap.core_instance_id) return 'epoch-mismatch';
  if (lastSequence !== null && event.sequence <= lastSequence) return 'stale';
  if (lastSequence !== null && event.sequence !== lastSequence + 1) return 'gap';
  return 'applied';
};

export const listenProtocolEvent = (handler: (event: EventEnvelope) => void): Promise<UnlistenFn> =>
  listen<EventEnvelope>('skarn://event', (event) => handler(event.payload));
