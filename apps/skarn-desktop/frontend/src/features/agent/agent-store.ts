// Skarn — Phase Z3 Agent Store
//
// Manages agent sessions, messages, tool executions, approval gates,
// backend-authoritative todos, and hero composer interactions.
// Implemented via React 18 external store subscription pattern.
import type {
  AgentSession,
  AgentToolCall,
  AgentTodo,
  AgentWorkspace,
  ArtifactItem,
  ChatMessage,
  ComposerGate,
  MessageImageAttachment,
  PermissionMode,
  QueuedPrompt,
  ReasoningEffort,
  ResumableAgentSession,
  SessionModelHandoff,
  SubagentInfo,
  SubagentLiveState,
  SubagentStatus,
  ThinkingState,
  TodoStatus,
  AgentMetrics,
} from './types';
import {
  agentDecision,
  clearActiveProject as bridgeClearActiveProject,
  fetchModels,
  handoffSessionModel as bridgeHandoffSessionModel,
  newSession as requestNewSessionCommand,
  deleteSession as deleteSessionCommand,
  listAgentSessions,
  pickFolder,
  retryMessage as bridgeRetryMessage,
  runWorkflow,
  selectProject as bridgeSelectProject,
  sendAgent,
  sendChat,
  setAgentAutoApprove,
  stopChat,
  getAgentsSnapshot,
  queueAgentPrompt,
  updateQueuedAgentPrompt,
  removeQueuedAgentPrompt,
  reorderAgentPromptQueue,
  clearAgentPromptQueue,
  resumeAgentPromptQueue,
  getAgentPreferences,
  updateAgentPreferences,
  subscribeAgentPreferences,
  undoAgentTurn,
  reapplyAgentTurn,
  revokeScopedGrant as bridgeRevokeScopedGrant,
  setQuestionCountdown as bridgeSetQuestionCountdown,
  setSessionReasoningEffort as bridgeSetSessionReasoningEffort,
  setSessionPinned as bridgeSetSessionPinned,
  toggleSessionTask as bridgeToggleSessionTask,
  mutateSessionTasks as bridgeMutateSessionTasks,
  renameAgentSession as bridgeRenameAgentSession,
  type ActionClassDto,
  type AgentPreferencesDto,
  type AgentRequestDto,
  type AgentQueueItemDto,
  type AgentsSnapshotDto,
  switchSession as switchSessionCommand,
  type AgentDecisionResolution,
  type AgentMode,
  type AgentStateChangedPayload,
  type AgentTurnDonePayload,
  type Approval,
  type ApprovalNeededPayload,
  type AttachmentDto,
  type BootstrapState,
  type ChatCompletedPayload,
  type ChatTodoDto,
  type ContextMentionDto,
  type ContextWindowUsageDto,
  type DecisionTraceDto,
  type EditorContextDto,
  type EnvelopeContext,
  type GrantDecisionDto,
  type Model,
  type ModelHandoffEventDto,
  type PlanApproval,
  type PlanPhase,
  type PlanStateChangedPayload,
  type ProtocolErrorDto,
  type QuestionCountdownUpdatedDto,
  type RecentProjectDto,
  type RuleSourceDto,
  type RulesLoadedDto,
  type ScopedGrantDto,
  type ScopedGrantsChangedDto,
  type SessionModelHandedOffDto,
  type SkillSourceDto,
  type SubagentActivityPayload,
  type SubagentCompletedPayload,
  type TodoItem,
  type TodosChangedPayload,
  type ToolCallStartedPayload,
  type ToolResultPayload,
  type TodoDto,
  type TurnCheckpointSummaryDto,
  type UndoConflictDto,
  type WorkflowApproval,
} from '../../bridge/bridge';
import { toastStore } from '../toasts/toast-store';
import { playCue } from '../sound/sound-store';
import { getFrontendSurface, isNativeFrontend } from '../../app/surface';
import { modelReasoningCapability, resolveEffectiveReasoningEffort } from './reasoning';

export type ModelSettings = {
  temperature: number;
  systemInstructions: string;
  customModelId: string;
};

export type AgentState = {
  sessions: AgentSession[];
  pinnedSessionIds: string[];
  /** Phase 9d: durable sessions from Rust (the resume picker). */
  resumableSessions: ResumableAgentSession[];
  activeSessionId: string;
  messages: ChatMessage[];
/** Authoritative `manage_todo` list for the active session (backend-owned). */
  /**
   * The active session's transcript / todos. The maps below keep every
   * backend-known session's copy so a tab switch never invents a blank one.
   */
  transcripts: Record<string, ChatMessage[]>;
  todosBySession: Record<string, AgentTodo[]>;
  todos: AgentTodo[];
  /** Phase 9b: the session's plan phase (hydrated + live). */
  planPhase: PlanPhase;
  /** Phase 9b: the approved/proposed plan, when any. */
  plan: PlanApproval | null;
  subagents: SubagentInfo[];
  /** Phase 9e: completion notifications not yet opened (activity badge). */
  unreadSubagentCount: number;
  /** Phase 9e: the child whose result the UI should reveal (click hook). */
  revealedSubagentId: string | null;
  /** Child transcript open in the dock; valid only under activeSessionId. */
  activeSubagentId: string | null;
  artifacts: ArtifactItem[];
  inFlight: boolean;
  thinkingState: ThinkingState;
  permissionMode: PermissionMode;
  reasoningEffort: ReasoningEffort;
  /** Backend-reported model id only — empty until bootstrap/models_changed arrives. */
  selectedModel: string;
  availableModels: Model[];
  /** Null until the Rust bootstrap reports an open workspace. Never invented. */
  workspace: AgentWorkspace | null;
  /** Pass H1: Active project folder path (`null` = No Project / Scratch mode). */
  activeProjectPath: string | null;
  /** Pass H1: Recently opened workspace folders persisted in settings. */
  recentProjects: RecentProjectDto[];
  /** Pass H1: Mid-session model handoff events for the active session. */
  handoffEvents: SessionModelHandoff[];
  /** Pass H1: Per-session handoff history keyed by session id. */
  handoffEventsBySession: Record<string, SessionModelHandoff[]>;
  /** Active session projected context window telemetry. */
  contextUsage: ContextWindowUsageDto | null;
  /** Per-session projected context window telemetry keyed by session id. */
  contextUsageBySession: Record<string, ContextWindowUsageDto | null>;
  modelSettings: ModelSettings;
  streamingActivityLevel: number;
  promptHistory: string[];
  metrics: AgentMetrics;
  promptQueue: QueuedPrompt[];
  /** A NewSession / SwitchSession command is in flight. */
  sessionBusy: boolean;
  /** Truthful session-command failure (unsupported slice, transport, ...). */
  sessionError: string | null;
  /** P1/P2: transient last turn error for the active session (cleared on turn start/clean completion/dismiss). */
  lastError: ProtocolErrorDto | null;
  /** Stage 3: active & skipped rules sources (global + workspace). */
  rulesInEffect: RuleSourceDto[];
  /** Discovered skills (global + workspace .agents/skills). */
  availableSkills: SkillSourceDto[];
  /** Stage 3: whether the current workspace is trusted. */
  workspaceTrusted: boolean;
  /** Stage 3: effective local-only privacy flag (`workspace_local_only ?? local_only`). */
  effectiveLocalOnly: boolean;
  /** Stage 3: active scoped grants (session + persisted project grants). */
  scopedGrants: ScopedGrantDto[];
  /** Stage 3: turn checkpoints available for Undo/Reapply. */
  turnCheckpoints: TurnCheckpointSummaryDto[];
  /** Stage 3: decision traces keyed by call_id. */
  decisionTracesByCallId: Record<string, DecisionTraceDto>;
  /** Stage 3: ordered decision traces for the active session. */
  sessionTraces: DecisionTraceDto[];
  /** Stage 3: per-session trace history. */
  tracesBySession: Record<string, DecisionTraceDto[]>;
  /** Stage 4: all decision traces across sessions for BottomDock Inspector. */
  allDecisionTraces: DecisionTraceDto[];
  /** Stage 3: explicit checkpoint conflict state when manual edits prevent atomic Undo/Reapply. */
  checkpointConflict: {
    sessionId: string;
    turnId: string;
    action: 'undo' | 'reapply';
    conflicts: UndoConflictDto[];
    message?: string;
  } | null;
  /** Stage 3: turn_id currently executing Undo or Reapply. */
  checkpointBusyTurnId: string | null;
};

const STORED_SETTINGS_KEY = 'skarn:model_settings';
const PINNED_SESSIONS_KEY = 'skarn:agent-pinned-sessions';

function loadPinnedSessionIds(): string[] {
  try {
    const parsed: unknown = JSON.parse(localStorage.getItem(PINNED_SESSIONS_KEY) ?? '[]');
    return Array.isArray(parsed) ? parsed.filter((id): id is string => typeof id === 'string') : [];
  } catch {
    return [];
  }
}

function savePinnedSessionIds(ids: string[]): void {
  try {
    localStorage.setItem(PINNED_SESSIONS_KEY, JSON.stringify(ids));
  } catch {
    // Storage failure does not prevent pinning for the current session.
  }
}

const INITIAL_SESSIONS: AgentSession[] = [];
/**
 * A message a user Stop ended. Additive on the store's `ChatMessage`: the
 * partial text stays, the row renders as finished (not as an error), and the
 * cancelled flag is what distinguishes a stop from a normal completion.
 */
export type CancelledChatMessage = ChatMessage & { cancelled?: boolean };

/** Local failure detail is not carried by Rust's persisted message DTO. */
type TerminalChatMessage = CancelledChatMessage & {
  terminalError?: string;
  error?: ProtocolErrorDto;
};

/**
 * Mark the live assistant row as cancelled by the user. The partial text is
 * kept verbatim — a Stop must never discard what already streamed — and an
 * error status is deliberately not used: a user stop is not a failure.
 * Pure so the cancel contract is testable without a live bridge.
 */
export function markActiveMessageCancelled(messages: ChatMessage[]): ChatMessage[] {
  const index = messages.length - 1;
  if (index < 0 || messages[index]?.role !== 'assistant') return messages;
  const updated: CancelledChatMessage = {
    ...messages[index]!,
    status: 'complete',
    cancelled: true,
  };
  const next = [...messages];
  next[index] = updated;
  return next;
}

/**
 * Mark the live assistant row as failed, appending the surfaced error to the
 * partial text (never replacing it). Pure for the same testability reason.
 */
export function markActiveMessageFailed(
  messages: ChatMessage[],
  message: string,
  error?: ProtocolErrorDto,
  turnId?: string,
): ChatMessage[] {
  const index = messages.length - 1;
  if (index < 0 || messages[index]?.role !== 'assistant') {
    const appended: TerminalChatMessage = {
      id: `msg_${Date.now()}_a_err`,
      role: 'assistant',
      content: `[Error: ${message}]`,
      status: 'error',
      terminalError: message,
      ...(error ? { error } : {}),
      ...(turnId ? { turnId } : {}),
      timestamp: Date.now(),
      toolCalls: [],
    };
    return [...messages, appended];
  }
  const last = messages[index]!;
  const updated: TerminalChatMessage = {
    ...last,
    content: last.content ? `${last.content}\n\n[Error: ${message}]` : `[Error: ${message}]`,
    status: 'error',
    terminalError: message,
    ...(error ? { error } : {}),
    ...(turnId && !last.turnId ? { turnId } : {}),
  };
  const next = [...messages];
  next[index] = updated;
  return next;
}

/**
 * True when a turn ended because the user pressed Stop. The backend reports
 * it as `completed: false` plus the "stopped by user" end message; that is a
 * lifecycle end, never an error.
 */
export function isUserStoppedTurn(completed: boolean, endMessage?: string | null): boolean {
  return !completed && /stopped by user/i.test(endMessage ?? '');
}

/**
 * Session-scoped permission default (Phase 9): auto-approve is never a
 * persisted trust grant. A restart, a reset, or a new session starts here.
 */
const DEFAULT_PERMISSION_MODE: PermissionMode = 'ask_before_changes';

function loadStoredSettings(): ModelSettings {
  try {
    const raw = localStorage.getItem(STORED_SETTINGS_KEY);
    if (raw) {
      const parsed = JSON.parse(raw);
      return {
        temperature: typeof parsed.temperature === 'number' ? parsed.temperature : 0.7,
        systemInstructions: typeof parsed.systemInstructions === 'string' ? parsed.systemInstructions : '',
        customModelId: typeof parsed.customModelId === 'string' ? parsed.customModelId : '',
      };
    }
  } catch {
    // ignore
  }
  return {
    temperature: 0.7,
    systemInstructions: '',
    customModelId: '',
  };
}

function saveStoredSettings(settings: ModelSettings) {
  try {
    localStorage.setItem(STORED_SETTINGS_KEY, JSON.stringify(settings));
  } catch {
    // ignore
  }
}

/** Shown when Rust reports no open workspace. */
export const NO_WORKSPACE_MESSAGE =
  'The agent needs an open folder to read and write files. Open a folder, then connect and refresh models.';

/** Shown when the backend catalog has no usable model. */
export const NO_MODEL_MESSAGE =
  'Choose a provider to start: no model is available to send this prompt to.';

export function findCatalogModel(models: readonly Model[], idOrName: string): Model | undefined {
  const trimmed = idOrName.trim();
  if (!trimmed) return undefined;
  const lower = trimmed.toLowerCase();
  return models.find(
    (model) =>
      model.id === trimmed ||
      model.id.toLowerCase() === lower ||
      model.display_name === trimmed,
  );
}

/**
 * The exact model id a turn may send, or `null` when nothing is known.
 * Only backend-reported catalog entries (or an explicit user-entered override)
 * qualify — we never guess a model id.
 */
export function resolveModelId(snapshot: AgentState): string | null {
  const custom = snapshot.modelSettings.customModelId.trim();
  if (custom) return custom;
  const selected = snapshot.selectedModel.trim();
  if (!selected) return null;
  const matched = findCatalogModel(snapshot.availableModels, selected);
  return matched ? matched.id : null;
}

/** Store permission mode → the AgentMode the backend understands. */
export function toAgentMode(mode: PermissionMode): AgentMode {
  return mode;
}

/** Backend AgentMode (canonical Stage 3 + legacy aliases) → store permission mode. */
export function fromAgentMode(mode: AgentMode | string | null | undefined): PermissionMode {
  if (mode === 'full_access') return 'full_access';
  if (mode === 'auto_edit' || mode === 'auto') return 'auto_edit';
  if (mode === 'read_only' || mode === 'explore') return 'read_only';
  return 'ask_before_changes';
}

/**
 * Gate a send on a real workspace + a real, compatible model. The composer
 * renders the message and disables send; the store refuses the turn for the
 * same reason.
 */
export function getComposerGate(snapshot: AgentState): ComposerGate {
  if (!snapshot.workspace) {
    return { ready: false, reason: 'no_workspace', message: NO_WORKSPACE_MESSAGE };
  }
  const custom = snapshot.modelSettings.customModelId.trim();
  if (custom) {
    const matched = findCatalogModel(snapshot.availableModels, custom);
    if (matched && !matched.available) {
      return {
        ready: false,
        reason: 'unavailable_model',
        message: `Model '${matched.id}' is retired/end-of-life or unavailable. Select an active model from the catalog.`,
      };
    }
    if (matched && matched.tool_capability === 'unsupported') {
      return {
        ready: false,
        reason: 'unsupported_tools',
        message: `Model '${matched.id}' does not support tool calling for agent turns. Choose a tool-capable model.`,
      };
    }
    return { ready: true, reason: null, message: null };
  }

  const selected = snapshot.selectedModel.trim();
  if (!selected || snapshot.availableModels.length === 0) {
    return { ready: false, reason: 'no_model', message: NO_MODEL_MESSAGE };
  }

  const matched = findCatalogModel(snapshot.availableModels, selected);
  if (!matched) {
    return {
      ready: false,
      reason: 'missing_model',
      message: `Selected model '${selected}' is unavailable in the provider catalog. Refresh models or choose another model.`,
    };
  }
  if (!matched.available) {
    return {
      ready: false,
      reason: 'unavailable_model',
      message: `Model '${matched.id}' is retired/end-of-life or unavailable. Select an active model from the catalog.`,
    };
  }
  if (matched.tool_capability === 'unsupported') {
    return {
      ready: false,
      reason: 'unsupported_tools',
      message: `Model '${matched.id}' does not support tool calling for agent turns. Choose a tool-capable model.`,
    };
  }
  return { ready: true, reason: null, message: null };
}

const INITIAL_TODOS: AgentTodo[] = [];

let state: AgentState = {
  sessions: INITIAL_SESSIONS,
  pinnedSessionIds: loadPinnedSessionIds(),
  activeSessionId: '',
  resumableSessions: [],
  messages: [],
  transcripts: {},
  todosBySession: {},
  todos: INITIAL_TODOS,
  planPhase: 'executing',
  plan: null,
  subagents: [],
  unreadSubagentCount: 0,
  revealedSubagentId: null,
  activeSubagentId: null,
  artifacts: [],
  inFlight: false,
  thinkingState: 'breathing',
  permissionMode: DEFAULT_PERMISSION_MODE,
  reasoningEffort: 'medium',
  selectedModel: '',
  availableModels: [],
  workspace: null,
  activeProjectPath: null,
  recentProjects: [],
  handoffEvents: [],
  handoffEventsBySession: {},
  contextUsage: null,
  contextUsageBySession: {},
  modelSettings: loadStoredSettings(),
  streamingActivityLevel: 0,
  promptHistory: [
    'Explain this file',
    'Find a bug in the selection',
    'Summarize the workspace',
  ],
  metrics: {
    totalTokens: 0,
    costUsd: 0,
    activeToolsCount: 0,
    approvedCount: 0,
    deniedCount: 0,
    latencyMs: 0,
  },
  promptQueue: [],
  sessionBusy: false,
  sessionError: null,
  lastError: null,
  rulesInEffect: [],
  availableSkills: [],
  workspaceTrusted: false,
  effectiveLocalOnly: false,
  scopedGrants: [],
  turnCheckpoints: [],
  decisionTracesByCallId: {},
  sessionTraces: [],
  tracesBySession: {},
  allDecisionTraces: [],
  checkpointConflict: null,
  checkpointBusyTurnId: null,
};

function normalizeTodoStatus(status: string | undefined): TodoStatus {
  if (status === 'completed') return 'completed';
  if (status === 'in_progress') return 'in_progress';
  if (status === 'blocked') return 'blocked';
  return 'pending';
}

/** Protocol todo → the plan-spine row shape. Text is the task; no invented fields. */
function todoFromDto(todo: TodoDto): AgentTodo {
  return {
    id: todo.id,
    text: (todo.title ?? todo.text ?? '').trim(),
    status: normalizeTodoStatus(todo.status),
    ...(todo.active_form ? { activeForm: todo.active_form } : {}),
    ...(typeof todo.updated_at === 'number' ? { updatedAt: todo.updated_at } : {}),
    ...(todo.assigned_subagent ? { assignedSubagent: todo.assigned_subagent } : {}),
  };
}

/**
 * A `manage_todo` payload may also arrive as a markdown checklist. Read it
 * without inventing rows; `null` means "no checklist in this text".
 */
export function extractMarkdownChecklist(text: string): AgentTodo[] | null {
  const lines = text.split('\n');
  const todos: AgentTodo[] = [];
  let idx = 0;
  for (const line of lines) {
    const trimmed = line.trim();
    const match =
      trimmed.match(/^[-*]\s*\[([ xX/\\-])\]\s*(.+)$/) ||
      trimmed.match(/^\d+\.\s*\[([ xX/\\-])\]\s*(.+)$/);
    if (match) {
      const mark = match[1].toLowerCase();
      const title = match[2].trim();
      if (!title) continue;
      const status: TodoStatus =
        mark === 'x' ? 'completed' : mark === '/' ? 'in_progress' : 'pending';
      todos.push({
        id: `todo_md_${idx++}`,
        text: title,
        status,
      });
    }
  }
  return todos.length > 0 ? todos : null;
}

/**
 * Parse a `manage_todo` argument payload (array, object list, JSON string or
 * checklist) into plan rows. Malformed entries are dropped, never guessed.
 */
export function parseModelTodos(input: unknown): AgentTodo[] | null {
  if (!input) return null;

  if (Array.isArray(input)) {
    const todos: AgentTodo[] = [];
    input.forEach((item, idx) => {
      if (typeof item === 'string') {
        const trimmed = item.trim();
        if (trimmed) {
          todos.push({
            id: `todo_${Date.now()}_${idx}`,
            text: trimmed,
            status: 'pending',
          });
        }
      } else if (item && typeof item === 'object') {
        const itemObj = item as Record<string, unknown>;
        const title = String(itemObj.title || itemObj.task || itemObj.text || itemObj.name || '').trim();
        if (!title) return;
        const rawStatus = String(itemObj.status || '').toLowerCase();
        const status: TodoStatus =
          rawStatus === 'completed' || rawStatus === 'done' || itemObj.completed === true
            ? 'completed'
            : rawStatus === 'in_progress' || rawStatus === 'active' || rawStatus === 'working'
              ? 'in_progress'
              : 'pending';
        todos.push({
          id: String(itemObj.id || `todo_${Date.now()}_${idx}`),
          text: title,
          status,
          assignedSubagent: itemObj.assignedSubagent ? String(itemObj.assignedSubagent) : undefined,
        });
      }
    });
    return todos.length > 0 ? todos : null;
  }

  if (typeof input === 'string') {
    try {
      const parsed = JSON.parse(input);
      if (Array.isArray(parsed)) return parseModelTodos(parsed);
      if (parsed && typeof parsed === 'object') {
        const parsedObj = parsed as Record<string, unknown>;
        const list = parsedObj.todos || parsedObj.tasks || parsedObj.steps || parsedObj.items;
        if (Array.isArray(list)) return parseModelTodos(list);
      }
    } catch {
      // Not JSON, try checklist
    }
    return extractMarkdownChecklist(input);
  }

  return null;
}

type Listener = () => void;
const listeners = new Set<Listener>();

const PENDING_APPROVAL_PREFIX = 'msg_pending_';

/**
 * Map the backend's authoritative session todos (ChatStateDto.todos once 9b
 * lands) without inventing titles. A malformed status falls back to `pending`
 * because that is the least-claiming state, never `completed`.
 */
export function parseSessionTodos(todos: ChatTodoDto[] | undefined): AgentTodo[] {
  if (!todos || todos.length === 0) return [];
  return todos
    .map((todo) => todoFromDto(todo))
    .filter((todo) => todo.text !== '');
}

function updateToolCallCard(
  approvalId: string,
  update: Partial<AgentToolCall>,
): void {
  const apply = (messages: ChatMessage[]) => messages.map((message) => ({
    ...message,
    toolCalls: message.toolCalls?.map((call) =>
      call.approvalId === approvalId ? { ...call, ...update } : call,
    ),
  }));
  // A child approval is mirrored in both transcripts: the parent's awareness
  // card and the child's own card share one decision/status.
  state = {
    ...state,
    messages: apply(state.messages),
    subagents: state.subagents.map((child) =>
      child.messages?.some((message) =>
        message.toolCalls?.some((call) => call.approvalId === approvalId),
      )
        ? { ...child, messages: apply(child.messages) }
        : child,
    ),
  };
  notify();
}

function decisionErrorMessage(error: unknown): string {
  const message =
    error && typeof error === 'object' && 'message' in error
      ? String((error as { message: unknown }).message)
      : typeof error === 'string'
        ? error
        : 'The decision could not be sent. Try again.';
  return message || 'The decision could not be sent. Try again.';
}

function sessionCommandError(
  action: 'create' | 'switch' | 'delete' | 'retry',
  error: unknown,
): string {
  const code =
    error && typeof error === 'object' && 'code' in error
      ? String((error as { code: unknown }).code)
      : '';
  if (code === 'unsupported_phase_slice') {
    return action === 'create'
      ? 'Creating agent sessions is not supported by this backend build yet.'
      : action === 'switch'
        ? 'Switching agent sessions is not supported by this backend build yet.'
        : action === 'delete'
          ? 'Deleting agent sessions is not supported by this backend build yet.'
          : 'Retrying a turn is not supported by this backend build yet.';
  }
  const prefix =
    action === 'create'
      ? 'Could not create an agent session: '
      : action === 'switch'
        ? 'Could not switch agent sessions: '
        : action === 'delete'
          ? 'Could not delete the agent session: '
          : 'Could not retry the turn: ';
  return `${prefix}${decisionErrorMessage(error)}`;
}

/**
 * Phase 9e: the dedupe ledger. A child id reaches this store once, ever;
 * a replayed protocol event or a duplicate completion is ignored rather
 * than producing a second toast/badge/result.
 */
const completedSubagentIds = new Set<string>();

function countUnreadSubagents(subagents: SubagentInfo[]): number {
  return subagents.reduce((count, subagent) => (subagent.unread ? count + 1 : count), 0);
}

const SUBAGENT_NAME_MAX = 48;

/**
 * A child's display name comes from the backend's `started.name`, else the
 * first non-empty mission line collapsed to one line, else a stable id suffix.
 */
export function subagentDisplayName(
  name: string | null | undefined,
  mission: string | null | undefined,
  childId: string,
): string {
  const explicit = name?.trim();
  if (explicit) return explicit;
  const firstLine = mission
    ?.split(/\r?\n/)
    .map((line) => line.replace(/\s+/g, ' ').trim())
    .find((line) => line.length > 0);
  if (firstLine) {
    return firstLine.length > SUBAGENT_NAME_MAX
      ? `${firstLine.slice(0, SUBAGENT_NAME_MAX - 1).trimEnd()}…`
      : firstLine;
  }
  return `Subagent ${childId.slice(-8)}`;
}

/** A completion must keep a started name, not downgrade to `<id>`. */
function meaningfulSubagentName(child: SubagentInfo | undefined): string | null {
  if (!child) return null;
  const name = child.name?.trim();
  if (!name || name === child.id || name === `subagent-${child.id}`) return null;
  return name;
}

function isTerminalChildStatus(status: SubagentStatus): boolean {
  return status === 'done' || status === 'failed' || status === 'cancelled';
}

function finalizeChildMessages(
  messages: ChatMessage[] | undefined,
  status: 'complete' | 'error',
): ChatMessage[] | undefined {
  return messages?.map((message) =>
    message.role === 'assistant' && message.status === 'streaming'
      ? { ...message, status }
      : message,
  );
}

function subagentFallback(childId: string, parentSessionId: string): SubagentInfo {
  return {
    id: childId,
    name: subagentDisplayName(undefined, undefined, childId),
    model: 'Auto',
    status: 'working',
    parentSessionId,
    startedAt: Date.now(),
  };
}

/** Child activity is kept in its own ledger; the parent transcript is untouched. */
function updateChildSubagent(
  childId: string,
  parentSessionId: string,
  update: (child: SubagentInfo) => SubagentInfo,
): void {
  const knownParent = parentSessionId === state.activeSessionId ||
    state.sessions.some((session) => session.id === parentSessionId);
  if (!parentSessionId || !knownParent) return;
  const existing = state.subagents.find((child) => child.id === childId);
  const base = existing ?? subagentFallback(childId, parentSessionId);
  const updated = update({ ...base, parentSessionId });
  const subagents = existing
    ? state.subagents.map((child) => (child.id === childId ? updated : child))
    : [...state.subagents, updated];
  state = { ...state, subagents, unreadSubagentCount: countUnreadSubagents(subagents) };
}

function activeChildStillBelongs(
  childId: string | null,
  activeSessionId: string,
  subagents: SubagentInfo[],
): string | null {
  if (!childId) return null;
  const child = subagents.find((entry) => entry.id === childId);
  return child && child.parentSessionId === activeSessionId ? childId : null;
}

/** Derive the same compact tool target the parent transcript shows. */
function summarizeToolArgs(argsJson: string, toolName: string): {
  argsSummary: string;
  argsRaw?: Record<string, unknown>;
} {
  let argsRaw: Record<string, unknown> | undefined;
  try {
    const parsed: unknown = JSON.parse(argsJson);
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) {
      argsRaw = parsed as Record<string, unknown>;
      if ('path' in argsRaw) return { argsSummary: String(argsRaw.path), argsRaw };
      if ('command' in argsRaw) return { argsSummary: String(argsRaw.command), argsRaw };
      if ('query' in argsRaw) return { argsSummary: String(argsRaw.query), argsRaw };
      return { argsSummary: JSON.stringify(argsRaw), argsRaw };
    }
  } catch {
    // Not JSON: the raw argument text is the honest summary.
  }
  return { argsSummary: argsJson || toolName, ...(argsRaw ? { argsRaw } : {}) };
}

type ChildApprovalTarget = { childId: string; toolName: string };

/** HEAD's child approval carries `subagent_id`; older payloads tag the tool. */
function childApprovalTarget(payload: ApprovalNeededPayload): ChildApprovalTarget | null {
  if (payload.subagent_id?.trim()) {
    return {
      childId: payload.subagent_id.trim(),
      toolName: payload.tool_name.replace(/^Subagent\s*\[[^\]]+\]\s*:\s*/i, '').trim() || payload.tool_name,
    };
  }
  const match = payload.tool_name.match(/^Subagent\s*\[([^\]]+)\]\s*:\s*(.+)$/i);
  if (!match || !match[1]?.trim()) return null;
  return { childId: match[1].trim(), toolName: match[2]!.trim() || payload.tool_name };
}

/** Append to the child's last assistant message, or open one for this activity. */
function withChildAssistant(
  child: SubagentInfo,
  childId: string,
  update: (message: ChatMessage) => ChatMessage,
): ChatMessage[] {
  const messages = [...(child.messages ?? [])];
  const lastIndex = messages.length - 1;
  if (lastIndex >= 0 && messages[lastIndex]?.role === 'assistant') {
    messages[lastIndex] = update(messages[lastIndex]!);
    return messages;
  }
  messages.push(update({
    id: `subagent-${childId}-assistant`,
    role: 'assistant',
    content: '',
    status: 'streaming',
    timestamp: Date.now(),
    toolCalls: [],
  }));
  return messages;
}

/**
 * A child approval follows the child's `tool_call_started`. Upgrade that live
 * running card in place so its `call_id` still receives the later result; a
 * missing live card becomes a new approval card. The parent's awareness card
 * is appended by `handleApprovalNeeded` independently.
 */
function attachChildApprovalCard(
  payload: ApprovalNeededPayload,
  target: ChildApprovalTarget,
): void {
  childApprovalOwners.set(payload.approval_id, {
    childId: target.childId,
    parentSessionId: payload.session_id,
  });
  const approvalCall: WorkflowToolCall = {
    id: `call_appr_${payload.approval_id}`,
    toolName: target.toolName,
    argsSummary: payload.plan?.summary || payload.path_or_command,
    status: 'needs_approval',
    approvalId: payload.approval_id,
    backgroundChild: true,
    workflow: payload.workflow,
    decisionPrompt: payload.prompt,
    plan: payload.plan,
    diff: !payload.workflow && !payload.plan && payload.diff_or_input
      ? { added: 1, removed: 0, hunks: [payload.diff_or_input] }
      : undefined,
    startedAt: Date.now(),
  };
  updateChildSubagent(target.childId, payload.session_id, (child) => {
    const messages = [...(child.messages ?? [])];
    // A replayed approval updates the existing card, never duplicates it.
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index]!;
      if (!message.toolCalls?.some((call) => call.approvalId === payload.approval_id)) continue;
      messages[index] = {
        ...message,
        toolCalls: message.toolCalls.map((call) =>
          call.approvalId === payload.approval_id ? { ...call, ...approvalCall, id: call.id } : call,
        ),
      };
      return {
        ...child,
        messages,
        status: 'working',
        state: 'awaiting_approval',
        activeTool: target.toolName,
        activeStep: `Awaiting approval: ${target.toolName}`,
      };
    }
    for (let index = messages.length - 1; index >= 0; index -= 1) {
      const message = messages[index]!;
      if (message.role !== 'assistant') continue;
      const calls = message.toolCalls ?? [];
      const runningIndex = calls.reduce(
        (found, call, callIndex) =>
          call.toolName === target.toolName && call.status === 'running' && !call.approvalId
            ? callIndex
            : found,
        -1,
      );
      if (runningIndex < 0) continue;
      const running = calls[runningIndex]!;
      messages[index] = {
        ...message,
        toolCalls: calls.map((call, callIndex) =>
          callIndex === runningIndex
            ? { ...running, ...approvalCall, id: running.id, startedAt: running.startedAt }
            : call,
        ),
      };
      return {
        ...child,
        messages,
        status: 'working',
        state: 'awaiting_approval',
        activeTool: target.toolName,
        activeStep: `Awaiting approval: ${target.toolName}`,
      };
    }
    const lastIndex = messages.length - 1;
    if (lastIndex >= 0 && messages[lastIndex]?.role === 'assistant') {
      const message = messages[lastIndex]!;
      messages[lastIndex] = {
        ...message,
        toolCalls: [...(message.toolCalls ?? []), approvalCall],
      };
    } else {
      messages.push({
        id: `subagent-${target.childId}-approval`,
        role: 'assistant',
        content: '',
        status: 'streaming',
        timestamp: Date.now(),
        toolCalls: [approvalCall],
      });
    }
    return {
      ...child,
      messages,
      status: 'working',
      state: 'awaiting_approval',
      activeTool: target.toolName,
      activeStep: `Awaiting approval: ${target.toolName}`,
    };
  });
  notify();
}

/**
 * A `run_workflow` card also carries the §18.1 confirmation payload (script,
 * confirmed command set, cost cap) so the chat renders the same grant the
 * approval carries. `types.ts` is outside this slice's edit set, so the field
 * rides an intersection rather than growing `AgentToolCall` itself.
 */
export type WorkflowToolCall = AgentToolCall & {
  workflow?: WorkflowApproval;
  /** Phase 9b: the plan payload on an `exit_plan_mode` card. */
  plan?: PlanApproval;
  approvalSubmitting?: boolean;
};

/** Map the bridge's snake_case todo items onto the dock's `AgentTodo`. */
export function todosFromSnapshot(items: Array<TodoItem | TodoDto> | undefined): AgentTodo[] {
  if (!items) return [];
  return items
    .flatMap((item) => {
      const title = item.title ?? ('text' in item ? item.text : undefined) ?? '';
      if (!title.trim()) return [];
      return [{
        id: item.id || `todo_${title}`,
        text: title,
        status: normalizeTodoStatus(item.status),
        ...(item.active_form ? { activeForm: item.active_form } : {}),
        ...(typeof item.updated_at === 'number' ? { updatedAt: item.updated_at } : {}),
      }];
    });
}

/** Validate a plan payload before it drives the approval card. */
export function validPlanApproval(
  plan: PlanApproval | null | undefined,
): plan is PlanApproval {
  return Boolean(
    plan &&
      Array.isArray(plan.steps) &&
      plan.steps.length > 0 &&
      plan.steps.every((step) => typeof step === 'string' && step.trim()),
  );
}

/**
 * The plan payload from an `exit_plan_mode` call's arguments. The
 * authoritative repeat rides `approval_needed`; this lets the running card
 * render before that arrives, without inventing steps.
 */
export function planApprovalFromArgs(
  args: Record<string, unknown> | undefined,
): PlanApproval | undefined {
  if (!args || !Array.isArray(args.plan)) return undefined;
  const steps = args.plan.filter(
    (step): step is string => typeof step === 'string' && Boolean(step.trim()),
  );
  if (steps.length === 0) return undefined;
  return {
    summary: typeof args.summary === 'string' ? args.summary : undefined,
    steps,
  };
}

/** §18.1's workflow-level cap default, mirroring `WorkflowApprovalDto`. */
const DEFAULT_WORKFLOW_MAX_COST_USD = 5;

/**
 * The confirmation payload from a `run_workflow` call's arguments — the
 * `tool_call_started` event carries the same four fields the `approval_needed`
 * event then repeats authoritatively. A malformed/absent field falls to the
 * same defaults Rust applies (empty list, §18.1 cap) instead of inventing one.
 */
export function workflowApprovalFromArgs(
  args: Record<string, unknown> | undefined,
): WorkflowApproval | undefined {
  if (!args) return undefined;
  const name = typeof args.name === 'string' ? args.name : '';
  const script = typeof args.script === 'string' ? args.script : '';
  if (!name && !script) return undefined;
  const commands = Array.isArray(args.commands)
    ? args.commands.filter((command): command is string => typeof command === 'string')
    : [];
  const cap = args.max_cost_usd;
  return {
    name,
    script,
    commands,
    max_cost_usd:
      typeof cap === 'number' && Number.isFinite(cap) && cap > 0
        ? cap
        : DEFAULT_WORKFLOW_MAX_COST_USD,
  };
}

// Workspace/core-instance identity only — `session_id` stays null here. Rust
// dispatch rejects a session on the envelope for every command except the
// session-scoped ones, so only sessionEnvelopeContext() may add it.
let context: EnvelopeContext | null = null;
let activeRequestId: string | null = null;
export function estimateSessionTokens(
  messages: readonly ChatMessage[],
  reportedTotalTokens = 0,
): number {
  let chars = 0;
  for (const msg of messages) {
    chars += msg.content.length;
    if (msg.toolCalls) {
      for (const call of msg.toolCalls) {
        chars +=
          call.toolName.length +
          (call.argsSummary?.length ?? 0) +
          (call.resultSummary?.length ?? 0) +
          8;
      }
    }
  }
  return Math.max(Math.floor(chars / 4), reportedTotalTokens);
}

function handoffIdentity(event: Pick<ModelHandoffEventDto, 'from_model_id' | 'to_model_id' | 'mode' | 'timestamp'>): string {
  return `${event.timestamp}:${event.from_model_id}:${event.to_model_id}:${event.mode}`;
}

function mergeHandoffEvents(
  incoming: readonly ModelHandoffEventDto[] | undefined,
  existing: readonly SessionModelHandoff[] | undefined,
): SessionModelHandoff[] {
  const existingList = existing ?? [];
  if (!incoming || incoming.length === 0) return [...existingList];
  const byKey = new Map<string, SessionModelHandoff>();
  for (const item of existingList) {
    byKey.set(handoffIdentity(item), item);
  }
  const merged: SessionModelHandoff[] = [];
  for (const ev of incoming) {
    const prev = byKey.get(handoffIdentity(ev));
    merged.push(prev?.afterMessageId !== undefined ? { ...ev, afterMessageId: prev.afterMessageId } : { ...ev });
  }
  return merged;
}

type SessionView = Pick<AgentState, 'messages' | 'todos' | 'plan' | 'planPhase' | 'inFlight' |
  'thinkingState' | 'metrics' | 'promptQueue' | 'streamingActivityLevel' | 'permissionMode' | 'lastError' | 'handoffEvents'> & {
  requestId: string | null;
  reasoningEffort: string | null;
};
const sessionViews = new Map<string, SessionView>();
const dismissedSessionErrors = new Map<string, string>();

function sessionErrorKey(error: ProtocolErrorDto): string {
  return `${error.code}:${error.http_status ?? ''}:${error.message}`;
}

function isLatestTurnCleanComplete(messages: readonly ChatMessage[]): boolean {
  const last = messages[messages.length - 1];
  return Boolean(last && last.role === 'assistant' && last.status === 'complete' && !(last as CancelledChatMessage).cancelled);
}

function updateSessionRuntime(
  sessionId: string,
  patch: Partial<Pick<AgentSession, 'isRunning' | 'lastError' | 'hasUnread' | 'contextUsage'>>,
): AgentSession[] {
  return state.sessions.map((session) =>
    session.id === sessionId ? { ...session, ...patch } : session,
  );
}

function updateSessionLastError(sessionId: string, lastError: ProtocolErrorDto | null): AgentSession[] {
  return updateSessionRuntime(sessionId, { lastError });
}
// Explicit Retry invalidates metadata on its old tail. Weak keys disappear
// with those messages, without granting a replacement turn their old status.
const retriedMessages = new WeakSet<ChatMessage>();
let routingSessionEvent = false;
let hydratingSnapshot = false;
let preferencesRevision = -1;
let preferencesStarted = false;
let pendingModelSelection: { id: string; token: number } | null = null;
let nextModelSelectionToken = 0;
let explicitModelSelection: string | null = null;
let lastBootstrapSequence = -1;
let lastBootstrapCoreId: string | null = null;
let selectedWorkspaceId: string | null = null;
let selectedSessionId = '';
let refreshProjection: (() => Promise<void>) | null = null;

function activeCatalogModel(snapshot: AgentState = state): Model | undefined {
  const target = resolveModelId(snapshot) ?? snapshot.selectedModel;
  return target ? findCatalogModel(snapshot.availableModels, target) : undefined;
}

function resolvedEffortForState(
  rawEffort: string | null | undefined,
  snapshot: AgentState = state,
): string {
  const model = activeCatalogModel(snapshot);
  const resolved = resolveEffectiveReasoningEffort(rawEffort, modelReasoningCapability(model));
  return resolved ?? '';
}

function applyPreferences(preferences: AgentPreferencesDto): void {
  if (preferences.revision < preferencesRevision) return;
  preferencesRevision = preferences.revision;
  const activeView = state.activeSessionId ? sessionViews.get(state.activeSessionId) : undefined;
  const activeSession = state.sessions.find((s) => s.id === state.activeSessionId);
  const sessionHasExplicitEffort = Boolean(activeView?.reasoningEffort ?? activeSession?.reasoningEffort);
  const prefModel = preferences.selectedModel.trim();
  if (pendingModelSelection && prefModel.toLowerCase() === pendingModelSelection.id.trim().toLowerCase()) {
    pendingModelSelection = null;
  }
  const nextSelectedModel =
    pendingModelSelection !== null
      ? pendingModelSelection.id
      : preferences.selectedModel;
  const nextSnapshot: AgentState = {
    ...state,
    modelSettings: {
      temperature: preferences.temperature,
      systemInstructions: preferences.systemInstructions,
      customModelId: preferences.customModelId,
    },
    selectedModel: nextSelectedModel,
  };
  const nextEffort = sessionHasExplicitEffort
    ? resolvedEffortForState(activeView?.reasoningEffort ?? activeSession?.reasoningEffort, nextSnapshot)
    : resolvedEffortForState(preferences.reasoningEffort, nextSnapshot);
  state = {
    ...nextSnapshot,
    reasoningEffort: nextEffort,
  };
  notify();
}

async function patchPreferences(patch: Partial<Omit<AgentPreferencesDto, 'revision'>>): Promise<void> {
  if (!isNativeFrontend()) return;
  await updateAgentPreferences(patch).then(applyPreferences).catch((error: unknown) => {
    toastStore.pushLocal('error', `Could not save agent preferences: ${decisionErrorMessage(error)}`);
    throw error;
  });
}

const ALLOWED_MESSAGE_IMAGE_MIMES = new Set(['image/png', 'image/jpeg', 'image/webp', 'image/gif']);
const MAX_MESSAGE_IMAGE_BYTES = 5 * 1024 * 1024;
const MAX_MESSAGE_IMAGES = 4;

function imageAttachmentsFromDtos(attachments?: AttachmentDto[]): MessageImageAttachment[] {
  if (!attachments || attachments.length === 0) return [];
  const out: MessageImageAttachment[] = [];
  for (let idx = 0; idx < attachments.length; idx += 1) {
    if (out.length >= MAX_MESSAGE_IMAGES) break;
    const item = attachments[idx]!;
    if (item.kind !== 'image') continue;
    const mime = (item.mime_type ?? '').trim().toLowerCase();
    if (!ALLOWED_MESSAGE_IMAGE_MIMES.has(mime)) continue;
    const raw = (item.data_base64 ?? '').trim();
    if (!raw) continue;
    let base64Part = raw;
    if (raw.startsWith('data:')) {
      const commaIdx = raw.indexOf(',');
      if (commaIdx === -1) continue;
      const header = raw.slice(5, commaIdx).toLowerCase();
      const headerMime = header.split(';')[0]?.trim() ?? '';
      if (headerMime !== mime || !header.includes(';base64')) continue;
      base64Part = raw.slice(commaIdx + 1);
    }
    const cleaned = base64Part.replace(/\s+/g, '');
    if (!cleaned || cleaned.length % 4 !== 0 || !/^[A-Za-z0-9+/]+={0,2}$/.test(cleaned)) continue;
    const pad = cleaned.endsWith('==') ? 2 : cleaned.endsWith('=') ? 1 : 0;
    const sizeBytes = Math.floor((cleaned.length / 4) * 3) - pad;
    if (sizeBytes <= 0 || sizeBytes > MAX_MESSAGE_IMAGE_BYTES) continue;
    out.push({
      id: `local-img-${Date.now()}-${idx}`,
      name: item.name?.trim() || null,
      mime_type: mime,
      width: item.width ?? null,
      height: item.height ?? null,
      size_bytes: sizeBytes,
      preview_data_url: `data:${mime};base64,${cleaned}`,
    });
  }
  return out;
}

function queueFromDto(queue: AgentQueueItemDto[]): QueuedPrompt[] {
  return queue.map((item) => ({
    id: item.request_id, text: item.request.prompt, createdAt: item.created_at,
    mode: fromAgentMode(item.request.mode),
    request: item.request,
    status: item.status, error: item.error,
  }));
}

function capturedRequest(
  text: string,
  mode = state.permissionMode,
  editorContext?: EditorContextDto,
  attachments?: AttachmentDto[],
  contextMentions?: ContextMentionDto[],
): AgentRequestDto {
  const effectiveEffort = resolvedEffortForState(state.reasoningEffort);
  return {
    session_id: state.activeSessionId, prompt: text, model_id: resolveModelId(state),
    mode: toAgentMode(mode),
    ...(effectiveEffort ? { reasoning_effort: effectiveEffort } : {}),
    system_instructions: state.modelSettings.systemInstructions, temperature: state.modelSettings.temperature,
    ...(editorContext ? { editor_context: editorContext } : {}),
    ...(attachments && attachments.length > 0 ? { attachments } : {}),
    ...(contextMentions && contextMentions.length > 0 ? { context_mentions: contextMentions } : {}),
  };
}

function selectSessionView(sessionId: string, clearChildSelection = false) {
  const view = sessionViews.get(sessionId);
  const session = state.sessions.find((entry) => entry.id === sessionId);
  const rawEffort = view?.reasoningEffort ?? session?.reasoningEffort ?? state.reasoningEffort;
  const nextEffort = resolvedEffortForState(rawEffort);
  activeRequestId = view?.requestId ?? null;
  const nextSessions = routingSessionEvent
    ? state.sessions
    : state.sessions.map((entry) =>
        entry.id === sessionId && entry.hasUnread ? { ...entry, hasUnread: false } : entry,
      );
  state = {
    ...state,
    sessions: nextSessions,
    activeSessionId: sessionId,
    activeSubagentId: clearChildSelection
      ? activeChildStillBelongs(state.activeSubagentId, sessionId, state.subagents)
      : state.activeSubagentId,
    messages: view?.messages ?? state.transcripts[sessionId] ?? [],
    todos: view?.todos ?? state.todosBySession[sessionId] ?? [],
    plan: view?.plan ?? null,
    planPhase: view?.planPhase ?? 'executing',
    inFlight: view?.inFlight ?? false,
    thinkingState: view?.thinkingState ?? 'breathing',
    metrics: view?.metrics ?? { totalTokens: 0, costUsd: 0, activeToolsCount: 0, approvedCount: 0, deniedCount: 0, latencyMs: 0 },
    promptQueue: view?.promptQueue ?? [],
    streamingActivityLevel: view?.streamingActivityLevel ?? 0,
    permissionMode: view?.permissionMode ?? DEFAULT_PERMISSION_MODE,
    reasoningEffort: nextEffort,
    lastError: view?.lastError ?? session?.lastError ?? null,
    handoffEvents: view?.handoffEvents ?? state.handoffEventsBySession[sessionId] ?? [],
    contextUsage: state.contextUsageBySession[sessionId] ?? session?.contextUsage ?? null,
    sessionTraces: state.tracesBySession[sessionId] ?? [],
  };
}

/**
 * The request that raised each parked approval, keyed by `approval_id`.
 * `AgentDecision` must target *that* request — the global `activeRequestId`
 * may already belong to a newer turn (or be null after a reload), which
 * would silently lose the decision.
 */
const pendingApprovalRequests = new Map<string, string>();
/** Which child (and its parent session) owns a parked child approval card. */
const childApprovalOwners = new Map<string, { childId: string; parentSessionId: string }>();

type WorkflowConfirmation = {
  requestId: string;
  sessionId: string;
  context: EnvelopeContext | null;
  workflow: WorkflowApproval | null;
  submitting: boolean;
  accepted: boolean;
};
const workflowConfirmations = new Map<string, WorkflowConfirmation>();
const terminalRequests = new Set<string>();

/**
 * A finished child can no longer answer its parked cards. Close the child
 * transcript's cards (and the parent awareness copies) truthfully.
 */
function closeChildApprovalCards(childId: string, sessionId: string, reason: string): void {
  terminalRequests.add(childId);
  const approvals = new Set([...pendingApprovalRequests]
    .filter(([, request]) => request === childId).map(([approval]) => approval));
  for (const [approval, owner] of childApprovalOwners) {
    if (owner.childId === childId) approvals.add(approval);
  }
  for (const approval of approvals) {
    pendingApprovalRequests.delete(approval);
    childApprovalOwners.delete(approval);
  }
  if (approvals.size === 0) return;
  const update = (messages: ChatMessage[]) => messages.map((message) => ({
    ...message,
    toolCalls: message.toolCalls?.map((call) =>
      call.approvalId && approvals.has(call.approvalId) && call.status === 'needs_approval'
        ? { ...call, status: 'denied' as const, decisionSubmitting: false, resultSummary: reason }
        : call),
  }));
  const view = sessionViews.get(sessionId);
  if (view) sessionViews.set(sessionId, { ...view, messages: update(view.messages) });
  const subagents = state.subagents.map((child) => {
    if (child.id !== childId || !child.messages?.some((message) =>
      message.toolCalls?.some((call) => call.approvalId && approvals.has(call.approvalId)),
    )) return child;
    return { ...child, messages: update(child.messages), activeTool: undefined };
  });
  state = {
    ...state,
    subagents,
    messages: state.activeSessionId === sessionId ? update(state.messages) : state.messages,
    transcripts: Object.prototype.hasOwnProperty.call(state.transcripts, sessionId)
      ? { ...state.transcripts, [sessionId]: update(state.transcripts[sessionId] ?? []) }
      : state.transcripts,
  };
}

function updateWorkflowConfirmationCard(approvalId: string, update: Partial<WorkflowToolCall>) {
  state = {
    ...state,
    messages: state.messages.map((message) => ({
      ...message,
      toolCalls: message.toolCalls?.map((call) =>
        call.approvalId === approvalId ? { ...call, ...update } : call,
      ),
    })),
  };
  notify();
}

function workflowConfirmationError(approvalId: string, error: unknown) {
  const message = error && typeof error === 'object' && 'message' in error
    ? String(error.message)
    : typeof error === 'string' ? error : 'Request failed. Try again.';
  const acceptedRunNote = workflowConfirmations.get(approvalId)?.accepted
    ? '\nThe workflow already started. Retry Approve to record the decision without starting another run.'
    : '';
  updateWorkflowConfirmationCard(approvalId, {
    resultSummary: `Workflow confirmation failed: ${message}${acceptedRunNote}`,
    approvalSubmitting: false,
  });
}

function validWorkflowApproval(workflow: WorkflowApproval | null | undefined): workflow is WorkflowApproval {
  return Boolean(
    workflow &&
    typeof workflow.name === 'string' &&
    typeof workflow.script === 'string' && workflow.script.trim() &&
    Array.isArray(workflow.commands) && workflow.commands.every((command) => typeof command === 'string') &&
    Number.isFinite(workflow.max_cost_usd) && workflow.max_cost_usd > 0,
  );
}

async function submitWorkflowConfirmation(
  approvalId: string,
  decision: 'approve' | 'deny' | 'approve_all',
): Promise<void> {
  const confirmation = workflowConfirmations.get(approvalId);
  if (confirmation?.submitting) return;
  const card = state.messages.flatMap((message) => message.toolCalls ?? [])
    .find((call) => call.approvalId === approvalId);
  if (!card || card.status !== 'needs_approval') return;
  if (decision !== 'approve' && decision !== 'deny') {
    workflowConfirmationError(approvalId, 'Workflow scripts require an explicit Approve, not Approve all.');
    return;
  }
  if (!confirmation?.workflow || pendingApprovalRequests.get(approvalId) !== confirmation.requestId) {
    workflowConfirmationError(approvalId, 'The authoritative workflow approval is missing. Wait for approval_needed.');
    return;
  }
  if (confirmation.accepted && decision !== 'approve') {
    workflowConfirmationError(approvalId, 'This workflow already started and cannot be denied. Only retry Approve to record the approval.');
    return;
  }
  const liveContext = () => {
    const pendingCard = state.messages.some((message) => message.toolCalls?.some(
      (call) => call.approvalId === approvalId && call.status === 'needs_approval',
    ));
    if (
      workflowConfirmations.get(approvalId) !== confirmation ||
      terminalRequests.has(confirmation.requestId) || !state.inFlight ||
      activeRequestId !== confirmation.requestId || state.activeSessionId !== confirmation.sessionId ||
      !pendingCard
    ) {
      throw new Error('This workflow approval no longer matches the pending request.');
    }
    if (!confirmation.workflow) {
      throw new Error('The authoritative workflow approval is missing. Wait for approval_needed.');
    }
    if (
      !context || !confirmation.context ||
      context.workspace_id !== confirmation.context.workspace_id ||
      context.core_instance_id !== confirmation.context.core_instance_id
    ) {
      throw new Error('Switch back to the workspace that requested this workflow.');
    }
    return { ...context, session_id: null };
  };
  confirmation.submitting = true;
  updateWorkflowConfirmationCard(approvalId, { approvalSubmitting: true, resultSummary: undefined });
  try {
    let currentContext = liveContext();
    if (decision === 'approve' && !confirmation.accepted) {
      await runWorkflow(confirmation.workflow, currentContext).promise;
      // If recording the agent decision fails, retry only that decision, never the accepted run.
      confirmation.accepted = true;
    }
    currentContext = liveContext();
    await agentDecision(confirmation.requestId, approvalId, decision, {
      ...currentContext,
      session_id: confirmation.sessionId,
    });
    if (workflowConfirmations.get(approvalId) !== confirmation) return;
    pendingApprovalRequests.delete(approvalId);
    updateWorkflowConfirmationCard(approvalId, {
      status: decision === 'deny' ? 'denied' : 'approved',
      approvalSubmitting: false,
      resultSummary: undefined,
    });
  } catch (error) {
    if (workflowConfirmations.get(approvalId) === confirmation) workflowConfirmationError(approvalId, error);
  } finally {
    confirmation.submitting = false;
  }
}

/**
 * Drop events that belong to a stopped/retried turn or another session.
 * Payloads without a `request_id` (some events) stay compatible; a
 * request-scoped event is accepted only when it matches the live request or,
 * if the id was never recorded, while a turn is in flight.
 */
function isActiveEvent(payload: {
  session_id?: string | null;
  request_id?: string | null;
}): boolean {
  if (payload.session_id && state.activeSessionId && payload.session_id !== state.activeSessionId) {
    return false;
  }
  const requestId = payload.request_id;
  if (requestId && terminalRequests.has(requestId)) return false;
  if (!requestId) return true;
  if (activeRequestId) return requestId === activeRequestId;
  // No tracked request: accept while a turn is in flight (the id was not
  // recorded, e.g. an offline/standalone turn); otherwise it is late.
  return state.inFlight;
}

/**
 * The envelope context for SendAgent/SendChat/StopChat/AgentDecision. These
 * are the only session-scoped commands; they carry the live chat session so
 * stop/decision still target the turn in flight.
 */
function sessionEnvelopeContext(): EnvelopeContext | null {
  if (!context) return null;
  return { ...context, session_id: state.activeSessionId || null };
}

/**
 * Bootstrap hydration must never erase text this process already streamed.
 * While a turn is live, a snapshot taken mid-stream may lag behind the local
 * transcript, so keep the longer local copy; otherwise the snapshot wins.
 */
export function mergeHydratedTranscript(
  local: ChatMessage[],
  remote: ChatMessage[],
  turnActive: boolean,
): ChatMessage[] {
  // Row counts can match while the snapshot's assistant text still lags.
  if (!turnActive) return remote;
  if (local.length > 0 && local.length >= remote.length) return local;
  return remote.map((message) => {
    const streamed = local.find((entry) => entry.id === message.id && entry.role === message.role);
    return streamed && streamed.content.startsWith(message.content) ? streamed : message;
  });
}

/** Match turn position among users, ignoring omitted local-only failure rows. */
function hydratedPromptIndex(local: ChatMessage[], remote: ChatMessage[], position: number): number {
  const prompt = local[position];
  if (prompt?.role !== 'user') return -1;
  const turnPosition = local.slice(0, position).filter((message) => message.role === 'user').length;
  let turn = -1;
  const index = remote.findIndex((message) => message.role === 'user' && ++turn === turnPosition);
  const candidate = remote[index];
  if (!candidate) return -1;
  // Only optimistic user ids may reconcile by text; different durable ids
  // identify replacement turns even when their prompt text repeats.
  const text = prompt.isSteer
    ? `[STEERING DIRECTIVE - IMMEDIATE COURSE CORRECTION]: ${prompt.content}`
    : prompt.content;
  return candidate.id === prompt.id || (/^msg_\d+_u$/.test(prompt.id) && candidate.content === text) ? index : -1;
}

function notify() {
  if (state.activeSessionId) {
    sessionViews.set(state.activeSessionId, {
      messages: state.messages, todos: state.todos, plan: state.plan, planPhase: state.planPhase,
      inFlight: state.inFlight, thinkingState: state.thinkingState, metrics: state.metrics,
      promptQueue: state.promptQueue, streamingActivityLevel: state.streamingActivityLevel,
      permissionMode: state.permissionMode,
      lastError: state.lastError,
      handoffEvents: state.handoffEvents,
      requestId: activeRequestId,
      reasoningEffort: state.reasoningEffort || null,
    });
    state = {
      ...state,
      transcripts: { ...state.transcripts, [state.activeSessionId]: state.messages },
      todosBySession: { ...state.todosBySession, [state.activeSessionId]: state.todos },
      handoffEventsBySession: { ...state.handoffEventsBySession, [state.activeSessionId]: state.handoffEvents },
    };
  }
  if (routingSessionEvent || hydratingSnapshot) return;
  for (const listener of listeners) {
    listener();
  }
}

function findApprovalCard(approvalId: string): AgentToolCall | undefined {
  const parent = state.messages
    .flatMap((message) => message.toolCalls ?? [])
    .find((call) => call.approvalId === approvalId);
  if (parent) return parent;
  return state.subagents
    .flatMap((child) => child.messages ?? [])
    .flatMap((message) => message.toolCalls ?? [])
    .find((call) => call.approvalId === approvalId);
}

/**
 * Phase 9a question/plan decisions ride the existing `AgentDecision` command.
 * The optional `resolution` is additive: a pre-9b Rust build ignores the extra
 * field and still records the permit/deny, so the turn never wedges. The card
 * only flips once the command resolves; a transport failure leaves it parked
 * with the real message visible.
 */
async function submitPromptDecision(
  approvalId: string,
  decision: 'approve' | 'answer' | 'deny' | 'revise',
  resolution: AgentDecisionResolution,
): Promise<boolean> {
  const card = findApprovalCard(approvalId);
  if ((!card?.decisionPrompt && !(card as WorkflowToolCall | undefined)?.plan) || card?.status !== 'needs_approval') return false;
  if (card.decisionSubmitting) return false;
  const requestId = pendingApprovalRequests.get(approvalId) ?? activeRequestId;
  const ctx = requestId ? sessionEnvelopeContext() : null;
  if (!requestId || !ctx) {
    updateToolCallCard(approvalId, {
      decisionError: 'The request that asked this question is no longer live.',
    });
    return false;
  }
  updateToolCallCard(approvalId, {
    decisionSubmitting: true,
    decisionError: undefined,
  });
  try {
    await agentDecision(requestId, approvalId, decision, ctx, resolution);
    pendingApprovalRequests.delete(approvalId);
    updateToolCallCard(approvalId, {
      status: decision === 'approve' || decision === 'answer' ? 'approved' : 'denied',
      resolution,
      decisionSubmitting: false,
      decisionError: undefined,
    });
    return true;
  } catch (error) {
    updateToolCallCard(approvalId, {
      decisionSubmitting: false,
      decisionError: decisionErrorMessage(error),
    });
    return false;
  }
}

export const agentStore = {
  installProjectionRefresh(refresh: () => Promise<void>): void {
    refreshProjection = refresh;
  },

  needsRequestHydration(payload: { session_id: string; request_id: string }): boolean {
    if (terminalRequests.has(payload.request_id)) return false;
    const request = payload.session_id === state.activeSessionId ? activeRequestId : sessionViews.get(payload.session_id)?.requestId;
    return request !== payload.request_id;
  },
  startPreferences(): void {
    if (preferencesStarted || !isNativeFrontend()) return;
    preferencesStarted = true;
    // Subscribe first; revision checks prevent a late read from replacing a newer event.
    void subscribeAgentPreferences(applyPreferences).then(() => getAgentPreferences())
      .then(applyPreferences).catch((error: unknown) => {
        preferencesStarted = false;
        toastStore.pushLocal('error', `Could not load agent preferences: ${decisionErrorMessage(error)}`);
      });
  },

  /** Replace every agent projection at one backend watermark, without replay side effects. */
  hydrateAgents(snapshot: AgentsSnapshotDto): void {
    if (!context || snapshot.core_instance_id !== context.core_instance_id ||
        snapshot.workspace_id !== context.workspace_id) return;
    const previousSelection = selectedWorkspaceId === snapshot.workspace_id ? selectedSessionId : '';
    const oldChildren = new Map(state.subagents.map((child) => [child.id, child]));
    hydratingSnapshot = true;
    try {
      sessionViews.clear();
      pendingApprovalRequests.clear();
      childApprovalOwners.clear();
      workflowConfirmations.clear();
      completedSubagentIds.clear();
      terminalRequests.clear();
      const nextPinned = new Set(state.pinnedSessionIds);
      for (const session of snapshot.sessions) {
        if (session.pinned === true) nextPinned.add(session.session_id);
        else if (session.pinned === false) nextPinned.delete(session.session_id);
      }
      state = { ...state, sessions: snapshot.sessions.map((session) => ({
        id: session.session_id, title: session.title,
        createdAt: session.created_at, updatedAt: session.updated_at,
        tokenCount: 0, costUsd: 0, durable: session.durable, modelId: session.model_id,
        branchName: session.branch_name ?? undefined,
        pinned: Boolean(session.pinned),
        reasoningEffort: session.reasoning_effort ?? null,
        lastError: session.last_error ?? null,
        projectPath: session.project_path ?? null,
        projectName: session.project_name ?? null,
        handoffEvents: mergeHandoffEvents(
          session.handoff_events,
          state.handoffEventsBySession[session.session_id],
        ),
        contextUsage: session.context_usage ?? null,
        isRunning: Boolean(session.active_request_id),
      })), pinnedSessionIds: [...nextPinned], transcripts: {}, todosBySession: {}, subagents: [], activeSubagentId: null };
      for (const session of snapshot.sessions) {
        activeRequestId = session.active_request_id;
        const messages: ChatMessage[] = session.messages.flatMap((message) =>
          message.role === 'assistant' || message.role === 'user' ? [{
            id: message.message_id, role: message.role, content: message.text,
            ...(message.model_id ? { modelId: message.model_id } : {}),
            ...(message.images && message.images.length > 0 ? { images: message.images } : {}),
            ...(message.context_mentions && message.context_mentions.length > 0 ? { contextMentions: message.context_mentions } : {}),
            status: 'complete' as const, timestamp: 0,
          }] : []);
        const timeline = [...session.timeline].sort((a, b) => a.sequence - b.sequence);
        // Completion may assign the durable assistant id after its streaming id.
        const assistantIds = new Map<string, string>();
        for (const { event } of timeline) {
          if (event.kind === 'message' || event.kind === 'chat_completed') {
            assistantIds.set(event.payload.request_id, event.payload.message_id);
          }
        }
        const assistant = (requestId: string): ChatMessage => {
          const id = assistantIds.get(requestId) ?? `msg_${requestId}_a`;
          let message = messages.find((entry) => entry.id === id);
          if (!message) {
            message = { id, role: 'assistant', content: '', status: 'streaming', timestamp: 0, toolCalls: [] };
            messages.push(message);
          }
          return message;
        };
        let liveContextUsage: ContextWindowUsageDto | null = session.context_usage ?? null;
        let metrics: AgentMetrics = { totalTokens: 0, costUsd: 0, activeToolsCount: 0, approvedCount: 0, deniedCount: 0, latencyMs: 0 };
        for (const { event } of timeline) {
          const payload = event.payload;
          const message = assistant(payload.request_id);
          switch (event.kind) {
            case 'message':
              message.content = event.payload.text;
              message.status = event.payload.request_id === session.active_request_id ? 'streaming' : 'complete';
              break;
            case 'tool_call_started': {
              const call = event.payload;
              const { argsSummary, argsRaw } = summarizeToolArgs(call.args_json, call.tool_name);
              const tool: WorkflowToolCall = {
                id: call.call_id, toolName: call.tool_name, argsSummary, argsRaw,
                status: 'running', startedAt: 0,
                requestId: call.request_id,
                turnId: call.turn_id,
                decisionTrace: state.decisionTracesByCallId[call.call_id],
                workflow: call.tool_name === 'run_workflow' ? workflowApprovalFromArgs(argsRaw) : undefined,
                plan: call.tool_name === 'exit_plan_mode' ? planApprovalFromArgs(argsRaw) : undefined,
              };
              message.turnId = call.turn_id;
              message.toolCalls = [...(message.toolCalls ?? []).filter((entry) => entry.id !== tool.id), tool];
              break;
            }
            case 'tool_result': {
              const result = event.payload;
              message.turnId = message.turnId ?? result.turn_id;
              message.toolCalls = message.toolCalls?.map((call) => call.id === result.call_id
                ? {
                    ...call,
                    status: result.is_err ? 'error' : 'completed',
                    resultSummary: result.result_summary,
                    ...(result.policy_blocked ? { policyBlocked: true, exitCode: undefined } : {}),
                  }
                : call);
              break;
            }
            case 'chat_completed':
              message.turnId = event.payload.turn_id;
              message.content = event.payload.text;
              if (event.payload.model_id) message.modelId = event.payload.model_id;
              message.status = 'complete';
              terminalRequests.add(event.payload.request_id);
              break;
            case 'chat_failed':
              message.turnId = message.turnId ?? event.payload.turn_id;
              message.content = message.content ? `${message.content}\n\n[Error: ${event.payload.error.message}]` : `[Error: ${event.payload.error.message}]`;
              message.status = 'error';
              (message as TerminalChatMessage).error = event.payload.error;
              (message as TerminalChatMessage).terminalError = event.payload.error.message;
              terminalRequests.add(event.payload.request_id);
              break;
            case 'agent_turn_done': {
              const done = event.payload;
              const stopped = isUserStoppedTurn(done.completed, done.end_message);
              message.turnId = done.turn_id;
              if (done.model_id) message.modelId = done.model_id;
              if (!message.content) message.content = done.end_message;
              message.status = done.completed || stopped ? 'complete' : 'error';
              if (done.error) {
                (message as TerminalChatMessage).error = done.error;
                (message as TerminalChatMessage).terminalError = done.error.message;
              }
              if (stopped) (message as CancelledChatMessage).cancelled = true;
              terminalRequests.add(done.request_id);
              if (done.context_usage) liveContextUsage = done.context_usage;
              metrics = { totalTokens: done.total_tokens, costUsd: done.cost_usd, activeToolsCount: done.num_tools,
                approvedCount: done.approved, deniedCount: done.denied, latencyMs: 0 };
              break;
            }
          }
        }
        if (session.active_request_id) {
          terminalRequests.delete(session.active_request_id);
          assistant(session.active_request_id);
        }
        const hasUserTurn = messages.some((message) => message.role === 'user');
        const activeAssistantId = session.active_request_id ? `msg_${session.active_request_id}_a` : null;
        const visibleMessages = messages.filter((message) =>
          message.role !== 'assistant' ||
          Boolean(message.content) ||
          Boolean(message.toolCalls?.length) ||
          (hasUserTurn && activeAssistantId !== null && message.id === activeAssistantId));
        const todos = todosFromSnapshot(session.todos);
        const plan = session.plan ?? null;
        const planPhase = session.plan_phase;
        const inFlight = Boolean(session.active_request_id);
        const thinkingState = session.state === 'running_tool' ? 'solving'
          : session.state === 'thinking' ? 'working' : 'breathing';
        const promptQueue = queueFromDto(session.queue);
        const permissionMode = fromAgentMode(session.mode);
        const rawLastError = inFlight || isLatestTurnCleanComplete(visibleMessages)
          ? null
          : (session.last_error ?? null);
        const dismissedKey = dismissedSessionErrors.get(session.session_id);
        const lastError = rawLastError && dismissedKey === sessionErrorKey(rawLastError)
          ? null
          : rawLastError;
        const sessionHandoffs = mergeHandoffEvents(
          session.handoff_events,
          state.handoffEventsBySession[session.session_id],
        );
        state = { ...state, activeSessionId: session.session_id, messages: visibleMessages,
          todos, plan, planPhase, inFlight, thinkingState, metrics,
          streamingActivityLevel: session.active_request_id ? 0.5 : 0, promptQueue,
          permissionMode, lastError, handoffEvents: sessionHandoffs,
          contextUsage: liveContextUsage,
          contextUsageBySession: {
            ...state.contextUsageBySession,
            [session.session_id]: liveContextUsage,
          } };
        state = {
          ...state,
          transcripts: { ...state.transcripts, [session.session_id]: visibleMessages },
          todosBySession: { ...state.todosBySession, [session.session_id]: todos },
          handoffEventsBySession: { ...state.handoffEventsBySession, [session.session_id]: sessionHandoffs },
        };
        sessionViews.set(session.session_id, {
          messages: visibleMessages,
          todos,
          plan,
          planPhase,
          inFlight,
          thinkingState,
          metrics,
          promptQueue,
          permissionMode,
          streamingActivityLevel: session.active_request_id ? 0.5 : 0,
          lastError,
          handoffEvents: sessionHandoffs,
          requestId: session.active_request_id,
          reasoningEffort: session.reasoning_effort ?? null,
        });
        for (const child of session.subagents) {
          this.handleSubagentActivity(child.started);
          for (const activity of child.timeline) this.handleSubagentActivity(activity);
          if (child.started.kind === 'started') {
            const childId = child.started.child_id;
            this.handleSubagentActivity({ kind: 'state_changed', child_id: childId,
              parent_session_id: session.session_id, state: child.state, tool_name: child.tool_name ?? undefined });
            if (child.completed) this.handleSubagentCompleted(child.completed);
            else if (child.cancelled) this.handleSubagentCancelled({ child_id: childId, parent_session_id: session.session_id });
            state = { ...state, subagents: state.subagents.map((entry) => entry.id === childId
              ? { ...entry, unread: oldChildren.get(childId)?.unread ?? false } : entry) };
          }
        }
        for (const approval of session.approvals) this.handleApprovalNeeded(approval, true);
        notify();
      }
      const selection = snapshot.sessions.some((session) => session.session_id === previousSelection)
        ? previousSelection : snapshot.selected_session_id ?? snapshot.sessions[0]?.session_id ?? '';
      selectedWorkspaceId = snapshot.workspace_id;
      selectedSessionId = selection;
      selectSessionView(selection, true);
      state = { ...state, unreadSubagentCount: countUnreadSubagents(state.subagents) };
    } finally {
      hydratingSnapshot = false;
      notify();
    }
  },

  async refreshAgents(): Promise<void> {
    // Navigation and mutation callers need a projection refresh, not a full
    // bootstrap. Full bootstrap from the Agents rail re-enters this effect and
    // leaves the native window on the connecting screen.
    this.hydrateAgents(await getAgentsSnapshot());
  },

  handleQueueChanged(payload: { session_id: string; queue: AgentQueueItemDto[] }): void {
    const promptQueue = queueFromDto(payload.queue);
    const view = sessionViews.get(payload.session_id);
    if (view) sessionViews.set(payload.session_id, { ...view, promptQueue });
    if (state.activeSessionId === payload.session_id) state = { ...state, promptQueue };
    notify();
  },

  handleSessionRenamed(payload: { session_id: string; title: string; updated_at: number }): void {
    state = { ...state, sessions: state.sessions.map((session) => session.id === payload.session_id
      ? { ...session, title: payload.title, updatedAt: payload.updated_at } : session),
      resumableSessions: state.resumableSessions.map((session) => session.id === payload.session_id
        ? { ...session, title: payload.title, updatedAt: payload.updated_at } : session) };
    notify();
  },

  /** Apply a background turn's event to its own projection, not the selected tab. */
  routeSessionEvent(payload: { session_id?: string | null; request_id?: string | null }, apply: () => void): boolean {
    const sessionId = payload.session_id;
    if (!sessionId || sessionId === state.activeSessionId) return false;
    const selected = state.activeSessionId;
    const permissionMode = state.permissionMode;
    routingSessionEvent = true;
    selectSessionView(sessionId);
    if (!activeRequestId && payload.request_id && !terminalRequests.has(payload.request_id)) {
      activeRequestId = payload.request_id;
      state = { ...state, inFlight: true };
    }
    try { apply(); } finally {
      notify();
      selectSessionView(selected);
      state = { ...state, permissionMode };
      routingSessionEvent = false;
      notify();
    }
    return true;
  },
  subscribe(listener: Listener): () => void {
    listeners.add(listener);
    return () => listeners.delete(listener);
  },

  getSnapshot(): AgentState {
    return state;
  },

  hydrate(bootstrap: BootstrapState) {
    const previousSessionId = state.activeSessionId;
    if (context && (context.workspace_id !== bootstrap.workspace.id || context.core_instance_id !== bootstrap.core_instance_id)) {
      sessionViews.clear();
      pendingApprovalRequests.clear();
      childApprovalOwners.clear();
      workflowConfirmations.clear();
      completedSubagentIds.clear();
      state = { ...state, transcripts: {}, todosBySession: {}, messages: [], subagents: [], artifacts: [] };
    }
    // Workspace identity comes only from Rust. A null workspace means no
    // folder is open — the agent has nowhere to read or write, so we keep
    // `workspace` null and never synthesize one.
    const bootstrapWorkspace = bootstrap.workspace ?? null;
    const workspace: AgentWorkspace | null = bootstrapWorkspace
      ? {
          id: bootstrapWorkspace.id,
          root: bootstrapWorkspace.root ?? null,
          displayName: bootstrapWorkspace.display_name,
        }
      : null;
    context = workspace
      ? {
          core_instance_id: bootstrap.core_instance_id,
          workspace_id: workspace.id,
          session_id: null,
        }
      : null;

    const models = bootstrap.models ?? [];
    let modelToSelect = '';
    const backendActive = bootstrap.active_model_id?.trim() ?? '';
    if (backendActive) {
      const matched = findCatalogModel(models, backendActive);
      modelToSelect = matched ? matched.id : backendActive;
    } else if (models.length > 0) {
      const available =
        models.find((model) => model.available && model.tool_capability === 'supported') ??
        models.find((model) => model.available && model.tool_capability !== 'unsupported') ??
        models.find((model) => model.available);
      modelToSelect = available ? available.id : '';
    }

    // The Rust snapshot is the source of truth for the session rail and the
    // transcript after a reload — never invent a synthetic session.
    const nextPinned = new Set(state.pinnedSessionIds);
    const handoffEventsBySession: Record<string, SessionModelHandoff[]> = {};
    const contextUsageBySession: Record<string, ContextWindowUsageDto | null> = {};
    const sessions: AgentSession[] = bootstrap.chat.sessions.map((session) => {
      if (session.pinned === true) nextPinned.add(session.session_id);
      else if (session.pinned === false) nextPinned.delete(session.session_id);
      const mergedHandoffs = mergeHandoffEvents(
        session.handoff_events,
        state.handoffEventsBySession[session.session_id],
      );
      handoffEventsBySession[session.session_id] = mergedHandoffs;
      const usage =
        session.context_usage !== undefined
          ? (session.context_usage ?? null)
          : (state.contextUsageBySession[session.session_id] ?? null);
      contextUsageBySession[session.session_id] = usage;
      return {
        id: session.session_id,
        title: session.title,
        createdAt: session.created_at ?? null,
        updatedAt: session.updated_at ?? null,
        tokenCount: 0,
        costUsd: 0,
        branchName: session.branch_name ?? undefined,
        modelId: session.model_id ?? null,
        pinned: Boolean(session.pinned),
        reasoningEffort: session.reasoning_effort ?? null,
        lastError: session.last_error ?? null,
        projectPath: session.project_path ?? null,
        projectName: session.project_name ?? null,
        handoffEvents: mergedHandoffs,
        contextUsage: usage,
        isRunning: session.active,
      };
    });

    const backendSessionId =
      bootstrap.chat.active_session_id ??
      bootstrap.chat.sessions.find((session) => session.active)?.session_id ??
      sessions[0]?.id ??
      '';
    const activeSessionId = isNativeFrontend() && selectedWorkspaceId === bootstrap.workspace.id &&
      sessions.some((session) => session.id === selectedSessionId) ? selectedSessionId : backendSessionId;
    selectedWorkspaceId = bootstrap.workspace.id;
    selectedSessionId = activeSessionId;

    // Keep each backend session's transcript separate: switching a tab must
    // show that session's messages, not the flattened union of every session.
    // Preserve what this process already streamed: a bootstrap arrives after
    // commands (send, settings, approvals), and wiping the live transcript
    // makes a just-sent prompt vanish until a session switch replays it.
    const transcripts: Record<string, ChatMessage[]> = {};
    for (const session of sessions) {
      // Build the snapshot independently: never push into a published array,
      // or union optimistic ids with the backend's independently assigned ids.
      transcripts[session.id] = [];
    }
    // The bootstrap's `chat.messages` fills each session below. Keep what this
    // process already streamed: a snapshot taken mid-turn can lag behind it.
    const previousTranscripts = state.transcripts;
    // Durable sessions come from `.selora/agent-sessions` — a read-only // skarn-v1-migration-compat
    // projection Rust owns. Never synthesized locally.
    const resumableSessions: ResumableAgentSession[] = (bootstrap.agent_sessions ?? []).map(
      (session) => {
        if (session.pinned === true) nextPinned.add(session.session_id);
        else if (session.pinned === false) nextPinned.delete(session.session_id);
        return {
          id: session.session_id,
          title: session.title,
          updatedAt: session.updated_at,
          ...(session.model ? { model: session.model } : {}),
          mode: session.mode,
          ...(session.pending ? { pending: session.pending } : {}),
          compacted: session.compacted,
          messageCount: session.message_count,
          ...(session.created_at !== undefined ? { createdAt: session.created_at } : {}),
          ...(session.branch_name !== undefined ? { branchName: session.branch_name } : {}),
          ...(session.pinned !== undefined ? { pinned: session.pinned } : {}),
          ...(session.reasoning_effort !== undefined ? { reasoningEffort: session.reasoning_effort } : {}),
          ...(session.project_path !== undefined ? { projectPath: session.project_path } : {}),
          ...(session.project_name !== undefined ? { projectName: session.project_name } : {}),
        };
      },
    );

    for (const message of bootstrap.chat.messages) {
      if (!transcripts[message.session_id]) continue;
      if (message.role !== 'user' && message.role !== 'assistant') continue;
      const list = transcripts[message.session_id]!;
      // A live transcript already carries this id with newer streamed text.
      // Reconcile that text below; deduplicate only snapshot rows here.
      if (list.some((entry) => entry.id === message.message_id)) continue;
      list.push({
        id: message.message_id,
        role: message.role,
        content: message.text,
        ...(message.model_id ? { modelId: message.model_id } : {}),
        ...(message.images && message.images.length > 0 ? { images: message.images } : {}),
        ...(message.context_mentions && message.context_mentions.length > 0 ? { contextMentions: message.context_mentions } : {}),
        status: 'complete',
        timestamp: 0,
      });
    }
    const liveSessions = new Set<string>();
    const hydratedRequests = new Map<string, string | null>();
    for (const session of sessions) {
      const previousView = sessionViews.get(session.id);
      const previous = previousTranscripts[session.id] ?? previousView?.messages ?? [];
      const merged = transcripts[session.id] ?? [];
      const snapshotRequest = session.id === backendSessionId ? bootstrap.chat.active_request_id : null;
      const snapshotEnded = Boolean(snapshotRequest && terminalRequests.has(snapshotRequest));
      const remoteRequest = snapshotEnded ? null : snapshotRequest;
      const backendLive = !snapshotEnded && Boolean(session.isRunning || remoteRequest);
      const previousLive = previousView?.inFlight || Boolean(previousView?.requestId && !terminalRequests.has(previousView.requestId));
      const sameTurn = !backendLive || Boolean(previousLive &&
        (!remoteRequest || !previousView?.requestId || remoteRequest === previousView.requestId));
      const promptIndex = previous.reduce((found, message, index) => message.role === 'user' ? index : found, -1);
      const snapshotPromptIndex = hydratedPromptIndex(previous, merged, promptIndex);
      // Rust persists an assistant only when its turn ends. With no backend
      // live signal, that row after this turn's prompt proves a missed end.
      // Match the prompt's position too: an older answer (even to the same
      // prompt text) must not finish a newly sent turn.
      const snapshotCompleted = Boolean(previousView?.inFlight && !session.isRunning && !snapshotRequest &&
        snapshotPromptIndex >= 0 && merged[snapshotPromptIndex + 1]?.role === 'assistant');
      if (snapshotCompleted && previousView?.requestId) terminalRequests.add(previousView.requestId);
      const localLive = Boolean(previousView?.inFlight && sameTurn && !snapshotCompleted &&
        (!previousView.requestId || !terminalRequests.has(previousView.requestId)));
      const live = localLive || backendLive;
      session.isRunning = live;
      if (live) liveSessions.add(session.id);
      hydratedRequests.set(session.id, live ? remoteRequest ?? (localLive ? previousView?.requestId ?? null : null) : null);
      // Never let a bootstrap snapshot truncate a longer live transcript.
      // Approval restoration below also needs its own mutable array.
      // A snapshot naming an already terminal request is explicitly stale,
      // including its transcript, not just its running flag.
      transcripts[session.id] = snapshotEnded && previous.length > 0
        ? [...previous]
        : [...mergeHydratedTranscript(sameTurn ? previous : [], merged, live)];
      const list = transcripts[session.id]!;
      if (live && list[list.length - 1]?.role === 'user') {
        // Rust persists the user before streaming, but the assistant only at
        // termination. Reconnect still needs a render row for live events.
        list.push({
          id: `msg_${hydratedRequests.get(session.id) ?? session.id}_a`,
          role: 'assistant',
          content: '',
          status: 'streaming',
          timestamp: Date.now(),
          toolCalls: [],
        });
      }
    }
    for (const session of sessions) {
      const previous = state.transcripts[session.id] ?? [];
      for (let position = 0; position < previous.length; position += 1) {
        const message = previous[position] as TerminalChatMessage;
        if (message.role === 'user' && (message.images?.length || message.contextMentions?.length) && !retriedMessages.has(message)) {
          const list = transcripts[session.id]!;
          const matchedUserIdx = hydratedPromptIndex(previous, list, position);
          if (matchedUserIdx >= 0) {
            const target = list[matchedUserIdx]!;
            const nextImages = !target.images?.length && message.images?.length ? message.images : target.images;
            const nextMentions =
              !target.contextMentions?.length && message.contextMentions?.length
                ? message.contextMentions
                : target.contextMentions;
            if (nextImages !== target.images || nextMentions !== target.contextMentions) {
              list[matchedUserIdx] = {
                ...target,
                ...(nextImages ? { images: nextImages } : {}),
                ...(nextMentions ? { contextMentions: nextMentions } : {}),
              };
            }
          }
          continue;
        }
        const terminal = message.role === 'assistant' && (message.status === 'error' || message.cancelled);
        if (retriedMessages.has(message) || (!message.toolCalls?.length && !terminal)) continue;
        const list = transcripts[session.id]!;
        const promptPosition = previous.slice(0, position).reduce(
          (found, entry, index) => entry.role === 'user' ? index : found, -1,
        );
        const matchingPrompt = hydratedPromptIndex(previous, list, promptPosition);
        const currentPrompt = list.reduce((found, entry, index) => entry.role === 'user' ? index : found, -1);
        const replacingLiveTurn = liveSessions.has(session.id) && matchingPrompt === currentPrompt;
        let index = list.findIndex((entry) => entry.id === message.id && entry.role === message.role);
        if (index < 0 && message.turnId) {
          index = list.findIndex((entry) => entry.turnId === message.turnId && entry.role === message.role);
        }
        // A terminal agent snapshot assigns a fresh assistant id. Match only
        // the same turn's position and user prompt before carrying UI cards.
        if (index < 0 && matchingPrompt >= 0 && !replacingLiveTurn &&
            list[matchingPrompt + 1]?.role === 'assistant') index = matchingPrompt + 1;
        if (index >= 0) {
          const target = list[index]!;
          const keepTerminal = terminal && matchingPrompt >= 0 && !replacingLiveTurn;
          const errorText = message.terminalError === undefined ? undefined : `[Error: ${message.terminalError}]`;
          list[index] = {
            ...target,
            ...(!target.modelId && message.modelId ? { modelId: message.modelId } : {}),
            ...(message.toolCalls?.length ? { toolCalls: message.toolCalls } : {}),
            ...(keepTerminal ? {
              status: message.status,
              ...(message.cancelled ? { cancelled: true } : {}),
              ...(message.error ? { error: message.error } : {}),
              ...(errorText ? {
                terminalError: message.terminalError,
                content: target.content.endsWith(errorText) ? target.content
                  : target.content ? `${target.content}\n\n${errorText}` : errorText,
              } : {}),
            } : {}),
          } as TerminalChatMessage;
        } else if (terminal && matchingPrompt >= 0 && !replacingLiveTurn &&
            list[matchingPrompt + 1]?.role !== 'assistant') {
          // Empty failures/stops need not have a persisted assistant. Retain
          // only a terminal row tied to the same surviving prompt, never an
          // arbitrary tail removed by retry or authoritative truncation.
          list.splice(matchingPrompt + 1, 0, message);
        }
      }
    }

    // Phase 9a additive seam: `ChatStateDto.todos` is authoritative once 9b
    // lands. Without it the list stays empty; no step is ever synthesized.
    const todosBySession: Record<string, AgentTodo[]> = {};
    for (const todo of bootstrap.chat.todos ?? []) {
      const sessionId = todo.session_id ?? activeSessionId;
      if (!sessionId) continue;
      (todosBySession[sessionId] ??= []).push(...parseSessionTodos([todo]));
    }

    // Phase 9b: the active session's plan/todos hydrate the dock's spine
    // from the Rust snapshot (session-scoped state, not a turn artifact).
    const activeSession = bootstrap.chat.sessions.find(
      (session) => session.session_id === activeSessionId,
    );
    for (const session of bootstrap.chat.sessions) {
      if (session.todos !== undefined) todosBySession[session.session_id] = todosFromSnapshot(session.todos);
    }
    const hydratedTodos = todosBySession[activeSessionId] ?? [];
    const hydratedPlanPhase: PlanPhase = activeSession?.plan_phase ?? 'executing';
    const hydratedPlan = validPlanApproval(activeSession?.plan)
      ? activeSession.plan
      : null;

    // Keep request routing aligned with the turn Rust says is live.
    // A pre-send snapshot may omit the local request; a terminal event must
    // also stay terminal if an older running snapshot arrives afterwards.
    activeRequestId = hydratedRequests.get(activeSessionId) ?? null;
    for (const session of bootstrap.chat.sessions) {
      const previous = sessionViews.get(session.session_id);
      const sessionMessages = transcripts[session.session_id] ?? [];
      const isLive = liveSessions.has(session.session_id);
      const rawLastError = isLive || isLatestTurnCleanComplete(sessionMessages)
        ? null
        : (session.last_error ?? null);
      const dismissedKey = dismissedSessionErrors.get(session.session_id);
      const hydratedSessionLastError =
        rawLastError && dismissedKey === sessionErrorKey(rawLastError)
          ? null
          : rawLastError;
      sessionViews.set(session.session_id, {
        messages: sessionMessages,
        todos: todosBySession[session.session_id] ?? [],
        plan: validPlanApproval(session.plan) ? session.plan : null,
        planPhase: session.plan_phase ?? 'executing',
        inFlight: isLive,
        thinkingState: isLive ? previous?.thinkingState ?? 'breathing' : 'breathing',
        metrics: previous?.metrics ?? { totalTokens: 0, costUsd: 0, activeToolsCount: 0, approvedCount: 0, deniedCount: 0, latencyMs: 0 },
        promptQueue: previous?.promptQueue ?? [],
        permissionMode: previous?.permissionMode ?? DEFAULT_PERMISSION_MODE,
        streamingActivityLevel: isLive ? previous?.streamingActivityLevel ?? 0 : 0,
        lastError: hydratedSessionLastError,
        handoffEvents: handoffEventsBySession[session.session_id] ?? [],
        requestId: hydratedRequests.get(session.session_id) ?? null,
        reasoningEffort: session.reasoning_effort ?? previous?.reasoningEffort ?? null,
      });
    }

    // A pending approval survives the reload as a parked tool card so the
    // user can still decide it. Workflow summaries cannot authorize a run:
    // retain their identity, but wait for the full approval_needed payload.
    const previousConfirmations = new Map(workflowConfirmations);
    pendingApprovalRequests.clear();
    const parks = bootstrap.chat.pending_approvals?.length
      ? bootstrap.chat.pending_approvals
      : bootstrap.chat.pending_approval ? [bootstrap.chat.pending_approval] : [];
    for (const pending of parks) {
      if (terminalRequests.has(pending.request_id)) continue;
      pendingApprovalRequests.set(pending.approval_id, pending.request_id);
      const previousCall = state.messages.flatMap((message) => message.toolCalls ?? [])
        .find((call) => call.approvalId === pending.approval_id) as WorkflowToolCall | undefined;
      const previousConfirmation = previousConfirmations.get(pending.approval_id);
      const isWorkflow = /^run_workflow(?:\s|$)/.test(pending.summary) ||
        previousCall?.toolName === 'run_workflow' || Boolean(previousCall?.workflow) || Boolean(previousConfirmation);
      const isPlan = Boolean(pending.plan) || Boolean(previousCall?.plan) ||
        /^exit_plan_mode(?:\s|$)/.test(pending.summary) ||
        previousCall?.toolName === 'exit_plan_mode';
      if (isWorkflow) {
        const sameOrigin = previousConfirmation?.requestId === pending.request_id &&
          previousConfirmation.sessionId === pending.session_id &&
          previousConfirmation.context?.workspace_id === context?.workspace_id &&
          previousConfirmation.context?.core_instance_id === context?.core_instance_id;
        const confirmation: WorkflowConfirmation = sameOrigin ? previousConfirmation : {
          requestId: pending.request_id,
          sessionId: pending.session_id,
          context: context ? { ...context } : null,
          workflow: null,
          submitting: false,
          accepted: false,
        };
        confirmation.workflow = null;
        workflowConfirmations.set(pending.approval_id, confirmation);
      }
      const approvalCall: WorkflowToolCall = {
        id: `call_appr_${pending.approval_id}`,
        toolName: isPlan ? 'exit_plan_mode' : isWorkflow ? 'run_workflow' : 'operation',
        argsSummary: pending.summary,
        status: 'needs_approval',
        approvalId: pending.approval_id,
        decisionPrompt: pending.decision_prompt,
        plan: isPlan
          ? (pending.plan ?? previousCall?.plan ?? undefined)
          : undefined,
        resultSummary: isWorkflow
          ? 'Workflow confirmation is unavailable after refresh. Wait for the full approval_needed payload before deciding.'
          : undefined,
        startedAt: Date.now(),
      };
      const pendingSessionId = pending.session_id || activeSessionId;
      const pendingMessages = pendingSessionId
        ? (transcripts[pendingSessionId] ??= [])
        : (transcripts[activeSessionId] ??= []);
      const lastAssistantIndex = pendingMessages.reduce(
        (found, message, index) => (message.role === 'assistant' ? index : found),
        -1,
      );
      if (lastAssistantIndex >= 0) {
        const target = pendingMessages[lastAssistantIndex]!;
        pendingMessages[lastAssistantIndex] = {
          ...target,
          toolCalls: [...(target.toolCalls ?? []).filter((call) => call.approvalId !== pending.approval_id), approvalCall],
        };
      } else {
        pendingMessages.push({
          id: `${PENDING_APPROVAL_PREFIX}${pending.approval_id}`,
          role: 'assistant',
          content: '',
          status: 'complete',
          timestamp: Date.now(),
          toolCalls: [approvalCall],
        });
      }
    }

    // A child is only meaningful under a session this snapshot still knows.
    // Their transcripts stay in `subagents[].messages`; they never merge into
    // `transcripts`/`messages`.
    const validParents = new Set(
      [...sessions.map((session) => session.id), activeSessionId].filter(Boolean),
    );
    const subagents = state.subagents.filter(
      (child) => Boolean(child.parentSessionId) && validParents.has(child.parentSessionId!),
    );
    const activeSubagentId = activeChildStillBelongs(
      state.activeSubagentId,
      activeSessionId,
      subagents,
    );

    const isNewCoreEpoch =
      lastBootstrapCoreId !== null && bootstrap.core_instance_id !== lastBootstrapCoreId;
    if (isNewCoreEpoch) {
      lastBootstrapSequence = -1;
      pendingModelSelection = null;
      explicitModelSelection = null;
    }
    const isStaleBootstrapSequence =
      !isNewCoreEpoch &&
      lastBootstrapCoreId === bootstrap.core_instance_id &&
      bootstrap.snapshot_sequence < lastBootstrapSequence;
    if (!isStaleBootstrapSequence) {
      lastBootstrapCoreId = bootstrap.core_instance_id;
      lastBootstrapSequence = bootstrap.snapshot_sequence;
    }

    const effectiveLocalOnly =
      bootstrap.settings.effective_local_only ??
      bootstrap.settings.workspace_local_only ??
      bootstrap.settings.local_only ??
      false;

    const currentSelected = state.selectedModel.trim();
    const disconnectedEmpty =
      bootstrap.connection === 'disconnected' && models.length === 0 && !backendActive;
    if (disconnectedEmpty) {
      explicitModelSelection = null;
    }
    const explicitMatchesCatalog =
      explicitModelSelection !== null &&
      models.length > 0 &&
      findCatalogModel(models, explicitModelSelection) !== undefined;
    const preserveSelectedModel =
      pendingModelSelection !== null ||
      isStaleBootstrapSequence ||
      (isNativeFrontend() && preferencesRevision >= 0 && Boolean(currentSelected)) ||
      (explicitModelSelection !== null &&
        currentSelected.toLowerCase() === explicitModelSelection.trim().toLowerCase() &&
        explicitMatchesCatalog);

    const nextSelectedModel = preserveSelectedModel
      ? (pendingModelSelection?.id ?? state.selectedModel)
      : modelToSelect;
    const activeViewBeforeAssign = sessionViews.get(activeSessionId);
    const rawActiveEffort =
      activeSession?.reasoning_effort ??
      activeViewBeforeAssign?.reasoningEffort ??
      state.reasoningEffort;

    state = {
      ...state,
      availableModels: models,
      selectedModel: nextSelectedModel,
      workspace,
      activeProjectPath: bootstrap.active_project_path ?? workspace?.root ?? null,
      recentProjects: bootstrap.recent_projects ?? state.recentProjects,
      sessions,
      pinnedSessionIds: [...nextPinned],
      transcripts,
      todosBySession,
      handoffEventsBySession,
      handoffEvents: handoffEventsBySession[activeSessionId] ?? [],
      contextUsageBySession,
      contextUsage: contextUsageBySession[activeSessionId] ?? null,
      messages: transcripts[activeSessionId] ?? [],
      resumableSessions,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
      activeSubagentId,
      activeSessionId,
      permissionMode: activeSessionId === previousSessionId ? state.permissionMode : DEFAULT_PERMISSION_MODE,
      todos: hydratedTodos,
      planPhase: hydratedPlanPhase,
      plan: hydratedPlan,
      inFlight: liveSessions.has(activeSessionId),
      thinkingState: liveSessions.has(activeSessionId) ? state.thinkingState : 'breathing',
      streamingActivityLevel: liveSessions.has(activeSessionId) ? state.streamingActivityLevel : 0,
      sessionBusy: false,
      sessionError: null,
      lastError: sessionViews.get(activeSessionId)?.lastError ?? null,
      scopedGrants: bootstrap.scoped_grants ?? [],
      rulesInEffect: bootstrap.rules_in_effect ?? [],
      availableSkills: bootstrap.available_skills ?? state.availableSkills,
      workspaceTrusted: bootstrap.settings.workspace_trusted ?? false,
      effectiveLocalOnly,
      turnCheckpoints: bootstrap.turn_checkpoints ?? [],
      sessionTraces: state.tracesBySession[activeSessionId] ?? [],
    };
    state = {
      ...state,
      reasoningEffort: resolvedEffortForState(rawActiveEffort, state),
    };
    const previousView = sessionViews.get(activeSessionId);
    if (previousView && state.inFlight) {
      state = { ...state, thinkingState: previousView.thinkingState, metrics: previousView.metrics,
        streamingActivityLevel: previousView.streamingActivityLevel, promptQueue: previousView.promptQueue };
    }
    notify();
  },

  setAvailableModels(models: Model[], activeModelId?: string | null) {
    // Reconcile against the backend catalog while preserving explicit/pending
    // selections even when temporarily absent from the catalog (never silently
    // switching to catalog[0] or snapping back on stale ModelsChanged events).
    let modelToSelect = '';
    const currentSelected = state.selectedModel.trim();
    const incomingActive = activeModelId?.trim() ?? '';
    const explicitInModels =
      explicitModelSelection !== null &&
      models.length > 0 &&
      findCatalogModel(models, explicitModelSelection) !== undefined;
    const preserveCurrentSelection =
      pendingModelSelection !== null ||
      (isNativeFrontend() && preferencesRevision >= 0 && Boolean(currentSelected)) ||
      (explicitModelSelection !== null &&
        currentSelected.toLowerCase() === explicitModelSelection.trim().toLowerCase() &&
        (models.length === 0 ? Boolean(incomingActive) : explicitInModels));

    const candidate = preserveCurrentSelection
      ? (pendingModelSelection?.id ?? currentSelected)
      : activeModelId !== undefined
      ? incomingActive
      : currentSelected;
    if (candidate) {
      if (models.length > 0) {
        const matched = findCatalogModel(models, candidate);
        modelToSelect = matched ? matched.id : candidate;
      } else if (preserveCurrentSelection || (activeModelId !== undefined && activeModelId)) {
        modelToSelect = candidate;
      }
    } else if (models.length > 0) {
      const firstAvail =
        models.find((m) => m.available && m.tool_capability === 'supported') ??
        models.find((m) => m.available && m.tool_capability !== 'unsupported') ??
        models.find((m) => m.available);
      modelToSelect = firstAvail?.id ?? '';
    }
    const nextState: AgentState = {
      ...state,
      availableModels: models,
      selectedModel: modelToSelect,
    };
    state = {
      ...nextState,
      reasoningEffort: resolvedEffortForState(state.reasoningEffort, nextState),
    };
    notify();
  },

  hasPendingOrExplicitModelSelection(): boolean {
    return pendingModelSelection !== null || explicitModelSelection !== null;
  },

  getEnvelopeContext(): EnvelopeContext | null {
    return context;
  },

  syncBackendActiveModel(modelId: string): void {
    if (this.hasPendingOrExplicitModelSelection()) return;
    const trimmed = modelId.trim();
    if (!trimmed || state.selectedModel === trimmed) return;
    const nextSnapshot: AgentState = { ...state, selectedModel: trimmed };
    state = {
      ...nextSnapshot,
      reasoningEffort: resolvedEffortForState(state.reasoningEffort, nextSnapshot),
    };
    notify();
  },

  reset() {
    sessionViews.clear();
    dismissedSessionErrors.clear();
    context = null;
    pendingModelSelection = null;
    explicitModelSelection = null;
    lastBootstrapSequence = -1;
    lastBootstrapCoreId = null;
    selectedWorkspaceId = null;
    selectedSessionId = '';
    activeRequestId = null;
    pendingApprovalRequests.clear();
    childApprovalOwners.clear();
    workflowConfirmations.clear();
    terminalRequests.clear();
    completedSubagentIds.clear();
    state = {
      ...state,
      sessions: [],
      activeSessionId: '',
      messages: [],
      transcripts: {},
      todosBySession: {},
      todos: [],
      planPhase: 'executing',
      plan: null,
      subagents: [],
      unreadSubagentCount: 0,
      revealedSubagentId: null,
      activeSubagentId: null,
      inFlight: false,
      lastError: null,
      thinkingState: 'breathing',
      permissionMode: DEFAULT_PERMISSION_MODE,
      streamingActivityLevel: 0,
      promptQueue: [],
      availableModels: [],
      selectedModel: '',
      workspace: null,
      activeProjectPath: null,
      recentProjects: [],
      handoffEvents: [],
      handoffEventsBySession: {},
      contextUsage: null,
      contextUsageBySession: {},
      sessionBusy: false,
      sessionError: null,
      resumableSessions: [],
      rulesInEffect: [],
      availableSkills: [],
      workspaceTrusted: false,
      effectiveLocalOnly: false,
      scopedGrants: [],
      turnCheckpoints: [],
      decisionTracesByCallId: {},
      sessionTraces: [],
      tracesBySession: {},
      allDecisionTraces: [],
      checkpointConflict: null,
      checkpointBusyTurnId: null,
    };
    notify();
  },

  /**
   * Ask the backend for a real session. Rust creates it, selects it, and
   * emits the bootstrap snapshot this store hydrates from — no local
   * placeholder row is ever fabricated.
   */
  async createSession(_title?: string): Promise<boolean> {
    state = { ...state, permissionMode: DEFAULT_PERMISSION_MODE };
    if (!context) {
      toastStore.pushLocal('warning', 'Open a folder and connect before starting a session.');
      return false;
    }
    try {
      const result = await requestNewSessionCommand({ ...context, session_id: null }) as { session_id: string };
      if (isNativeFrontend()) await this.refreshAgents();
      if (result?.session_id) this.selectSessionLocally(result.session_id);
      return true;
    } catch (error) {
      toastStore.pushLocal('error', sessionCommandError('create', error));
      return false;
    }
  },

  /** Select an existing backend session (unknown ids are refused by Rust). */
  async switchSession(sessionId: string): Promise<boolean> {
    return this.requestSwitchSession(sessionId);
  },

  /** Retry a user turn: Rust truncates the failed tail and dispatches once. */
  async retryMessage(messageId: string): Promise<boolean> {
    const targetIndex = state.messages.findIndex((message) => message.id === messageId);
    const target = state.messages[targetIndex];
    if (!target || target.role !== 'user') return false;
    if (!context || !state.activeSessionId) return false;
    const source = {
      sessionId: state.activeSessionId,
      context: { ...context },
      prefix: state.messages.slice(0, targetIndex + 1),
      metrics: state.metrics,
      changed: false,
    };
    const tail = state.messages.slice(targetIndex + 1);
    tail.forEach((message) => retriedMessages.add(message));
    const unsubscribe = this.subscribe(() => {
      const view = sessionViews.get(source.sessionId);
      // Remember replacement turns even if their terminal event is missed.
      if (!view || view.inFlight || view.requestId || view.metrics !== source.metrics) source.changed = true;
    });
    try {
      await bridgeRetryMessage(state.activeSessionId, messageId, {
        ...context,
        session_id: state.activeSessionId,
      });
      return true;
    } catch (error) {
      tail.forEach((message) => retriedMessages.delete(message));
      const view = sessionViews.get(source.sessionId);
      // Hydration may have detached the invalidated tail before rejection.
      // Restore only the unchanged, idle source projection. Metrics identity
      // also rejects a newer completed turn, even if history was truncated.
      if (!source.changed && tail.length > 0 && context?.workspace_id === source.context.workspace_id &&
          context?.core_instance_id === source.context.core_instance_id && view &&
          !view.inFlight && !view.requestId && view.metrics === source.metrics &&
          state.sessions.some((session) => session.id === source.sessionId) &&
          view.messages.length === source.prefix.length && view.messages.every((message, index) =>
            message.id === source.prefix[index]!.id && message.role === source.prefix[index]!.role &&
            message.content === source.prefix[index]!.content)) {
        const messages = [...view.messages, ...tail];
        sessionViews.set(source.sessionId, { ...view, messages });
        state = {
          ...state,
          transcripts: { ...state.transcripts, [source.sessionId]: messages },
          ...(state.activeSessionId === source.sessionId ? { messages } : {}),
        };
        notify();
      }
      toastStore.pushLocal('error', sessionCommandError('retry', error));
      return false;
    } finally {
      unsubscribe();
    }
  },

  /**
   * Local fork helper (Phase Z3 `forkSessionFromPrompt`). Session tabs never
   * call this: their New session goes through `requestNewSession`, which is the
   * real `NewSession` command and never invents a session on failure.
   */
  createLocalSession(title = 'New Agent Session'): string {
    const newId = `sess_${Date.now().toString(36)}`;
    const newSession: AgentSession = {
      id: newId,
      title,
      createdAt: Date.now(),
      updatedAt: Date.now(),
      tokenCount: 0,
      costUsd: 0,
    };
    state = {
      ...state,
      sessions: [newSession, ...state.sessions],
      activeSessionId: newId,
      activeSubagentId: null,
      messages: [],
      transcripts: { ...state.transcripts, [newId]: [] },
      todosBySession: { ...state.todosBySession, [newId]: [] },
      todos: [],
      planPhase: 'executing',
      plan: null,
      inFlight: false,
      thinkingState: 'breathing',
      // The flag dies with the session that enabled it.
      permissionMode: DEFAULT_PERMISSION_MODE,
      promptQueue: [],
    };
    notify();
    return newId;
  },

  /**
   * Phase 9a — the real `NewSession` command. A failure (today the backend
   * answers `unsupported_phase_slice`) surfaces as `sessionError` and leaves
   * the session list untouched: no local placeholder session is ever created.
   * On success the authoritative `bootstrap_state` event rehydrates the rail.
   */
  async requestNewSession(): Promise<boolean> {
    // Section-scoped commands stay off the envelope (state.rs only allows the
    // envelope session for SendChat/StopChat/SendAgent/AgentDecision). NewSession
    // has no target at all.
    const ctx = context;
    if (!ctx) {
      state = {
        ...state,
        sessionError: 'Open a workspace before creating an agent session.',
      };
      notify();
      return false;
    }
    if (state.sessionBusy) return false;
    state = { ...state, sessionBusy: true, sessionError: null };
    notify();
    try {
      const result = await requestNewSessionCommand(ctx) as { session_id: string };
      if (isNativeFrontend()) await this.refreshAgents();
      if (result?.session_id) this.selectSessionLocally(result.session_id);
      state = { ...state, permissionMode: DEFAULT_PERMISSION_MODE };
      return true;
    } catch (error) {
      state = { ...state, sessionError: sessionCommandError('create', error) };
      return false;
    } finally {
      state = { ...state, sessionBusy: false };
      notify();
    }
  },

  /**
   * Select a backend session locally without a command; only the fork/tests
   * use it, because session tabs dispatch the real `SwitchSession`.
   */
  selectSessionLocally(sessionId: string) {
    selectedWorkspaceId = context?.workspace_id ?? null;
    selectedSessionId = sessionId;
    if (state.activeSessionId === sessionId) return;
    selectSessionView(sessionId, true);
    notify();
  },

  /**
   * Phase 9a — the real `SwitchSession` command. The target must already be a
   * backend-reported session; after the command succeeds the local view moves
   * to that session's backend transcript. A rejected command changes nothing.
   */
  async requestSwitchSession(sessionId: string): Promise<boolean> {
    if (sessionId === state.activeSessionId) return true;
    if (!state.sessions.some((session) => session.id === sessionId) &&
        !state.resumableSessions.some((session) => session.id === sessionId)) {
      state = {
        ...state,
        sessionError: 'That session is not in the backend session list.',
      };
      notify();
      return false;
    }
    const ctx = context;
    if (!ctx) {
      state = {
        ...state,
        sessionError: 'Open a workspace before switching agent sessions.',
      };
      notify();
      return false;
    }
    if (state.sessionBusy) return false;
    if (state.sessions.some((session) => session.id === sessionId)) {
      this.selectSessionLocally(sessionId);
      return true;
    }
    state = { ...state, sessionBusy: true, sessionError: null };
    notify();
    try {
      await switchSessionCommand(sessionId, ctx);
      if (isNativeFrontend()) await this.refreshAgents();
      selectedWorkspaceId = ctx.workspace_id;
      selectedSessionId = sessionId;
      selectSessionView(sessionId, true);
      state = {
        ...state,
        activeSessionId: sessionId,
        messages: state.transcripts[sessionId] ?? [],
        todos: state.todosBySession[sessionId] ?? [],
        sessionBusy: false,
      };
      notify();
      return true;
    } catch (error) {
      state = {
        ...state,
        sessionBusy: false,
        sessionError: sessionCommandError('switch', error),
      };
      notify();
      return false;
    }
  },

  /**
   * Delete a session through the backend. A durable session's on-disk store
   * is removed too, so it cannot be resumed later. The backend refuses while
   * a turn runs; that message is shown instead of hiding the tab.
   */
  async requestDeleteSession(sessionId: string): Promise<boolean> {
    if (
      !state.sessions.some((session) => session.id === sessionId) &&
      !state.resumableSessions.some((session) => session.id === sessionId)
    ) {
      state = {
        ...state,
        sessionError: 'That session is not in the backend session list.',
      };
      notify();
      return false;
    }
    const ctx = context;
    if (!ctx) {
      state = {
        ...state,
        sessionError: 'Open a workspace before deleting agent sessions.',
      };
      notify();
      return false;
    }
    if (state.sessionBusy) return false;
    state = { ...state, sessionBusy: true, sessionError: null };
    notify();
    try {
      await deleteSessionCommand(sessionId, ctx);
      this.deleteSession(sessionId);
      state = { ...state, sessionBusy: false };
      notify();
      return true;
    } catch (error) {
      state = {
        ...state,
        sessionBusy: false,
        sessionError: sessionCommandError('delete', error),
      };
      notify();
      return false;
    }
  },

  /**
   * Apply a `session_todos_changed` event. The list is authoritative and
   * session-scoped: a late event from another session is ignored (the next
   * bootstrap restores that session's own list on switch).
   */
  applySessionTodos(payload: { session_id: string; todos: TodoDto[] }): void {
    const todos = payload.todos.map(todoFromDto);
    const todosBySession = { ...state.todosBySession, [payload.session_id]: todos };
    if (payload.session_id !== state.activeSessionId) {
      state = { ...state, todosBySession };
      return;
    }
    state = { ...state, todos, todosBySession };
    notify();
  },

  /**
   * Live child activity. Every branch writes only the child ledger; the
   * parent's `messages`/`transcripts` are never touched. Late activity may
   * arrive before `started`, so the child is upserted onto its named parent.
   */
  handleSubagentActivity(payload: SubagentActivityPayload): void {
    const { child_id, parent_session_id } = payload;
    if (payload.kind !== 'started' && completedSubagentIds.has(child_id)) return;

    switch (payload.kind) {
      case 'started': {
        const existing = state.subagents.find((child) => child.id === child_id);
        const mission = payload.mission ?? '';
        const derivedName = subagentDisplayName(payload.name, mission, child_id);
        const hasFreshName = Boolean(payload.name?.trim() || mission.trim());
        const name = hasFreshName
          ? derivedName
          : meaningfulSubagentName(existing) ?? derivedName;
        const existingMessages = existing?.messages ?? [];
        const missionId = `subagent-${child_id}-mission`;
        const missionMessage: ChatMessage = {
          id: missionId,
          role: 'user',
          content: mission,
          status: 'complete',
          timestamp: existing?.startedAt ?? Date.now(),
        };
        const messages = mission
          ? existingMessages.some((message) => message.id === missionId)
            ? existingMessages.map((message) =>
                message.id === missionId ? { ...message, content: mission } : message)
            : [missionMessage, ...existingMessages]
          : existingMessages;
        updateChildSubagent(child_id, parent_session_id, (child) => ({
          ...child,
          name,
          mission: mission || child.mission,
          policy: payload.policy,
          model: child.model || 'Auto',
          status: isTerminalChildStatus(child.status) ? child.status : 'working',
          state: child.state ?? (isTerminalChildStatus(child.status) ? 'done' : 'thinking'),
          startedAt: child.startedAt ?? Date.now(),
          unread: isTerminalChildStatus(child.status) ? child.unread : false,
          messages,
        }));
        break;
      }
      case 'delta': {
        updateChildSubagent(child_id, parent_session_id, (child) => {
          if (isTerminalChildStatus(child.status)) return child;
          const messages = [...(child.messages ?? [])];
          const index = messages.findIndex((message) => message.id === payload.message_id);
          if (index >= 0) {
            const message = messages[index]!;
            messages[index] = {
              ...message,
              content: message.content + payload.text,
              // A streamed message stays streamed; completion closes it.
              status: message.status === 'error' ? 'error' : 'streaming',
            };
          } else {
            messages.push({
              id: payload.message_id,
              role: 'assistant',
              content: payload.text,
              status: 'streaming',
              timestamp: Date.now(),
            });
          }
          return {
            ...child,
            messages,
            status: 'working',
            state: child.state === 'running_tool' ? 'running_tool' : 'thinking',
            activeStep: 'Responding',
          };
        });
        break;
      }
      case 'tool_call_started': {
        const { argsSummary, argsRaw } = summarizeToolArgs(payload.args_json, payload.tool_name);
        updateChildSubagent(child_id, parent_session_id, (child) => {
          if (isTerminalChildStatus(child.status)) return child;
          const call: AgentToolCall = {
            id: payload.call_id,
            toolName: payload.tool_name,
            argsSummary,
            ...(argsRaw ? { argsRaw } : {}),
            status: 'running',
            startedAt: Date.now(),
          };
          const messages = withChildAssistant(child, child_id, (message) => ({
            ...message,
            toolCalls: [
              ...(message.toolCalls ?? []).filter((entry) => entry.id !== payload.call_id),
              call,
            ],
          }));
          return {
            ...child,
            messages,
            status: 'working',
            state: 'running_tool',
            activeTool: payload.tool_name,
            activeStep: `Running ${payload.tool_name}`,
          };
        });
        break;
      }
      case 'tool_result': {
        updateChildSubagent(child_id, parent_session_id, (child) => {
          if (isTerminalChildStatus(child.status)) return child;
          let found = false;
          const messages = (child.messages ?? []).map((message) => ({
            ...message,
            toolCalls: message.toolCalls?.map((call) => {
              if (call.id !== payload.call_id) return call;
              found = true;
              return {
                ...call,
                status: (payload.is_err ? 'error' : 'completed') as AgentToolCall['status'],
                resultSummary: payload.result_summary,
                ...(payload.policy_blocked
                  ? { policyBlocked: true, exitCode: undefined }
                  : { exitCode: payload.is_err ? 1 : 0 }),
                durationMs: Date.now() - call.startedAt,
              };
            }),
          }));
          return {
            ...child,
            messages,
            status: 'working',
            state: 'thinking',
            activeTool: undefined,
            activeStep: found ? 'Thinking' : child.activeStep,
          };
        });
        break;
      }
      case 'state_changed': {
        const runState: SubagentLiveState = payload.state;
        updateChildSubagent(child_id, parent_session_id, (child) => {
          if (isTerminalChildStatus(child.status)) return child;
          const activeStep = runState === 'thinking'
            ? 'Thinking'
            : runState === 'running_tool'
              ? payload.tool_name ? `Running ${payload.tool_name}` : 'Running tool'
              : runState === 'awaiting_approval'
                ? payload.tool_name ? `Awaiting approval: ${payload.tool_name}` : 'Awaiting approval'
                : 'Done';
          return {
            ...child,
            status: 'working',
            state: runState,
            activeTool: runState === 'done' ? undefined : payload.tool_name,
            activeStep,
          };
        });
        break;
      }
    }
    notify();
  },

  /**
   * Phase 9e: one accepted background completion. Returns false when this
   * child id was already handled (dedupe) or when the payload claims success
   * without a result. A failed child stays failed: it is never painted as a
   * completed result.
   */
  handleSubagentCompleted(payload: SubagentCompletedPayload): boolean {
    if (completedSubagentIds.has(payload.child_id)) return false;
    completedSubagentIds.add(payload.child_id);
    closeChildApprovalCards(payload.child_id, payload.parent_session_id, 'This child conversation has ended.');

    const existing = state.subagents.find((subagent) => subagent.id === payload.child_id);
    const ok = payload.ok === true;
    const entry: SubagentInfo = {
      // Live transcript and started metadata survive the terminal event.
      ...existing,
      id: payload.child_id,
      name: meaningfulSubagentName(existing) ??
        subagentDisplayName(undefined, existing?.mission, payload.child_id),
      model: existing?.model ?? 'Auto',
      status: ok ? 'done' : 'failed',
      parentSessionId: payload.parent_session_id,
      policy: payload.policy,
      result: payload.final_message,
      error: ok ? undefined : payload.error ?? 'subagent failed without a message',
      artifacts: payload.artifacts ?? [],
      unread: true,
      activeStep: ok
        ? `Completed: ${payload.final_message || 'no output'}`
        : `Failed: ${payload.error ?? 'unknown error'}`,
      state: 'done',
      activeTool: undefined,
      completedAt: Date.now(),
      messages: finalizeChildMessages(existing?.messages, ok ? 'complete' : 'error'),
    };
    const subagents = existing
      ? state.subagents.map((subagent) =>
          subagent.id === payload.child_id ? entry : subagent,
        )
      : [...state.subagents, entry];
    state = {
      ...state,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
    };
    notify();
    return true;
  },

  handleSubagentCancelled(payload: { child_id: string; parent_session_id: string }): void {
    if (completedSubagentIds.has(payload.child_id)) return;
    completedSubagentIds.add(payload.child_id);
    closeChildApprovalCards(payload.child_id, payload.parent_session_id, 'Subagent was cancelled.');
    const existing = state.subagents.find((child) => child.id === payload.child_id);
    const entry: SubagentInfo = {
      ...existing,
      id: payload.child_id,
      name: meaningfulSubagentName(existing) ??
        subagentDisplayName(undefined, existing?.mission, payload.child_id),
      model: existing?.model ?? 'Auto',
      parentSessionId: payload.parent_session_id,
      status: 'cancelled',
      result: 'Subagent was cancelled.',
      unread: false,
      activeStep: 'Cancelled',
      activeTool: undefined,
      state: 'done',
      completedAt: Date.now(),
      messages: finalizeChildMessages(existing?.messages, 'complete'),
    };
    const subagents = existing
      ? state.subagents.map((child) => (child.id === payload.child_id ? entry : child))
      : [...state.subagents, entry];
    state = { ...state, subagents, unreadSubagentCount: countUnreadSubagents(subagents) };
    notify();
  },

  /**
   * A notification click: select the parent session and reveal the child's
   * result under it. Marking read keeps the badge truthful.
   */
  async revealSubagent(sessionId: string, childId: string): Promise<boolean> {
    if (sessionId && sessionId !== state.activeSessionId && !await this.requestSwitchSession(sessionId)) return false;
    const subagents = state.subagents.map((subagent) =>
      subagent.id === childId ? { ...subagent, unread: false } : subagent,
    );
    state = {
      ...state,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
      revealedSubagentId: childId,
    };
    notify();
    return true;
  },

  /**
   * Open a child transcript in the dock. Only a child that belongs to the
   * active parent session can open; callers (title-bar pet, results row) get
   * `false` rather than showing a transcript under the wrong parent.
   */
  openSubagentSession(childId: string): boolean {
    const child = state.subagents.find((entry) => entry.id === childId);
    if (!child || child.parentSessionId !== state.activeSessionId) return false;
    const subagents = state.subagents.map((entry) =>
      entry.id === childId ? { ...entry, unread: false } : entry,
    );
    state = {
      ...state,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
      activeSubagentId: childId,
      revealedSubagentId: state.revealedSubagentId === childId ? null : state.revealedSubagentId,
    };
    notify();
    return true;
  },

  /** Return from the child transcript to the parent's normal feed. */
  closeSubagentSession() {
    if (state.activeSubagentId === null) return;
    state = { ...state, activeSubagentId: null };
    notify();
  },

  /** Mark one child's result read without changing the selected session. */
  markSubagentRead(childId: string) {
    const subagents = state.subagents.map((subagent) =>
      subagent.id === childId ? { ...subagent, unread: false } : subagent,
    );
    state = {
      ...state,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
    };
    notify();
  },

  clearSubagentReveal() {
    if (state.revealedSubagentId === null) return;
    state = { ...state, revealedSubagentId: null };
    notify();
  },

  deleteSession(sessionId: string) {
    sessionViews.delete(sessionId);
    const pinnedSessionIds = state.pinnedSessionIds.filter((id) => id !== sessionId);
    savePinnedSessionIds(pinnedSessionIds);
    const wasActive = state.activeSessionId === sessionId;
    const remaining = state.sessions.filter((s) => s.id !== sessionId);
    // Deleting a background tab must not yank the user's selection. When the
    // active tab goes, the backend's recency order (oldest first) makes the
    // last remaining row the real replacement.
    const nextActive = wasActive
      ? remaining[remaining.length - 1]?.id || ''
      : state.activeSessionId;
    const { [sessionId]: _removedTranscript, ...transcripts } = state.transcripts;
    const { [sessionId]: _removedTodos, ...todosBySession } = state.todosBySession;
    const { [sessionId]: _removedHandoffs, ...handoffEventsBySession } = state.handoffEventsBySession;
    const { [sessionId]: _removedUsage, ...contextUsageBySession } = state.contextUsageBySession;
    // Children belong to their parent session: deleting the parent deletes
    // only their byte-for-byte child ledger, never a parent transcript entry.
    const subagents = state.subagents.filter((child) => child.parentSessionId !== sessionId);
    const activeSubagentId = activeChildStillBelongs(
      state.activeSubagentId,
      nextActive,
      subagents,
    );
    state = {
      ...state,
      sessions: remaining,
      pinnedSessionIds,
      resumableSessions: state.resumableSessions.filter((session) => session.id !== sessionId),
      transcripts,
      todosBySession,
      handoffEventsBySession,
      handoffEvents: handoffEventsBySession[nextActive] ?? [],
      contextUsageBySession,
      contextUsage: contextUsageBySession[nextActive] ?? null,
      subagents,
      unreadSubagentCount: countUnreadSubagents(subagents),
      activeSubagentId,
      activeSessionId: nextActive,
      messages: transcripts[nextActive] ?? [],
      todos: todosBySession[nextActive] ?? [],
    };
    notify();
  },

  toggleSessionPinned(sessionId: string) {
    if (!state.sessions.some((session) => session.id === sessionId) &&
        !state.resumableSessions.some((session) => session.id === sessionId)) return;
    const isCurrentlyPinned = state.pinnedSessionIds.includes(sessionId);
    const nextPinned = !isCurrentlyPinned;
    const pinnedSessionIds = isCurrentlyPinned
      ? state.pinnedSessionIds.filter((id) => id !== sessionId)
      : [...state.pinnedSessionIds, sessionId];
    savePinnedSessionIds(pinnedSessionIds);
    state = {
      ...state,
      pinnedSessionIds,
      sessions: state.sessions.map((session) =>
        session.id === sessionId ? { ...session, pinned: nextPinned } : session,
      ),
      resumableSessions: state.resumableSessions.map((session) =>
        session.id === sessionId ? { ...session, pinned: nextPinned } : session,
      ),
    };
    notify();
    if (context) {
      void bridgeSetSessionPinned(sessionId, nextPinned, context).catch((error: unknown) => {
        toastStore.pushLocal('error', `Could not update pinned state: ${decisionErrorMessage(error)}`);
      });
    }
  },

  async renameSession(sessionId: string, title: string): Promise<boolean> {
    const trimmed = title.trim();
    if (!trimmed || !context) return false;
    try {
      await bridgeRenameAgentSession(sessionId, trimmed, context);
      this.handleSessionRenamed({ session_id: sessionId, title: trimmed, updated_at: Date.now() });
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not rename thread: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  /** Phase 9d — open a durable session restored by Rust. */
  resumeSession(sessionId: string): boolean {
    if (!state.resumableSessions.some((session) => session.id === sessionId)) return false;
    void this.requestSwitchSession(sessionId);
    return true;
  },

  /** Phase 9d — new session (Rust owns the id and the empty on-disk store). */
  newDurableSession(title = 'New Agent Session'): Promise<boolean> {
    return this.createSession(title);
  },

  /** Phase 9d — refresh the resume picker from disk. */
  refreshResumableSessions(): void {
    const ctx = sessionEnvelopeContext();
    if (ctx) {
      void listAgentSessions(ctx).catch((err: unknown) => {
        console.error('Failed to list agent sessions:', err);
      });
    }
  },

  /**
   * Phase 9d — arm/disarm session full access. The flag is Rust session
   * memory only: it never reaches disk and resets on switch/new/restart.
   */
  setSessionAutoApprove(enabled: boolean): void {
    const ctx = sessionEnvelopeContext();
    if (ctx) {
      void setAgentAutoApprove(state.activeSessionId, enabled, ctx).catch((err: unknown) => {
        console.error('Failed to set session auto-approve:', err);
      });
    }
  },

  /** Phase 9d — retry a user message (Rust rewinds the durable transcript). */
  retryFromMessage(messageId: string): boolean {
    const ctx = sessionEnvelopeContext();
    const index = state.messages.findIndex((message) => message.id === messageId);
    if (!ctx || index < 0 || state.messages[index]?.role !== 'user') return false;
    state = {
      ...state,
      messages: state.messages.slice(0, index),
      inFlight: false,
      thinkingState: 'breathing',
      streamingActivityLevel: 0,
    };
    notify();
    void bridgeRetryMessage(state.activeSessionId, messageId, ctx).catch((err: unknown) => {
      console.error('Failed to retry message:', err);
    });
    return true;
  },

  setPermissionMode(mode: PermissionMode) {
    state = { ...state, permissionMode: mode };
    notify();
  },

  async setReasoningEffort(effort: ReasoningEffort | null): Promise<void> {
    const normalized = effort?.trim() ?? '';
    const sessionId = state.activeSessionId;
    if (sessionId) {
      const nextEffort = normalized;
      const existingView = sessionViews.get(sessionId);
      if (existingView) {
        sessionViews.set(sessionId, { ...existingView, reasoningEffort: nextEffort || null });
      }
      state = {
        ...state,
        reasoningEffort: nextEffort,
        sessions: state.sessions.map((session) =>
          session.id === sessionId ? { ...session, reasoningEffort: nextEffort || null } : session,
        ),
      };
      notify();
      if (context) {
        await bridgeSetSessionReasoningEffort(sessionId, nextEffort || null, context).catch(
          (error: unknown) => {
            toastStore.pushLocal(
              'error',
              `Could not save reasoning effort: ${decisionErrorMessage(error)}`,
            );
          },
        );
      }
      return;
    }
    if (isNativeFrontend()) {
      await patchPreferences({ reasoningEffort: normalized });
      return;
    }
    state = { ...state, reasoningEffort: normalized };
    notify();
  },

  async setSelectedModel(model: string): Promise<void> {
    const previousModel = state.selectedModel;
    const token = ++nextModelSelectionToken;
    pendingModelSelection = { id: model, token };
    explicitModelSelection = model;
    const nextSnapshot: AgentState = { ...state, selectedModel: model };
    const prevResolved = state.reasoningEffort;
    const nextResolved = resolvedEffortForState(state.reasoningEffort, nextSnapshot);
    const sessionId = state.activeSessionId;

    const matchedModel = state.availableModels.find((m) => m.id === model);
    const nextWindow = matchedModel?.context_window;
    const existingUsage = sessionId
      ? (state.contextUsageBySession[sessionId] ?? state.contextUsage)
      : state.contextUsage;
    const updatedUsage =
      existingUsage && typeof nextWindow === 'number' && nextWindow > 0
        ? { ...existingUsage, context_window: nextWindow }
        : existingUsage;

    // Apply optimistically in both native and non-native modes so the trigger
    // chip and reasoning control update immediately and resist stale events.
    state = {
      ...nextSnapshot,
      reasoningEffort: nextResolved,
      ...(updatedUsage
        ? {
            contextUsage: updatedUsage,
            ...(sessionId
              ? {
                  contextUsageBySession: {
                    ...state.contextUsageBySession,
                    [sessionId]: updatedUsage,
                  },
                }
              : {}),
          }
        : {}),
    };
    notify();

    if (isNativeFrontend()) {
      try {
        await patchPreferences({ selectedModel: model });
      } catch (err) {
        if (pendingModelSelection?.token === token) {
          pendingModelSelection = null;
          explicitModelSelection = previousModel || null;
          const reverted: AgentState = { ...state, selectedModel: previousModel };
          state = {
            ...reverted,
            reasoningEffort: resolvedEffortForState(state.reasoningEffort, reverted),
          };
          notify();
        }
        throw err;
      } finally {
        if (pendingModelSelection?.token === token) {
          pendingModelSelection = null;
        }
      }
    } else {
      pendingModelSelection = null;
    }

    if (sessionId && nextResolved !== prevResolved) {
      const existingView = sessionViews.get(sessionId);
      if (existingView) {
        sessionViews.set(sessionId, { ...existingView, reasoningEffort: nextResolved || null });
      }
      state = {
        ...state,
        reasoningEffort: nextResolved,
        sessions: state.sessions.map((session) =>
          session.id === sessionId ? { ...session, reasoningEffort: nextResolved || null } : session,
        ),
      };
      notify();
      if (context) {
        void bridgeSetSessionReasoningEffort(sessionId, nextResolved || null, context).catch(() => {});
      }
    }
  },

  async updateModelSettings(settings: Partial<ModelSettings>): Promise<void> {
    if (isNativeFrontend()) return patchPreferences(settings);
    const updated = {
      ...state.modelSettings,
      ...settings,
    };
    state = {
      ...state,
      modelSettings: updated,
    };
    saveStoredSettings(updated);
    notify();
  },

  async refreshModels(): Promise<Model[]> {
    try {
      const models = await fetchModels();
      this.setAvailableModels(models);
      return models;
    } catch (err) {
      console.error('Failed to fetch models from provider:', err);
      throw err;
    }
  },

  setThinkingState(thinkingState: ThinkingState) {
    state = { ...state, thinkingState };
    notify();
  },

  addPromptToHistory(prompt: string) {
    const trimmed = prompt.trim();
    if (!trimmed) return;
    const filtered = state.promptHistory.filter((p) => p !== trimmed);
    const updated = [trimmed, ...filtered].slice(0, 10);
    state = { ...state, promptHistory: updated };
    notify();
  },

  sendUserMessage(
    text: string,
    isSteer = false,
    editorContext?: EditorContextDto,
    attachments?: AttachmentDto[],
    contextMentions?: ContextMentionDto[],
  ): boolean {
    const trimmed = text.trim();
    const hasAttachments = Boolean(attachments && attachments.length > 0);
    const hasMentions = Boolean(contextMentions && contextMentions.length > 0);
    if (!trimmed && !hasAttachments && !hasMentions) return false;

    // Refuse to start a turn without a real workspace and a real catalog
    // model. The composer surfaces the same message and disables send.
    const gate = getComposerGate(state);
    const sessionContext = sessionEnvelopeContext();
    const modelToSend = resolveModelId(state);
    if (!gate.ready || !sessionContext || !modelToSend) return false;

    const hasFileAttachment = Boolean(attachments?.some((item) => item.kind !== 'image'));
    const displayPrompt =
      trimmed ||
      (hasMentions
        ? 'Please inspect the attached context.'
        : hasFileAttachment
        ? 'Please review the attached workspace files.'
        : 'Please inspect the attached image.');
    this.addPromptToHistory(displayPrompt);

    const targetSessionId = sessionContext.session_id ?? 'sess_default';
    const userImages = imageAttachmentsFromDtos(attachments);
    const badgeMentions = hasMentions
      ? contextMentions!.map(({ content: _content, ...rest }) => rest)
      : undefined;
    const userMsg: ChatMessage = {
      id: `msg_${Date.now()}_u`,
      role: 'user',
      content: displayPrompt,
      ...(userImages.length > 0 ? { images: userImages } : {}),
      ...(badgeMentions ? { contextMentions: badgeMentions } : {}),
      isSteer: isSteer || undefined,
      status: 'complete',
      timestamp: Date.now(),
    };

    const assistantMsg: ChatMessage = {
      id: `msg_${Date.now()}_a`,
      role: 'assistant',
      content: '',
      status: 'streaming',
      timestamp: Date.now(),
      toolCalls: [],
    };

    const promptToSend = isSteer
      ? `[STEERING DIRECTIVE - IMMEDIATE COURSE CORRECTION]: ${displayPrompt}`
      : displayPrompt;

    const mode = toAgentMode(state.permissionMode);

    const effectiveEffort = resolvedEffortForState(state.reasoningEffort);
    const { requestId, promise } = sendAgent(
      promptToSend,
      mode,
      modelToSend,
      { ...sessionContext, session_id: targetSessionId },
      {
        ...(effectiveEffort ? { reasoningEffort: effectiveEffort } : {}),
        systemInstructions: state.modelSettings.systemInstructions,
        temperature: state.modelSettings.temperature,
        ...(editorContext ? { editorContext } : {}),
        ...(hasAttachments ? { attachments } : {}),
        ...(hasMentions ? { contextMentions } : {}),
      },
    );
    activeRequestId = requestId;

    // The backend owns the transcript; these are the live render rows only.
    // Todos are NOT seeded from the prompt — `manage_todo` is the only writer.
    dismissedSessionErrors.delete(targetSessionId);
    const nextSessions = (
      state.activeSessionId || state.sessions.some((session) => session.id === targetSessionId)
        ? state.sessions
        : [
            {
              id: targetSessionId,
              title: trimmed.slice(0, 48),
              createdAt: Date.now(),
              updatedAt: Date.now(),
              tokenCount: 0,
              costUsd: 0,
              isRunning: true,
            },
            ...state.sessions,
          ]
    ).map((session) =>
      session.id === targetSessionId
        ? { ...session, isRunning: true, lastError: null, hasUnread: false }
        : session,
    );
    state = {
      ...state,
      sessions: nextSessions,
      activeSessionId: state.activeSessionId || targetSessionId,
      messages: [...state.messages, userMsg, assistantMsg],
      inFlight: true,
      lastError: null,
      thinkingState: 'working',
      streamingActivityLevel: isSteer ? 0.9 : 0.7,
    };
    selectedSessionId = state.activeSessionId;
    if (getFrontendSurface().kind === 'main') playCue('send');
    notify();
    promise.catch((err: unknown) => {
      // The command can reject after the user switches tabs or workspaces,
      // or after a terminal event already closed this request.
      if (context?.workspace_id !== sessionContext.workspace_id ||
          context?.core_instance_id !== sessionContext.core_instance_id || terminalRequests.has(requestId)) return;
      if (sessionContext.session_id && sessionContext.session_id !== state.activeSessionId &&
          sessionViews.get(sessionContext.session_id)?.requestId !== requestId) return;
      const payload = { request_id: requestId, session_id: targetSessionId };
      const applyFailure = () => {
        if (!isActiveEvent(payload)) return;
        const errObj = err as
          | { code?: string; message?: string; retryable?: boolean; is_auth_error?: boolean; http_status?: number }
          | undefined;
        const content =
          errObj?.code === 'not_connected'
            ? 'No AI provider is connected yet. Click the "connect" button in the bottom status bar or open Settings to configure your API key.'
            : errObj?.code === 'no_workspace'
            ? 'No workspace is currently open. Open a folder to start using the autonomous coding agent.'
            : `Could not reach the assistant: ${errObj?.message || 'Connection unavailable.'}`;
        const structuredError: ProtocolErrorDto = {
          code: errObj?.code || 'transport_error',
          message: content,
          retryable: typeof errObj?.retryable === 'boolean' ? errObj.retryable : false,
          is_auth_error: errObj?.code === 'not_connected' || Boolean(errObj?.is_auth_error),
          ...(typeof errObj?.http_status === 'number' ? { http_status: errObj.http_status } : {}),
        };

        const lastIdx = state.messages.length - 1;
        const nextMessages =
          lastIdx >= 0 &&
          state.messages[lastIdx].role === 'assistant' &&
          !state.messages[lastIdx].content
            ? state.messages.map((message, index) =>
                index === lastIdx
                  ? {
                      ...message,
                      content,
                      status: 'error' as const,
                      terminalError: content,
                      error: structuredError,
                    }
                  : message,
              )
            : markActiveMessageFailed(state.messages, content, structuredError);

        dismissedSessionErrors.delete(targetSessionId);
        state = {
          ...state,
          messages: nextMessages,
          sessions: updateSessionRuntime(targetSessionId, {
            isRunning: false,
            lastError: structuredError,
          }),
          lastError: structuredError,
          inFlight: false,
          thinkingState: 'breathing',
          streamingActivityLevel: 0,
        };
        terminalRequests.add(requestId);
        activeRequestId = null;
        notify();
        this.checkAndExecuteNextQueued();
      };
      if (!this.routeSessionEvent(payload, applyFailure)) applyFailure();
    });
    return true;
  },

  async steerActiveTurn(
    text: string,
    attachments?: AttachmentDto[],
    contextMentions?: ContextMentionDto[],
  ): Promise<void> {
    const trimmed = text.trim();
    const hasAttachments = Boolean(attachments && attachments.length > 0);
    const hasMentions = Boolean(contextMentions && contextMentions.length > 0);
    if (!trimmed && !hasAttachments && !hasMentions) return;
    if (state.inFlight) {
      const sessionContext = sessionEnvelopeContext();
      if (sessionContext && activeRequestId) {
        const stoppedRequestId = activeRequestId;
        try {
          // The steer must not race the stop: wait for the old turn to be
          // told to stop before starting the replacement turn.
          await stopChat(stoppedRequestId, sessionContext);
        } catch {
          // Tolerate stop failures (already finished/unknown request) and
          // still deliver the steering directive.
        }
      }
      // The steered turn is superseded: its row ends cancelled with the
      // partial text intact (never left "streaming" forever).
      state = { ...state, messages: markActiveMessageCancelled(state.messages) };
      activeRequestId = null;
    }
    this.sendUserMessage(trimmed, true, undefined, attachments, contextMentions);
  },

  async copyPrompt(text: string): Promise<boolean> {
    try {
      if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(text);
        return true;
      }
    } catch (err) {
      console.warn('Clipboard copy error:', err);
    }
    return false;
  },

  rewindToPrompt(messageId: string, restoreDraft = true): { restoredText: string } | null {
    const idx = state.messages.findIndex((m) => m.id === messageId);
    if (idx === -1) return null;
    const targetMsg = state.messages[idx];
    const restoredText = targetMsg.content;

    if (state.inFlight) {
      this.stopActiveTurn();
    }

    // Rewind rolls back messages to before this prompt
    const kept = state.messages.slice(0, idx);

    state = {
      ...state,
      messages: kept,
      inFlight: false,
      thinkingState: 'breathing',
      streamingActivityLevel: 0,
    };
    notify();

    if (restoreDraft && typeof window !== 'undefined') {
      window.dispatchEvent(
        new CustomEvent('skarn:set-composer-draft', { detail: { text: restoredText } })
      );
    }

    return { restoredText };
  },

  editPromptInPlace(messageId: string, newText: string) {
    const trimmed = newText.trim();
    if (!trimmed) return;
    const updated = state.messages.map((m) =>
      m.id === messageId ? { ...m, content: trimmed, isEdited: true } : m
    );
    state = { ...state, messages: updated };
    notify();
  },

  resubmitEditedPrompt(messageId: string, newText: string) {
    const trimmed = newText.trim();
    if (!trimmed) return;
    const idx = state.messages.findIndex((m) => m.id === messageId);
    if (idx === -1) return;
    if (state.inFlight) {
      this.stopActiveTurn();
    }
    const kept = state.messages.slice(0, idx);
    state = { ...state, messages: kept };
    notify();
    this.sendUserMessage(trimmed);
  },

  async queuePrompt(
    text: string,
    mode?: PermissionMode,
    editorContext?: EditorContextDto,
    attachments?: AttachmentDto[],
    contextMentions?: ContextMentionDto[],
  ): Promise<string> {
    const trimmed = text.trim();
    const hasAttachments = Boolean(attachments && attachments.length > 0);
    const hasMentions = Boolean(contextMentions && contextMentions.length > 0);
    if (!trimmed && !hasAttachments && !hasMentions) return '';
    const ctx = sessionEnvelopeContext();
    if (!ctx || !getComposerGate(state).ready) return '';
    const id = crypto.randomUUID();
    const prompt = trimmed || (hasMentions ? 'Please inspect the attached context.' : 'Please review the attached workspace files.');
    await queueAgentPrompt(capturedRequest(prompt, mode, editorContext, attachments, contextMentions), ctx, id);
    return id;
  },

  async removeQueuedPrompt(id: string): Promise<void> {
    const ctx = sessionEnvelopeContext();
    if (ctx?.session_id) await removeQueuedAgentPrompt(ctx.session_id, id, ctx);
  },

  async updateQueuedPrompt(id: string, newText: string): Promise<void> {
    const trimmed = newText.trim();
    if (!trimmed) return;
    const ctx = sessionEnvelopeContext();
    const item = state.promptQueue.find((entry) => entry.id === id);
    if (ctx?.session_id && item?.request) {
      await updateQueuedAgentPrompt(ctx.session_id, id, { ...item.request, prompt: trimmed }, ctx);
    }
  },

  async clearPromptQueue(): Promise<void> {
    const ctx = sessionEnvelopeContext();
    if (ctx?.session_id) await clearAgentPromptQueue(ctx.session_id, ctx);
  },

  async promoteQueuedPrompt(id: string): Promise<void> {
    const item = state.promptQueue.find((q) => q.id === id);
    if (!item) return;
    const remaining = state.promptQueue.filter((q) => q.id !== id);
    const ctx = sessionEnvelopeContext();
    if (ctx?.session_id) await reorderAgentPromptQueue(ctx.session_id, [item, ...remaining].map((entry) => entry.id), ctx);
  },

  async reorderPromptQueue(fromIndex: number, toIndex: number): Promise<void> {
    if (fromIndex < 0 || fromIndex >= state.promptQueue.length) return;
    if (toIndex < 0 || toIndex >= state.promptQueue.length) return;
    const q = [...state.promptQueue];
    const [moved] = q.splice(fromIndex, 1);
    q.splice(toIndex, 0, moved);
    const ctx = sessionEnvelopeContext();
    if (ctx?.session_id) await reorderAgentPromptQueue(ctx.session_id, q.map((entry) => entry.id), ctx);
  },

  checkAndExecuteNextQueued() {
    // Rust alone starts queued turns. Replay and background webviews never dispatch them.
  },

  async resumePromptQueue(): Promise<void> {
    const ctx = sessionEnvelopeContext();
    if (ctx?.session_id) await resumeAgentPromptQueue(ctx.session_id, ctx);
  },

  appendAssistantDelta(delta: string) {
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex < 0) return;
    const lastMsg = state.messages[lastMsgIndex];
    if (!lastMsg || lastMsg.role !== 'assistant') return;

    const newContent = lastMsg.content + delta;
    const updated = {
      ...lastMsg,
      content: newContent,
    };

    const newMessages = [...state.messages];
    newMessages[lastMsgIndex] = updated;

    // Todos are owned by the session store (`todos_changed`), never
    // derived from assistant prose.
    state = {
      ...state,
      messages: newMessages,
      thinkingState: 'connecting',
      streamingActivityLevel: Math.min(1.0, state.streamingActivityLevel + 0.1),
    };
    notify();
  },

  addToolCall(toolCall: Omit<AgentToolCall, 'id' | 'startedAt'>): string {
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex < 0) return '';
    const lastMsg = state.messages[lastMsgIndex];
    if (!lastMsg || lastMsg.role !== 'assistant') return '';

    const callId = `call_${Date.now()}_${Math.random().toString(36).slice(2, 6)}`;
    const fullCall: AgentToolCall = {
      ...toolCall,
      id: callId,
      startedAt: Date.now(),
    };

    const updated = {
      ...lastMsg,
      toolCalls: [...(lastMsg.toolCalls || []), fullCall],
    };

    const newMessages = [...state.messages];
    newMessages[lastMsgIndex] = updated;

    state = {
      ...state,
      messages: newMessages,
      thinkingState: fullCall.toolName === 'read_file' ? 'searching' : 'solving',
    };
    notify();
    return callId;
  },

  updateToolResult(
    callId: string,
    resultSummary: string,
    isErr = false,
    exitCode?: number,
    policyBlocked = false,
  ) {
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex < 0) return;
    const lastMsg = state.messages[lastMsgIndex];
    if (!lastMsg || !lastMsg.toolCalls) return;

    const updatedCalls = lastMsg.toolCalls.map((c) => {
      if (c.id === callId) {
        return {
          ...c,
          status: (isErr ? 'error' : 'completed') as AgentToolCall['status'],
          resultSummary,
          ...(policyBlocked
            ? { policyBlocked: true, exitCode: undefined }
            : { exitCode: exitCode ?? (isErr ? 1 : 0) }),
          durationMs: Date.now() - c.startedAt,
        };
      }
      return c;
    });

    const updated = { ...lastMsg, toolCalls: updatedCalls };
    const newMessages = [...state.messages];
    newMessages[lastMsgIndex] = updated;

    state = { ...state, messages: newMessages, thinkingState: 'working' };
    notify();
  },

  handleScopedApprovalDecision(
    approvalId: string,
    grant: GrantDecisionDto,
    targetPattern?: string,
  ): Promise<boolean> {
    const target = findApprovalCard(approvalId) as WorkflowToolCall | undefined;
    if (!target || target.status !== 'needs_approval') return Promise.resolve(false);
    if (
      (target.risk === 'high' || target.risk === 'critical') &&
      (grant === 'allow_session' || grant === 'allow_project')
    ) {
      updateToolCallCard(approvalId, {
        decisionError: 'High/critical risk actions only permit Allow once or Deny.',
      });
      return Promise.resolve(false);
    }
    const requestId = pendingApprovalRequests.get(approvalId) ?? target.requestId ?? activeRequestId;
    const childOwner = childApprovalOwners.get(approvalId);
    const sessionContext = requestId
      ? childOwner && context
        ? { ...context, session_id: childOwner.parentSessionId }
        : sessionEnvelopeContext()
      : null;
    if (!requestId || !sessionContext) return Promise.resolve(false);

    const isAllow = grant.startsWith('allow');
    const decision = isAllow ? 'approve' : 'deny';
    const resolution: AgentDecisionResolution = {
      kind: 'scoped',
      grant,
      ...(targetPattern ? { target_pattern: targetPattern } : {}),
    };

    updateToolCallCard(approvalId, { decisionSubmitting: true, decisionError: undefined });
    return agentDecision(requestId, approvalId, decision, sessionContext, resolution)
      .then(() => {
        pendingApprovalRequests.delete(approvalId);
        childApprovalOwners.delete(approvalId);
        updateToolCallCard(approvalId, {
          status: isAllow ? 'approved' : 'denied',
          resolution,
          decisionSubmitting: false,
          decisionError: undefined,
        });
        state = {
          ...state,
          thinkingState: isAllow ? 'solving' : 'breathing',
        };
        notify();
        return true;
      })
      .catch((error: unknown) => {
        updateToolCallCard(approvalId, {
          decisionSubmitting: false,
          decisionError: decisionErrorMessage(error),
        });
        return false;
      });
  },

  handleApprovalDecision(
    approvalId: string,
    decision: 'approve' | 'deny' | 'approve_all' | 'revise',
  ): void | Promise<void> {
    const target = findApprovalCard(approvalId) as WorkflowToolCall | undefined;
    const childOwner = childApprovalOwners.get(approvalId);
    // A child card never grants this turn's blanket approval.
    if (childOwner && decision === 'approve_all') return;
    const planCard = Boolean(target?.plan) || target?.toolName === 'exit_plan_mode';
    // A question is never approved or denied generically: it needs text or
    // one of the offered options (the answerQuestion route).
    if (target?.decisionPrompt?.kind === 'question') return;
    // A plan card only offers Approve/Revise: a blanket approval is a
    // different grant and must never skip the plan decision.
    if (planCard && decision === 'approve_all') return;
    if (!planCard && (target?.toolName === 'run_workflow' || target?.workflow || workflowConfirmations.has(approvalId))) {
      if (decision === 'revise') return;
      return submitWorkflowConfirmation(approvalId, decision);
    }
    // Route to the request that raised this approval, not whatever request
    // happens to be newest globally. Without a resolvable request the card
    // stays parked (flipping it would lie about a decision never sent).
    const requestId = pendingApprovalRequests.get(approvalId) ?? activeRequestId;
    const sessionContext = requestId
      ? childOwner && context
        ? { ...context, session_id: childOwner.parentSessionId }
        : sessionEnvelopeContext()
      : null;
    if (!requestId || !sessionContext) return;

    const mappedDecision = decision === 'approve_all' ? 'approve_all_this_turn' : decision;

    // A child card stays parked until its decision route actually succeeds:
// the pet transcript and the parent awareness card both show the truth.
    if (childOwner) {
      updateToolCallCard(approvalId, { decisionSubmitting: true, decisionError: undefined });
      return agentDecision(requestId, approvalId, mappedDecision, sessionContext).then(() => {
        pendingApprovalRequests.delete(approvalId);
        childApprovalOwners.delete(approvalId);
        updateToolCallCard(approvalId, {
          status: decision === 'deny' || decision === 'revise' ? 'denied' : 'approved',
          decisionSubmitting: false,
          decisionError: undefined,
        });
      }).catch((error: unknown) => {
        updateToolCallCard(approvalId, {
          decisionSubmitting: false,
          decisionError: decisionErrorMessage(error),
        });
      });
    }

    // Phase 8: the agent's `run_workflow` card is the confirmation moment.
    // The workflow-specific route above waits for the exact script/command set
    // to be accepted before telling the agent turn that the run is starting.
    void agentDecision(requestId, approvalId, mappedDecision, sessionContext).catch(() => {});
    pendingApprovalRequests.delete(approvalId);

    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex < 0) return;
    const lastMsg = state.messages[lastMsgIndex];
    if (!lastMsg || !lastMsg.toolCalls) return;

    const updatedCalls = lastMsg.toolCalls.map((c) => {
      const isPlan = c.approvalId === approvalId && (Boolean((c as WorkflowToolCall).plan) || c.toolName === 'exit_plan_mode');
      if (c.approvalId === approvalId || (decision === 'approve_all' && !c.backgroundChild && c.toolName !== 'run_workflow' && !(c as WorkflowToolCall).workflow && !(c as WorkflowToolCall).plan)) {
        return {
          ...c,
          status: (decision === 'deny' || decision === 'revise' ? 'denied' : 'approved') as AgentToolCall['status'],
          resultSummary: isPlan && decision === 'revise'
            ? 'Revision requested — the session stays in plan mode.'
            : c.resultSummary,
        };
      }
      return c;
    });

    const updated = { ...lastMsg, toolCalls: updatedCalls };
    const newMessages = [...state.messages];
    newMessages[lastMsgIndex] = updated;

    state = {
      ...state,
      messages: newMessages,
      thinkingState: decision === 'deny' || decision === 'revise' ? 'breathing' : 'solving',
    };
    notify();
  },

  completeActiveTurn(metricsUpdate?: Partial<AgentMetrics>) {
    if (activeRequestId) terminalRequests.add(activeRequestId);
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex >= 0) {
      const lastMsg = state.messages[lastMsgIndex];
      if (lastMsg && lastMsg.role === 'assistant') {
        const updated = { ...lastMsg, status: lastMsg.status === 'error' ? 'error' as const : 'complete' as const };
        const newMessages = [...state.messages];
        newMessages[lastMsgIndex] = updated;
        state = { ...state, messages: newMessages };
      }
    }

    state = {
      ...state,
      inFlight: false,
      thinkingState: 'breathing',
      streamingActivityLevel: 0,
      sessions: state.activeSessionId
        ? updateSessionRuntime(state.activeSessionId, { isRunning: false })
        : state.sessions,
      metrics: {
        ...state.metrics,
        ...metricsUpdate,
      },
    };
    activeRequestId = null;
    notify();
    this.checkAndExecuteNextQueued();
  },

  stopActiveTurn() {
    const sessionContext = sessionEnvelopeContext();
    if (sessionContext && activeRequestId) {
      void stopChat(activeRequestId, sessionContext).catch(() => {});
    }
    // The backend keeps the partial transcript; the live row is marked
    // cancelled (not errored) so a user stop is never shown as a failure.
    // Mark before `completeActiveTurn` adds the request to `terminalRequests`,
    // so a late terminal event cannot overwrite the state.
    state = { ...state, messages: markActiveMessageCancelled(state.messages) };
    this.completeActiveTurn();
  },

  handleChatDelta(payload: { request_id: string; session_id?: string; text: string }) {
    if (!isActiveEvent(payload)) return;
    this.appendAssistantDelta(payload.text);
  },

  handleChatCompleted(payload: ChatCompletedPayload) {
    const targetId = payload.session_id || state.activeSessionId;
    if (!isActiveEvent(payload)) {
      if (targetId && state.sessions.some((s) => s.id === targetId && s.isRunning)) {
        state = {
          ...state,
          sessions: updateSessionRuntime(targetId, { isRunning: false, lastError: null }),
        };
        notify();
      }
      return;
    }
    const lastIndex = state.messages.length - 1;
    if (lastIndex >= 0 && state.messages[lastIndex]?.role === 'assistant') {
      const messages = [...state.messages];
      messages[lastIndex] = {
        ...messages[lastIndex]!,
        id: payload.message_id,
        content: payload.text,
        turnId: payload.turn_id,
        ...(payload.model_id ? { modelId: payload.model_id } : {}),
      };
      state = { ...state, messages };
    }
    if (targetId) dismissedSessionErrors.delete(targetId);
    state = {
      ...state,
      lastError: null,
      sessions: targetId
        ? updateSessionRuntime(targetId, {
            isRunning: false,
            lastError: null,
            ...(routingSessionEvent && !hydratingSnapshot ? { hasUnread: true } : {}),
          })
        : state.sessions,
    };
    this.completeActiveTurn({
      totalTokens: payload.total_tokens,
      costUsd: payload.cost_usd,
    });
  },

  handleChatFailed(payload: {
    request_id?: string;
    session_id?: string;
    turn_id?: string;
    error: Partial<ProtocolErrorDto> & { message: string };
  }) {
    const targetId = payload.session_id || state.activeSessionId;
    if (!isActiveEvent(payload)) {
      if (targetId && state.sessions.some((s) => s.id === targetId && s.isRunning)) {
        state = {
          ...state,
          sessions: updateSessionRuntime(targetId, { isRunning: false }),
        };
        notify();
      }
      return;
    }
    const normalizedError: ProtocolErrorDto = {
      code: payload.error.code ?? 'chat_failed',
      message: payload.error.message,
      retryable: payload.error.retryable ?? false,
      ...(typeof payload.error.is_auth_error === 'boolean'
        ? { is_auth_error: payload.error.is_auth_error }
        : {}),
      ...(typeof payload.error.http_status === 'number'
        ? { http_status: payload.error.http_status }
        : {}),
    };
    if (targetId) dismissedSessionErrors.delete(targetId);
    // Partial text is preserved and the surfaced error is appended, never
    // substituted; the row is flagged as an error for the feed.
    state = {
      ...state,
      lastError: normalizedError,
      sessions: targetId
        ? updateSessionRuntime(targetId, { isRunning: false, lastError: normalizedError })
        : state.sessions,
      messages: markActiveMessageFailed(state.messages, normalizedError.message, normalizedError, payload.turn_id),
    };
    this.completeActiveTurn();
  },

  dismissLastError(): void {
    const targetId = state.activeSessionId;
    if (targetId && state.lastError) {
      dismissedSessionErrors.set(targetId, sessionErrorKey(state.lastError));
    }
    state = {
      ...state,
      lastError: null,
      sessions: targetId ? updateSessionLastError(targetId, null) : state.sessions,
    };
    notify();
  },

  handleToolCallStarted(payload: ToolCallStartedPayload) {
    if (!isActiveEvent(payload)) return;
    let parsedArgs: Record<string, unknown> | undefined;
    let argsSummary = payload.tool_name;
    try {
      parsedArgs = JSON.parse(payload.args_json);
      if (parsedArgs && typeof parsedArgs === 'object') {
        if ('path' in parsedArgs) argsSummary = String(parsedArgs.path);
        else if ('command' in parsedArgs) argsSummary = String(parsedArgs.command);
        else if ('query' in parsedArgs) argsSummary = String(parsedArgs.query);
        else argsSummary = JSON.stringify(parsedArgs);
      }
    } catch {
      argsSummary = payload.args_json;
    }

    // `run_workflow` is the one tool whose card is a grant: parse the §18.1
    // payload from the same arguments the approval later repeats, and label
    // the header with the workflow name instead of the whole JSON blob.
    const workflow =
      payload.tool_name === 'run_workflow'
        ? workflowApprovalFromArgs(parsedArgs)
        : undefined;
    // Phase 9b: an `exit_plan_mode` call carries its steps before the card.
    const plan =
      payload.tool_name === 'exit_plan_mode'
        ? planApprovalFromArgs(parsedArgs)
        : undefined;

    // Phase 9b: todos are session state owned by Rust. The store is updated
    // only by the authoritative `todos_changed` event — never inferred from
    // a tool's arguments and never advanced by another tool's start.
    const updatedTodos = state.todos;

    // The roster is backend-reported. A tool start never fabricates a child.
    const updatedSubagents = state.subagents;

    const toolCall: WorkflowToolCall = {
      id: payload.call_id,
      toolName: payload.tool_name,
      argsSummary: workflow?.name
        ? workflow.name
        : plan?.summary || (plan ? `${plan.steps.length}-step plan` : argsSummary),
      argsRaw: parsedArgs,
      status: 'running',
      requestId: payload.request_id,
      turnId: payload.turn_id,
      decisionTrace: state.decisionTracesByCallId[payload.call_id],
      // A workflow grant renders from this payload even before its approval.
      workflow,
      plan,
      startedAt: Date.now(),
    };

    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex >= 0 && state.messages[lastMsgIndex]?.role === 'assistant') {
      const lastMsg = state.messages[lastMsgIndex]!;
      const updated = {
        ...lastMsg,
        turnId: lastMsg.turnId ?? payload.turn_id,
        toolCalls: [...(lastMsg.toolCalls || []), toolCall],
      };
      const newMessages = [...state.messages];
      newMessages[lastMsgIndex] = updated;
      state = {
        ...state,
        messages: newMessages,
        todos: updatedTodos,
        todosBySession: {
          ...state.todosBySession,
          ...(state.activeSessionId ? { [state.activeSessionId]: updatedTodos } : {}),
        },
        subagents: updatedSubagents,
        thinkingState: payload.tool_name === 'read_file' ? 'searching' : 'solving',
      };
      notify();
    } else {
      state = {
        ...state,
        todos: updatedTodos,
        todosBySession: {
          ...state.todosBySession,
          ...(state.activeSessionId ? { [state.activeSessionId]: updatedTodos } : {}),
        },
        subagents: updatedSubagents,
        thinkingState: payload.tool_name === 'read_file' ? 'searching' : 'solving',
      };
      notify();
    }
  },

  handleToolResult(payload: ToolResultPayload) {
    if (!isActiveEvent(payload)) return;
    this.updateToolResult(
      payload.call_id,
      payload.result_summary,
      payload.is_err,
      undefined,
      Boolean(payload.policy_blocked),
    );
  },

  handleApprovalNeeded(payload: ApprovalNeededPayload, backgroundChildEvent = false) {
    const childTarget = childApprovalTarget(payload);
    // A late card after completion/cancellation must never resurrect the child.
    if (childTarget && completedSubagentIds.has(childTarget.childId)) return;
    const parentVisible = !payload.session_id || payload.session_id === state.activeSessionId;
    // Remember which request owns this approval before any transcript write.
    if (payload.request_id) {
      pendingApprovalRequests.set(payload.approval_id, payload.request_id);
    }
    // A child card belongs to the child transcript even when another parent
    // session is on screen. Opening that pet/session later must show the park.
    if (childTarget) attachChildApprovalCard(payload, childTarget);
    if (!parentVisible) return;
    // A background child can ask after its parent turn ended. Its card is
    // still bound to the same session and is safe to render there.
    if (!isActiveEvent(payload) && !backgroundChildEvent && !childTarget) return;
    if (payload.tool_name === 'run_workflow' && !state.inFlight && activeRequestId === payload.request_id) return;
    const existingConfirmation = workflowConfirmations.get(payload.approval_id);
    if (existingConfirmation && (
      existingConfirmation.workflow || existingConfirmation.requestId !== payload.request_id ||
      existingConfirmation.sessionId !== payload.session_id || payload.tool_name !== 'run_workflow'
    )) return;
    if (payload.tool_name === 'run_workflow' && validWorkflowApproval(payload.workflow)) {
      const confirmation = existingConfirmation ?? {
        requestId: payload.request_id,
        sessionId: payload.session_id,
        context: context ? { ...context } : null,
        workflow: null,
        submitting: false,
        accepted: false,
      };
      confirmation.workflow = { ...payload.workflow, commands: [...payload.workflow.commands] };
      workflowConfirmations.set(payload.approval_id, confirmation);
    }
    // Remember which request owns this approval so the decision targets it.
    if (payload.request_id) {
      pendingApprovalRequests.set(payload.approval_id, payload.request_id);
    }
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex < 0) return;
    const lastMsg = state.messages[lastMsgIndex];
    if (!lastMsg) return;

    // A workflow card is a grant, not a diff: the payload rides `workflow`
    // and its script is never counted as a diff hunk.
    const workflow = payload.workflow;
    const plan = payload.plan;
    const questionPrompt = payload.prompt?.kind === 'question';
    const diffHunks =
      !workflow && !plan && !questionPrompt && payload.diff_or_input ? [payload.diff_or_input] : undefined;
    const approvalCall: WorkflowToolCall = {
      id: `call_appr_${payload.approval_id}`,
      toolName: payload.tool_name,
      argsSummary: plan?.summary || payload.path_or_command,
      status: 'needs_approval',
      approvalId: payload.approval_id,
      requestId: payload.request_id,
      turnId: payload.turn_id,
      risk: payload.risk,
      actionClass: payload.action_class,
      questionTimeout: payload.question_timeout,
      backgroundChild: Boolean(childTarget) || backgroundChildEvent,
      workflow,
      decisionPrompt: payload.prompt,
      plan,
      resultSummary: undefined,
      diff: diffHunks
        ? {
            added: 1,
            removed: 0,
            hunks: diffHunks,
          }
        : undefined,
      startedAt: Date.now(),
    };

    const existingCalls = lastMsg.toolCalls ?? [];
    // The `run_workflow` started card and its approval are one grant: upgrade
    // the running card in place (keeping its id, so the turn's later
    // `tool_result` lands on it) instead of appending a second card. Every
    // other tool keeps the append-only behavior.
    let upgradeIndex = -1;
    if (payload.tool_name === 'run_workflow') {
      for (let index = existingCalls.length - 1; index >= 0; index -= 1) {
        const call = existingCalls[index]!;
        if (call.id === approvalCall.id) {
          upgradeIndex = index;
          break;
        }
        if (call.toolName === 'run_workflow' && !call.approvalId) {
          upgradeIndex = index;
          break;
        }
      }
    }

    const toolCalls =
      upgradeIndex >= 0
        ? existingCalls.map((call, index) =>
            index === upgradeIndex
              ? {
                  ...call,
                  ...approvalCall,
                  id: call.id,
                  startedAt: call.startedAt,
                }
              : call,
          )
        : [...existingCalls, approvalCall];

    const updated = {
      ...lastMsg,
      turnId: lastMsg.turnId ?? payload.turn_id,
      toolCalls,
    };
    const newMessages = [...state.messages];
    newMessages[lastMsgIndex] = updated;

    state = {
      ...state,
      messages: newMessages,
      thinkingState: 'breathing',
    };
    notify();
  },

  handlePlanStateChanged(payload: PlanStateChangedPayload) {
    if (payload.session_id && state.activeSessionId && payload.session_id !== state.activeSessionId) {
      return;
    }
    const plan = validPlanApproval(payload.plan) ? payload.plan : null;
    state = {
      ...state,
      planPhase: payload.phase ?? 'executing',
      plan,
    };
    notify();
  },

  handleTodosChanged(payload: TodosChangedPayload) {
    this.applySessionTodos(payload);
  },

  handleAgentStateChanged(payload: AgentStateChangedPayload) {
    if (!isActiveEvent(payload)) return;
    const targetId = payload.session_id || state.activeSessionId;
    let mappedState: ThinkingState = 'breathing';
    switch (payload.state) {
      case 'thinking':
        mappedState = 'working';
        break;
      case 'running_tool':
        mappedState = payload.tool_name === 'read_file' ? 'searching' : 'solving';
        break;
      case 'awaiting_approval':
      case 'done':
        mappedState = 'breathing';
        break;
    }
    const stillRunning = payload.state !== 'done';
    state = {
      ...state,
      thinkingState: mappedState,
      inFlight: stillRunning,
      sessions: targetId
        ? updateSessionRuntime(targetId, {
            isRunning: stillRunning,
            ...(stillRunning ? { hasUnread: false } : {}),
          })
        : state.sessions,
    };
    notify();
  },

  handleAgentTurnDone(payload: AgentTurnDonePayload) {
    const targetId = payload.session_id || state.activeSessionId;
    if (!isActiveEvent(payload)) {
      if (payload.request_id) terminalRequests.add(payload.request_id);
      if (targetId && state.sessions.some((s) => s.id === targetId && s.isRunning)) {
        state = {
          ...state,
          sessions: updateSessionRuntime(targetId, { isRunning: false }),
        };
        notify();
      }
      return;
    }
    terminalRequests.add(payload.request_id);
    const stoppedByUser = isUserStoppedTurn(payload.completed, payload.end_message);
    if (!hydratingSnapshot && getFrontendSurface().kind === 'main') {
      playCue(payload.completed ? 'complete' : stoppedByUser ? 'notify' : 'error');
    }
    const lastMsgIndex = state.messages.length - 1;
    if (lastMsgIndex >= 0 && state.messages[lastMsgIndex]?.role === 'assistant') {
      const lastMsg = state.messages[lastMsgIndex]!;
      let content = lastMsg.content;
      if (!content.trim()) {
        if (payload.end_message && payload.end_message.trim()) {
          content = payload.end_message;
        } else if (payload.completed) {
          content = 'I have completed your request.';
        } else {
          content = 'The assistant completed without output. Please check your model settings and connection.';
        }
      }
      const turnFailed = !payload.completed && !stoppedByUser;
      const resolvedError: ProtocolErrorDto | null =
        payload.error ??
        (turnFailed
          ? {
              code: 'turn_failed',
              message: payload.end_message?.trim() || content,
              retryable: true,
              is_auth_error: false,
            }
          : null);
      const updated: CancelledChatMessage = {
        ...lastMsg,
        content,
        turnId: lastMsg.turnId ?? payload.turn_id,
        ...(payload.model_id ? { modelId: payload.model_id } : {}),
        ...(resolvedError ? { error: resolvedError, terminalError: resolvedError.message } : {}),
        // A user stop is a lifecycle end, not a failure: keep the partial
        // text, flag the row cancelled, and only real errors use `error`.
        status: payload.completed || stoppedByUser ? 'complete' : 'error',
        cancelled: stoppedByUser || undefined,
      };
      const newMessages = [...state.messages];
      newMessages[lastMsgIndex] = updated;
      state = { ...state, messages: newMessages };
    } else if (!payload.completed || (payload.end_message && payload.end_message.trim())) {
      const fallbackContent = payload.end_message?.trim()
        ? payload.end_message
        : 'The assistant completed without output. Please check your model settings and connection.';
      const turnFailed = !payload.completed && !stoppedByUser;
      const resolvedError: ProtocolErrorDto | null =
        payload.error ??
        (turnFailed
          ? {
              code: 'turn_failed',
              message: fallbackContent,
              retryable: true,
              is_auth_error: false,
            }
          : null);
      const appended: CancelledChatMessage = {
        id: `msg_${payload.request_id}_a`,
        role: 'assistant',
        content: fallbackContent,
        turnId: payload.turn_id,
        ...(payload.model_id ? { modelId: payload.model_id } : {}),
        ...(resolvedError ? { error: resolvedError, terminalError: resolvedError.message } : {}),
        status: payload.completed || stoppedByUser ? 'complete' : 'error',
        cancelled: stoppedByUser || undefined,
        timestamp: Date.now(),
        toolCalls: [],
      };
      state = { ...state, messages: [...state.messages, appended] };
    }

    const cleanComplete = (payload.completed && !payload.error) || stoppedByUser;
    const nextLastError: ProtocolErrorDto | null = cleanComplete
      ? null
      : (payload.error ?? {
          code: 'turn_failed',
          message: payload.end_message?.trim() || 'Turn failed.',
          retryable: true,
          is_auth_error: false,
        });
    if (targetId) dismissedSessionErrors.delete(targetId);

    const nextContextUsage = payload.context_usage
      ?? (targetId ? (state.contextUsageBySession[targetId] ?? state.contextUsage) : state.contextUsage);
    const nextContextUsageBySession = targetId && payload.context_usage
      ? { ...state.contextUsageBySession, [targetId]: payload.context_usage }
      : state.contextUsageBySession;

    // Todos are not rewritten here: the plan stays exactly what the backend
    // last stored. A turn ending is not a todo status change, and a child
    // that outlives the parent turn keeps its own backend-reported state.
    state = {
      ...state,
      inFlight: false,
      lastError: nextLastError,
      sessions: targetId
        ? updateSessionRuntime(targetId, {
            isRunning: false,
            lastError: nextLastError,
            ...(payload.context_usage ? { contextUsage: payload.context_usage } : {}),
            ...(routingSessionEvent && !hydratingSnapshot && cleanComplete ? { hasUnread: true } : {}),
          })
        : state.sessions,
      thinkingState: 'breathing',
      streamingActivityLevel: 0,
      contextUsageBySession: nextContextUsageBySession,
      contextUsage: !targetId || targetId === state.activeSessionId ? nextContextUsage : state.contextUsage,
      metrics: {
        ...state.metrics,
        totalTokens: payload.total_tokens,
        costUsd: payload.cost_usd,
        activeToolsCount: payload.num_tools,
        approvedCount: payload.approved,
        deniedCount: payload.denied,
      },
    };
    activeRequestId = null;
    notify();
    this.checkAndExecuteNextQueued();
  },

  handleAgentEvent(payload: { request_id: string; approval: Approval | null; message: string }) {
    if (!isActiveEvent(payload)) return;
    if (payload.approval) {
      this.handleApprovalNeeded({
        request_id: payload.request_id,
        session_id: state.activeSessionId,
        turn_id: 'turn_live',
        approval_id: payload.approval.approval_id,
        tool_name: 'operation',
        path_or_command: payload.approval.summary,
        prompt: payload.approval.decision_prompt,
      });
    }
    if (payload.message) {
      this.appendAssistantDelta(payload.message);
    }
  },

  /**
   * Answer a parked structured question. Exactly one answer path is required:
   * a known option id and/or non-empty free text. Nothing is sent on an empty
   * form, and the card shows the transport error if the decision fails.
   */
  answerQuestion(
    approvalId: string,
    optionId: string | null,
    freeText: string,
  ): Promise<boolean> {
    const card = findApprovalCard(approvalId);
    const prompt = card?.decisionPrompt;
    if (!prompt || prompt.kind !== 'question') return Promise.resolve(false);
    const text = freeText.trim();
    const ownsOption = optionId
      ? prompt.options.some((option) => option.id === optionId)
      : false;
    if (!ownsOption && !text) {
      updateToolCallCard(approvalId, {
        decisionError: 'Choose an option or type an answer before sending.',
      });
      return Promise.resolve(false);
    }
    return submitPromptDecision(approvalId, 'answer', {
      kind: 'question',
      ...(ownsOption ? { option_id: optionId! } : {}),
      ...(text ? { text } : {}),
    });
  },

  /**
   * Answer a parked plan review. `request_changes` maps to Deny (the loop
   * continues) and carries the revision note; approve maps to the normal
   * permit so the session can flip into execution.
   */
  resolvePlan(
    approvalId: string,
    decision: 'approve' | 'request_changes',
    feedback = '',
  ): Promise<boolean> {
    const card = findApprovalCard(approvalId);
    const prompt = card?.decisionPrompt;
    if (prompt?.kind !== 'plan' && !(card as WorkflowToolCall | undefined)?.plan) return Promise.resolve(false);
    const note = feedback.trim();
    if (decision === 'request_changes' && !note) {
      updateToolCallCard(approvalId, {
        decisionError: 'Describe the changes you want before sending.',
      });
      return Promise.resolve(false);
    }
    return submitPromptDecision(
      approvalId,
      decision === 'approve' ? 'approve' : 'revise',
      {
        kind: 'plan',
        decision,
        ...(note ? { feedback: note } : {}),
      },
    );
  },

  async toggleSessionTask(taskId: string, status: TodoStatus): Promise<boolean> {
    const sessionId = state.activeSessionId;
    if (!context || !sessionId) return false;
    try {
      await bridgeToggleSessionTask(sessionId, taskId, status, context);
      const updated = state.todos.map((todo) =>
        todo.id === taskId ? { ...todo, status, updatedAt: Date.now() } : todo,
      );
      state = {
        ...state,
        todos: updated,
        todosBySession: {
          ...state.todosBySession,
          [sessionId]: updated,
        },
      };
      notify();
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not update task: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async addSessionTask(title: string, activeForm?: string): Promise<boolean> {
    const trimmed = title.trim();
    const sessionId = state.activeSessionId;
    if (!trimmed || !context || !sessionId) return false;
    try {
      await bridgeMutateSessionTasks(
        sessionId,
        {
          kind: 'add',
          title: trimmed,
          ...(activeForm?.trim() ? { active_form: activeForm.trim() } : {}),
        },
        context,
      );
      const nextId = `todo-${state.todos.length + 1}`;
      const newTodo: AgentTodo = {
        id: nextId,
        text: trimmed,
        status: 'pending',
        ...(activeForm?.trim() ? { activeForm: activeForm.trim() } : {}),
        updatedAt: Date.now(),
      };
      const updated = [...state.todos, newTodo];
      state = {
        ...state,
        todos: updated,
        todosBySession: {
          ...state.todosBySession,
          [sessionId]: updated,
        },
      };
      notify();
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not add task: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async clearCompletedSessionTasks(): Promise<boolean> {
    const sessionId = state.activeSessionId;
    if (!context || !sessionId) return false;
    try {
      await bridgeMutateSessionTasks(sessionId, { kind: 'clear_completed' }, context);
      const updated = state.todos.filter((todo) => todo.status !== 'completed');
      state = {
        ...state,
        todos: updated,
        todosBySession: {
          ...state.todosBySession,
          [sessionId]: updated,
        },
      };
      notify();
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not clear completed tasks: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async clearAllSessionTasks(): Promise<boolean> {
    const sessionId = state.activeSessionId;
    if (!context || !sessionId) return false;
    try {
      await bridgeMutateSessionTasks(sessionId, { kind: 'clear_all' }, context);
      state = {
        ...state,
        todos: [],
        todosBySession: {
          ...state.todosBySession,
          [sessionId]: [],
        },
      };
      notify();
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not clear tasks: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  addArtifact(artifact: Omit<ArtifactItem, 'id' | 'createdAt'>) {
    const newArt: ArtifactItem = {
      ...artifact,
      id: `art-${Date.now().toString(36)}`,
      createdAt: Date.now(),
    };
    state = { ...state, artifacts: [newArt, ...state.artifacts] };
    notify();
  },

  // --- Stage 3: Decision traces, checkpoints, grants, rules & countdowns ----

  handleDecisionTrace(payload: DecisionTraceDto): void {
    const decisionTracesByCallId = {
      ...state.decisionTracesByCallId,
      [payload.call_id]: payload,
    };
    const existingList = state.tracesBySession[payload.session_id] ?? [];
    const nextList = existingList.some((entry) => entry.trace_id === payload.trace_id && entry.call_id === payload.call_id)
      ? existingList.map((entry) =>
          entry.trace_id === payload.trace_id && entry.call_id === payload.call_id ? payload : entry,
        )
      : [...existingList, payload];
    const tracesBySession = {
      ...state.tracesBySession,
      [payload.session_id]: nextList,
    };
    const existingAll = state.allDecisionTraces;
    const allDecisionTraces = existingAll.some(
      (entry) => entry.trace_id === payload.trace_id && entry.call_id === payload.call_id,
    )
      ? existingAll.map((entry) =>
          entry.trace_id === payload.trace_id && entry.call_id === payload.call_id ? payload : entry,
        )
      : [...existingAll, payload];

    const attachTrace = (messages: ChatMessage[]): ChatMessage[] =>
      messages.map((message) => {
        if (!message.toolCalls?.some((call) => call.id === payload.call_id)) return message;
        return {
          ...message,
          turnId: message.turnId ?? payload.turn_id,
          toolCalls: message.toolCalls.map((call) =>
            call.id === payload.call_id
              ? { ...call, decisionTrace: payload, risk: call.risk ?? payload.risk, turnId: call.turnId ?? payload.turn_id }
              : call,
          ),
        };
      });

    const targetTranscript = state.transcripts[payload.session_id];
    state = {
      ...state,
      decisionTracesByCallId,
      tracesBySession,
      allDecisionTraces,
      sessionTraces: payload.session_id === state.activeSessionId ? nextList : state.sessionTraces,
      messages: payload.session_id === state.activeSessionId ? attachTrace(state.messages) : state.messages,
      ...(targetTranscript
        ? { transcripts: { ...state.transcripts, [payload.session_id]: attachTrace(targetTranscript) } }
        : {}),
    };
    notify();
  },

  handleTurnCheckpointUpdated(payload: TurnCheckpointSummaryDto): void {
    const exists = state.turnCheckpoints.some(
      (cp) => cp.session_id === payload.session_id && cp.turn_id === payload.turn_id,
    );
    const turnCheckpoints = exists
      ? state.turnCheckpoints.map((cp) =>
          cp.session_id === payload.session_id && cp.turn_id === payload.turn_id ? payload : cp,
        )
      : [...state.turnCheckpoints, payload];
    const conflicts = payload.conflicts ?? [];
    state = {
      ...state,
      turnCheckpoints,
      ...(conflicts.length > 0
        ? {
            checkpointConflict: {
              sessionId: payload.session_id,
              turnId: payload.turn_id,
              action: payload.undone ? 'reapply' : 'undo',
              conflicts,
            },
          }
        : {}),
    };
    notify();
  },

  handleScopedGrantsChanged(payload: ScopedGrantsChangedDto): void {
    state = {
      ...state,
      scopedGrants: payload.grants,
    };
    notify();
  },

  handleRulesLoaded(payload: RulesLoadedDto): void {
    state = {
      ...state,
      rulesInEffect: payload.sources,
      workspaceTrusted: payload.workspace_trusted,
    };
    notify();
  },

  handleQuestionCountdownUpdated(payload: QuestionCountdownUpdatedDto): void {
    if (payload.timeout.timed_out) {
      pendingApprovalRequests.delete(payload.approval_id);
    }
    const apply = (messages: ChatMessage[]): ChatMessage[] =>
      messages.map((message) => {
        if (!message.toolCalls?.some((call) => call.approvalId === payload.approval_id)) return message;
        return {
          ...message,
          toolCalls: message.toolCalls.map((call) => {
            if (call.approvalId !== payload.approval_id) return call;
            return {
              ...call,
              questionTimeout: payload.timeout,
              requestId: call.requestId ?? payload.request_id,
              turnId: call.turnId ?? payload.turn_id,
              ...(payload.timeout.timed_out
                ? {
                    status: 'completed' as const,
                    decisionSubmitting: false,
                    resultSummary: call.resultSummary ?? 'Unanswered, auto-continued',
                  }
                : {}),
            };
          }),
        };
      });

    const view = sessionViews.get(payload.session_id);
    if (view) {
      sessionViews.set(payload.session_id, { ...view, messages: apply(view.messages) });
    }
    const targetTranscript = state.transcripts[payload.session_id];
    state = {
      ...state,
      messages: payload.session_id === state.activeSessionId ? apply(state.messages) : state.messages,
      ...(targetTranscript
        ? { transcripts: { ...state.transcripts, [payload.session_id]: apply(targetTranscript) } }
        : {}),
      subagents: state.subagents.map((child) =>
        child.messages?.some((msg) => msg.toolCalls?.some((call) => call.approvalId === payload.approval_id))
          ? { ...child, messages: apply(child.messages) }
          : child,
      ),
    };
    notify();
  },

  dismissCheckpointConflict(): void {
    if (!state.checkpointConflict) return;
    state = { ...state, checkpointConflict: null };
    notify();
  },

  async undoTurn(turnId: string): Promise<boolean> {
    if (!context || !state.activeSessionId) return false;
    const sessionId = state.activeSessionId;
    state = { ...state, checkpointBusyTurnId: turnId, checkpointConflict: null };
    notify();
    try {
      await undoAgentTurn(sessionId, turnId, context);
      state = { ...state, checkpointBusyTurnId: null, checkpointConflict: null };
      notify();
      return true;
    } catch (error) {
      const updatedSummary = state.turnCheckpoints.find(
        (cp) => cp.session_id === sessionId && cp.turn_id === turnId,
      );
      const conflicts = updatedSummary?.conflicts ?? [];
      const message = decisionErrorMessage(error);
      state = {
        ...state,
        checkpointBusyTurnId: null,
        checkpointConflict: {
          sessionId,
          turnId,
          action: 'undo',
          conflicts,
          message,
        },
      };
      notify();
      return false;
    }
  },

  async reapplyTurn(turnId: string): Promise<boolean> {
    if (!context || !state.activeSessionId) return false;
    const sessionId = state.activeSessionId;
    state = { ...state, checkpointBusyTurnId: turnId, checkpointConflict: null };
    notify();
    try {
      await reapplyAgentTurn(sessionId, turnId, context);
      state = { ...state, checkpointBusyTurnId: null, checkpointConflict: null };
      notify();
      return true;
    } catch (error) {
      const updatedSummary = state.turnCheckpoints.find(
        (cp) => cp.session_id === sessionId && cp.turn_id === turnId,
      );
      const conflicts = updatedSummary?.conflicts ?? [];
      const message = decisionErrorMessage(error);
      state = {
        ...state,
        checkpointBusyTurnId: null,
        checkpointConflict: {
          sessionId,
          turnId,
          action: 'reapply',
          conflicts,
          message,
        },
      };
      notify();
      return false;
    }
  },

  async revokeScopedGrant(
    actionClass: ActionClassDto,
    targetPattern: string,
    sessionId?: string | null,
  ): Promise<boolean> {
    if (!context) return false;
    try {
      await bridgeRevokeScopedGrant(actionClass, targetPattern, context, sessionId ?? null);
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not revoke scoped grant: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async setQuestionCountdownPaused(approvalId: string, paused: boolean): Promise<boolean> {
    if (!context) return false;
    const card = findApprovalCard(approvalId);
    const requestId = pendingApprovalRequests.get(approvalId) ?? card?.requestId ?? activeRequestId;
    if (!requestId) return false;
    try {
      await bridgeSetQuestionCountdown(requestId, approvalId, paused, context);
      if (card?.questionTimeout) {
        this.handleQuestionCountdownUpdated({
          request_id: requestId,
          session_id: state.activeSessionId,
          turn_id: card.turnId ?? 'turn_live',
          approval_id: approvalId,
          timeout: { ...card.questionTimeout, paused },
        });
      }
      return true;
    } catch (error) {
      updateToolCallCard(approvalId, { decisionError: decisionErrorMessage(error) });
      return false;
    }
  },

  handleSessionModelHandedOff(payload: SessionModelHandedOffDto): void {
    const sessionId = payload.session_id;
    const existingList = state.handoffEventsBySession[sessionId] ?? [];
    const sessionMessages =
      sessionId === state.activeSessionId
        ? state.messages
        : (state.transcripts[sessionId] ?? []);
    const afterMessageId = sessionMessages[sessionMessages.length - 1]?.id ?? null;
    const key = handoffIdentity(payload.handoff);
    const alreadyExists = existingList.some((item) => handoffIdentity(item) === key);
    const entry: SessionModelHandoff = {
      ...payload.handoff,
      afterMessageId,
    };
    const nextList = alreadyExists
      ? existingList.map((item) =>
          handoffIdentity(item) === key
            ? { ...entry, afterMessageId: item.afterMessageId ?? afterMessageId }
            : item,
        )
      : [...existingList, entry];

    const view = sessionViews.get(sessionId);
    if (view) {
      sessionViews.set(sessionId, { ...view, handoffEvents: nextList });
    }
    const nextUsage = payload.context_usage ?? state.contextUsageBySession[sessionId] ?? null;
    state = {
      ...state,
      handoffEventsBySession: { ...state.handoffEventsBySession, [sessionId]: nextList },
      handoffEvents: sessionId === state.activeSessionId ? nextList : state.handoffEvents,
      ...(payload.context_usage
        ? {
            contextUsageBySession: {
              ...state.contextUsageBySession,
              [sessionId]: payload.context_usage,
            },
            contextUsage:
              sessionId === state.activeSessionId ? payload.context_usage : state.contextUsage,
          }
        : {}),
      sessions: state.sessions.map((session) =>
        session.id === sessionId
          ? {
              ...session,
              modelId: payload.handoff.to_model_id,
              handoffEvents: nextList,
              ...(nextUsage ? { contextUsage: nextUsage } : {}),
            }
          : session,
      ),
    };
    notify();
  },

  async compactActiveSession(): Promise<ModelHandoffEventDto | null> {
    const activeModel = resolveModelId(state) ?? state.selectedModel.trim();
    if (!activeModel) {
      toastStore.pushLocal('info', 'Select a model before compacting the thread.');
      return null;
    }
    const hasExistingTurns = state.messages.some(
      (msg) => msg.role === 'user' || msg.role === 'assistant',
    );
    if (!hasExistingTurns) {
      toastStore.pushLocal('info', 'Nothing to compact yet in this session.');
      return null;
    }
    return this.handoffSessionModel(activeModel, true);
  },

  async handoffSessionModel(targetModelId: string, compact = false): Promise<ModelHandoffEventDto | null> {
    const trimmed = targetModelId.trim();
    if (!trimmed) return null;
    const sessionId = state.activeSessionId;
    const previousModel = resolveModelId(state) ?? state.selectedModel.trim();
    const sessionMessages = state.messages;
    const hasExistingTurns = sessionMessages.some(
      (msg) => msg.role === 'user' || msg.role === 'assistant',
    );
    const estimatedTokens = estimateSessionTokens(sessionMessages, state.metrics.totalTokens);
    const beforeCount = sessionId ? (state.handoffEventsBySession[sessionId]?.length ?? 0) : 0;

    await this.setSelectedModel(trimmed);

    if (!sessionId || !hasExistingTurns || (previousModel && previousModel === trimmed && !compact)) {
      return null;
    }

    const ctx = context;
    if (!ctx) return null;

    try {
      const reply = await bridgeHandoffSessionModel(sessionId, trimmed, compact, ctx);
      // If the reply is a BootstrapState snapshot (real Rust dispatch), sync from it cleanly.
      if (reply && typeof reply === 'object' && 'chat' in reply) {
        const snap = reply as BootstrapState;
        const matched = snap.chat.sessions.find((s) => s.session_id === sessionId);
        if (matched?.handoff_events && matched.handoff_events.length > 0) {
          const prevList = state.handoffEventsBySession[sessionId] ?? [];
          const nextList = matched.handoff_events.map((ev, index) => {
            const existing = prevList[index];
            const fallbackAnchor =
              index >= prevList.length ? (sessionMessages[sessionMessages.length - 1]?.id ?? null) : undefined;
            return {
              ...ev,
              afterMessageId: existing?.afterMessageId ?? fallbackAnchor,
            };
          });
          const view = sessionViews.get(sessionId);
          if (view) sessionViews.set(sessionId, { ...view, handoffEvents: nextList });
          state = {
            ...state,
            handoffEventsBySession: { ...state.handoffEventsBySession, [sessionId]: nextList },
            handoffEvents: sessionId === state.activeSessionId ? nextList : state.handoffEvents,
            ...(matched.context_usage
              ? {
                  contextUsageBySession: {
                    ...state.contextUsageBySession,
                    [sessionId]: matched.context_usage,
                  },
                  contextUsage:
                    sessionId === state.activeSessionId
                      ? matched.context_usage
                      : state.contextUsage,
                }
              : {}),
          };
          notify();
          return matched.handoff_events[matched.handoff_events.length - 1] ?? null;
        } else if (matched?.context_usage) {
          state = {
            ...state,
            contextUsageBySession: {
              ...state.contextUsageBySession,
              [sessionId]: matched.context_usage,
            },
            contextUsage:
              sessionId === state.activeSessionId ? matched.context_usage : state.contextUsage,
          };
          notify();
        }
      }
      // If an event didn't already append during await (e.g. unit test mock), record locally.
      const afterCount = state.handoffEventsBySession[sessionId]?.length ?? 0;
      if (afterCount === beforeCount) {
        const fallbackEvent: ModelHandoffEventDto = {
          from_model_id: previousModel || 'unknown',
          to_model_id: trimmed,
          mode: compact ? 'compacted' : 'carried',
          estimated_tokens: estimatedTokens,
          timestamp: Date.now(),
          summary: null,
        };
        this.handleSessionModelHandedOff({ session_id: sessionId, handoff: fallbackEvent });
        return fallbackEvent;
      }
      const latest = state.handoffEventsBySession[sessionId];
      return latest?.[latest.length - 1] ?? null;
    } catch (error) {
      toastStore.pushLocal('error', `Could not hand off model context: ${decisionErrorMessage(error)}`);
      return null;
    }
  },

  async selectProject(path: string): Promise<boolean> {
    const trimmed = path.trim();
    if (!trimmed) return false;
    const ctx = context;
    if (!ctx) {
      toastStore.pushLocal('warning', 'Connect to the core before switching projects.');
      return false;
    }
    try {
      const reply = await bridgeSelectProject(trimmed, ctx);
      if (reply && typeof reply === 'object' && 'workspace' in reply && 'chat' in reply) {
        this.hydrate(reply as BootstrapState);
      } else {
        const name = trimmed.split(/[\\/]/).filter(Boolean).pop() || trimmed;
        state = {
          ...state,
          activeProjectPath: trimmed,
          workspace: state.workspace
            ? { ...state.workspace, root: trimmed, displayName: name }
            : { id: 'selected-project', root: trimmed, displayName: name },
        };
        notify();
      }
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not open project: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async clearActiveProject(): Promise<boolean> {
    const ctx = context;
    if (!ctx) {
      toastStore.pushLocal('warning', 'Connect to the core before switching to scratch mode.');
      return false;
    }
    try {
      const reply = await bridgeClearActiveProject(ctx);
      if (reply && typeof reply === 'object' && 'workspace' in reply && 'chat' in reply) {
        this.hydrate(reply as BootstrapState);
      } else {
        state = {
          ...state,
          activeProjectPath: null,
          workspace: state.workspace
            ? { ...state.workspace, root: null, displayName: 'No workspace open' }
            : { id: 'no-workspace', root: null, displayName: 'No workspace open' },
        };
        notify();
      }
      return true;
    } catch (error) {
      toastStore.pushLocal('error', `Could not switch to No Project mode: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async openProjectFolder(): Promise<boolean> {
    try {
      const picked = await pickFolder();
      if (!picked) return false;
      return await this.selectProject(picked);
    } catch (error) {
      toastStore.pushLocal('error', `Could not open folder picker: ${decisionErrorMessage(error)}`);
      return false;
    }
  },

  async startNewChatInProject(projectPath: string | null): Promise<boolean> {
    const normalize = (p: string | null | undefined) =>
      p ? p.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase() : null;
    const current = normalize(state.activeProjectPath ?? state.workspace?.root ?? null);
    const target = normalize(projectPath);
    if (target !== current) {
      const switched = projectPath
        ? await this.selectProject(projectPath)
        : await this.clearActiveProject();
      if (!switched) return false;
    }
    return await this.requestNewSession();
  },
};
