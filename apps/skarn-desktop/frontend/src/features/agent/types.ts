// Skarn — Phase Z3 Agentic Window Types
// Traceable to DESIGN_TOKENS.md, ROADMAP.md Phase 5/9, and ZCode benchmark.

import type {
  ActionClassDto,
  AgentDecisionPrompt,
  AgentDecisionResolution,
  ContextMentionDto,
  ContextWindowUsageDto,
  DecisionTraceDto,
  ModelHandoffEventDto,
  ProtocolErrorDto,
  QuestionTimeoutDto,
  RiskLevelDto,
} from '../../bridge/bridge';

export type SessionModelHandoff = ModelHandoffEventDto & {
  /** Local anchor when recorded mid-session so dividers stay chronologically placed even if message timestamps are 0. */
  afterMessageId?: string | null;
};

export type ThinkingState =
  | 'breathing'
  | 'working'
  | 'searching'
  | 'solving'
  | 'listening'
  | 'connecting'
  | 'weaving'
  | 'composing'
  | 'shaping';

export type PermissionMode = 'read_only' | 'ask_before_changes' | 'auto_edit' | 'full_access';

/**
 * The workspace the agent is allowed to read/write. Only ever populated from
 * the Rust bootstrap snapshot — absent when the user has no folder open.
 */
export type AgentWorkspace = {
  id: string;
  root: string | null;
  displayName: string;
};

export type ComposerGateReason =
  | 'no_model'
  | 'no_workspace'
  | 'missing_model'
  | 'unavailable_model'
  | 'unsupported_tools';

/**
 * Whether a turn can be started at all. `ready: false` means the composer must
 * explain why and refuse to send rather than guessing a model or workspace.
 */
export type ComposerGate = {
  ready: boolean;
  reason: ComposerGateReason | null;
  message: string | null;
};

export type ReasoningEffort = string;

export type ToolType =
  | 'read_file'
  | 'edit_file'
  | 'write_file'
  | 'bash'
  | 'web_search'
  | 'web_fetch'
  | 'todo_write'
  | 'spawn_subagent';

export type ToolCallStatus =
  | 'running'
  | 'needs_approval'
  | 'approved'
  | 'denied'
  | 'completed'
  | 'error';

export type DiffStat = {
  added: number;
  removed: number;
  oldContent?: string;
  newContent?: string;
  hunks?: string[];
};

export type AgentToolCall = {
  id: string;
  toolName: ToolType | string;
  argsSummary: string;
  argsRaw?: Record<string, unknown>;
  status: ToolCallStatus;
  approvalId?: string;
  /** A background child's card never inherits the parent's auto-approval. */
  backgroundChild?: boolean;
  resultSummary?: string;
  diff?: DiffStat;
  exitCode?: number;
  /** Stage 4: true when the tool call was rejected by Skarn policy rather than a process exit failure. */
  policyBlocked?: boolean;
  durationMs?: number;
  startedAt: number;
  /** Phase 9a: a parked question or plan review carried on the approval card. */
  decisionPrompt?: AgentDecisionPrompt;
  /** The answer already sent, once the decision route succeeds. */
  resolution?: AgentDecisionResolution;
  /** True while the answer is in flight; the card's controls stay disabled. */
  decisionSubmitting?: boolean;
  /** Truthful failure text from the decision route (card stays parked). */
  decisionError?: string;
  /** Stage 3: effective risk tier of the action. */
  risk?: RiskLevelDto;
  /** Stage 3: capability class of the action. */
  actionClass?: ActionClassDto;
  /** Stage 3: clocked question timeout metadata. */
  questionTimeout?: QuestionTimeoutDto;
  /** Stage 3: request & turn correlation for question countdown / decision trace. */
  requestId?: string;
  turnId?: string;
  /** Stage 3: attached decision trace for this tool call. */
  decisionTrace?: DecisionTraceDto;
};

export type MessageRole = 'user' | 'assistant' | 'system';

export type MessageImageAttachment = {
  id: string;
  name?: string | null;
  mime_type: string;
  width?: number | null;
  height?: number | null;
  size_bytes: number;
  preview_data_url: string;
};

export type ChatMessage = {
  id: string;
  role: MessageRole;
  content: string;
  thought?: string;
  thoughtDurationSeconds?: number;
  toolCalls?: AgentToolCall[];
  images?: MessageImageAttachment[];
  contextMentions?: ContextMentionDto[];
  status: 'complete' | 'streaming' | 'error';
  timestamp: number;
  isSteer?: boolean;
  isEdited?: boolean;
  forkedFromSessionId?: string;
  /** Stage 3: backend turn id associated with this turn's assistant message. */
  turnId?: string;
  /** P1/P2: backend-attributed model id for this message. */
  modelId?: string;
  /** P1/P2: structured protocol error attached to a failed turn message. */
  error?: ProtocolErrorDto;
  /** P1/P2: preserved terminal error string for cancelled/failed messages. */
  terminalError?: string;
};

export type QueuedPrompt = {
  id: string;
  text: string;
  createdAt: number;
  mode?: PermissionMode;
  /** Full captured request; editing a queue item must preserve its send settings. */
  request?: import('../../bridge/bridge').AgentRequestDto;
  status?: 'queued' | 'starting' | 'failed';
  error?: import('../../bridge/bridge').ProtocolError | null;
};

export type TodoStatus = 'pending' | 'in_progress' | 'completed' | 'blocked';

/** A backend-authored todo (`manage_todo` or explicit user task command). */
export type AgentTodo = {
  id: string;
  /** Authoritative task text (`title` in W1 protocol; `text` legacy alias). */
  text: string;
  status: TodoStatus;
  activeForm?: string;
  updatedAt?: number;
  assignedSubagent?: string;
};

export type SubagentStatus = 'working' | 'idle' | 'done' | 'failed' | 'cancelled';

/** The live child state reported by `subagent_activity.state_changed`. */
export type SubagentLiveState = 'thinking' | 'running_tool' | 'awaiting_approval' | 'done';

export type SubagentArtifact = {
  kind: string;
  path: string;
};

export type SubagentInfo = {
  id: string;
  name: string;
  model: string;
  status: SubagentStatus;
  activeStep?: string;
  /** Phase 9e: the session whose transcript groups this child's result. */
  parentSessionId?: string;
  policy?: 'read_only' | 'full';
  /** The child's final answer (empty for a failed child). */
  result?: string;
  /** The honest failure text; only set when status is `failed`. */
  error?: string;
  artifacts?: SubagentArtifact[];
  /** True until the user opens the parent session/result. */
  unread?: boolean;
  /** Child mission/answer/tool transcript grouped under the parent. */
  messages?: ChatMessage[];
  /** The child's own task prompt (from `subagent_activity.started`). */
  mission?: string;
  /** Live run state reported by the backend for a working child. */
  state?: SubagentLiveState;
  /** The tool currently running in the child, when any. */
  activeTool?: string;
  startedAt?: number;
  completedAt?: number;
};

export type ArtifactKind = 'doc' | 'code' | 'diff' | 'diagram';

export type ArtifactItem = {
  id: string;
  title: string;
  kind: ArtifactKind;
  path: string;
  sizeBytes?: number;
  summary: string;
  createdAt: number;
};

export type AgentSession = {
  id: string;
  title: string;
  createdAt: number | null;
  updatedAt: number | null;
  tokenCount: number;
  costUsd: number;
  branchName?: string;
  isCompacted?: boolean;
  /** True while the backend reports an active request for this session. */
  isRunning?: boolean;
  /** True when a background session finished a turn while inactive and hasn't been viewed yet. */
  hasUnread?: boolean;
  durable?: boolean;
  modelId?: string | null;
  pinned?: boolean;
  reasoningEffort?: string | null;
  lastError?: ProtocolErrorDto | null;
  projectPath?: string | null;
  projectName?: string | null;
  handoffEvents?: SessionModelHandoff[];
  contextUsage?: ContextWindowUsageDto | null;
};

/**
 * Phase 9d — a durable session found under `.selora/agent-sessions/{id}/`. // skarn-v1-migration-compat
 * Only ever populated from the Rust bootstrap; the UI never invents one.
 */
export type ResumableAgentSession = {
  id: string;
  title: string;
  updatedAt: number;
  model?: string;
  mode: string;
  pending?: { kind: string; summary: string };
  compacted: boolean;
  messageCount: number;
  createdAt?: number | null;
  branchName?: string | null;
  pinned?: boolean;
  reasoningEffort?: string | null;
  projectPath?: string | null;
  projectName?: string | null;
};

export type AgentMetrics = {
  totalTokens: number;
  costUsd: number;
  activeToolsCount: number;
  approvedCount: number;
  deniedCount: number;
  latencyMs: number;
};
