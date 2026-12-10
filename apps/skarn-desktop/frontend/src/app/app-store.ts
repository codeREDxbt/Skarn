// Skarn — Phase Z2 app store: bootstrap, replay, and the event gate.
//
// Implements ARCHITECTURE §3.4 exactly: bootstrap → subscribe+buffer →
// getEventsAfter(0) replayed through the gate **seeded `lastSequence = null`**
// (never `snapshot_sequence` — seeding with S would drop the boot toast) →
// drain the live buffer → apply live events as they arrive. `stale` events
// are dropped; `gap`/`epoch-mismatch`/`version-mismatch` discard all held
// state and re-run the bootstrap flow. Z1's reload-bootstrap-on-any-event
// behavior is gone.
import {
  focusEditorWindow,
  getApiKeyStatus,
  getBootstrapState,
  getEventsAfter,
  getAgentsSnapshot,
  listenProtocolEvent,
  markFrontendReady,
  openEditorWindow as bridgeOpenEditorWindow,
  setKeepRunningInTray as bridgeSetKeepRunningInTray,
  setStartupMode as bridgeSetStartupMode,
  validateEvent,
  type BootstrapState,
  type BufferSnapshot,
  type CompletionResult,
  type DefinitionResult,
  type EnvelopeContext,
  type EventEnvelope,
  type HoverResult,
  type StartupMode,
} from '../bridge/bridge';
import { layoutStore } from '../features/layout/layout-store';
import { toastStore } from '../features/toasts/toast-store';
import { agentStore } from '../features/agent/agent-store';
import { workflowsStore } from '../features/workflows/workflows-store';
import {
  installWorkflowHandlers,
  toWorkflowStoreEvent,
} from '../features/workflows/workflows-bridge';
import { applyAppearance, watchSystemTheme } from '../features/theme/theme';
import { terminalStore } from '../features/dock/terminal-store';
import { decisionStore } from '../features/decisions/decision-store';
import { getFrontendSurface, isNativeFrontend } from './surface';

export type AppPhase = 'connecting' | 'ready' | 'error';

/** Z4 — the search stream's latest result (the SearchPanel's view model). */
export type SearchResultsState = {
  request_id: string | null;
  query: { query: string; case_sensitive: boolean; whole_word: boolean; use_regex: boolean };
  hits: { path: string; line: number; column: number; preview: string }[];
};

/** Z4 — the Git panel's read-only diff overlay payload. */
export type GitDiffState = { path: string; unified_diff: string };

export type AppState = {
  phase: AppPhase;
  bootstrap: BootstrapState | null;
  error: string | null;
  /** Non-fatal provider/keyring error surfaced in StatusBar & ConnectModal. */
  connectionError: string | null;
  /** Z4: latest SearchResults event; null until the first search. */
  searchResults: SearchResultsState | null;
  /** Z4: latest GitDiffReady event; null when the diff overlay is closed. */
  gitDiff: GitDiffState | null;
  /** Z4b: the latest LSP answers, keyed to the buffer they were asked for. */
  hoverResult: HoverResult | null;
  completionResult: CompletionResult | null;
  definitionResult: DefinitionResult | null;
  /**
   * P2 gap 3: buffer id → path for dirty tabs whose file also changed on disk.
   * In-memory only; `buffer_conflict` adds and `buffer_conflict_cleared`
   * removes (the Rust workspace owns the authoritative marker).
   */
  bufferConflicts: Record<string, string>;
};

type Listener = () => void;
const listeners = new Set<Listener>();

let state: AppState = {
  phase: 'connecting',
  bootstrap: null,
  error: null,
  connectionError: null,
  searchResults: null,
  gitDiff: null,
  hoverResult: null,
  completionResult: null,
  definitionResult: null,
  bufferConflicts: {},
};
let snapshot = state;
let lastSequence: number | null = null;
let generation = 0;
let started = false;
let unlisten: (() => void) | null = null;
let stopSystemTheme: (() => void) | null = null;
const liveBuffer: EventEnvelope[] = [];
let draining = false;
/**
 * True until the `getEventsAfter(0)` replay has finished. The listener only
 * buffers while it is set: applying a live event before the replay would
 * advance the gate ahead of the replayed history, so the replay would be
 * dropped as stale (or applied out of order) and gaps could trigger a
 * rebootstrap loop.
 */
let replaying = false;
/** One boot-trace mark per process; rebootstrap after a gap must not repeat it. */
let readyMarked = false;
let agentsSnapshotSequence: number | null = null;
let liveAgentsRefreshInFlight: Promise<void> | null = null;
const agentEventTypes = new Set([
  'chat_delta', 'chat_completed', 'chat_failed', 'tool_call_started', 'tool_result',
  'approval_needed', 'agent_state_changed', 'agent_turn_done', 'plan_state_changed', 'todos_changed',
  'subagent_activity', 'subagent_completed', 'subagent_cancelled', 'agent_event',
  'agent_queue_changed', 'agent_session_renamed', 'agent_compaction_failed', 'session_model_handed_off',
]);

function markReadyOnce(): void {
  if (readyMarked) return;
  readyMarked = true;
  // Not part of the protocol: a missing marker (tests, older shell) is inert.
  void Promise.resolve()
    .then(markFrontendReady)
    .catch(() => undefined);
}

function notify(): void {
  snapshot = {
    phase: state.phase,
    bootstrap: state.bootstrap,
    error: state.error,
    connectionError: state.connectionError,
    searchResults: state.searchResults,
    gitDiff: state.gitDiff,
    hoverResult: state.hoverResult,
    completionResult: state.completionResult,
    definitionResult: state.definitionResult,
    bufferConflicts: state.bufferConflicts,
  };
  for (const listener of listeners) listener();
}

function hydrateConnectionError(gen?: number): void {
  if (!isNativeFrontend()) return;
  void Promise.resolve()
    .then(() => getApiKeyStatus?.())
    .then((status) => {
      if (gen !== undefined && gen !== generation) return;
      if (!status) return;
      const nextError = status.connected
        ? null
        : status.last_error?.trim()
        ? status.last_error
        : status.source === 'keyring_error'
        ? 'Saved API key could not be read from Windows Credential Manager — click Connect to re-enter it.'
        : null;
      if (state.connectionError !== nextError) {
        state = { ...state, connectionError: nextError };
        notify();
      }
    })
    .catch(() => null);
}

function applyBootstrapAppearance(bootstrap: BootstrapState): void {
  stopSystemTheme?.();
  applyAppearance(bootstrap.settings);
  stopSystemTheme = watchSystemTheme(bootstrap.settings.theme);
}

export function subscribeApp(listener: Listener): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

export function getAppSnapshot(): AppState {
  return snapshot;
}

/**
 * Z4 — the envelope context every command helper needs. Read from the live
 * bootstrap so a workspace switch changes the id every helper sends.
 *
 * `session_id` is always null: Rust dispatch (state.rs) rejects any session
 * on the envelope unless the command is session-scoped (SendChat, StopChat,
 * SendAgent, AgentDecision). Stamping the active chat session here made every
 * editor/search/git/settings command fail with `stale_workspace_or_session`
 * while a turn was streaming.
 */
export function currentEnvelopeContext(): EnvelopeContext | null {
  const bootstrap = snapshot.bootstrap;
  if (!bootstrap) return null;
  return {
    core_instance_id: bootstrap.core_instance_id,
    workspace_id: bootstrap.workspace.id,
    session_id: null,
  };
}

/**
 * The session-scoped envelope context: SendChat/SendAgent/StopChat/
 * AgentDecision are the only commands allowed to carry a `session_id`, and
 * they need the live chat session so stop/decision still target the turn in
 * flight. Everything else must use {@link currentEnvelopeContext}.
 */
export function currentSessionEnvelopeContext(
  sessionId?: string | null,
): EnvelopeContext | null {
  const context = currentEnvelopeContext();
  if (!context) return null;
  return {
    ...context,
    session_id: sessionId ?? (agentStore.getSnapshot().activeSessionId || null),
  };
}

/** Start the bootstrap flow once; StrictMode-safe (module singleton). */
export function startApp(): Promise<void> {
  if (started) return Promise.resolve();
  started = true;
  // Phase 8 wave 2: the Workflows store's Stop / Approve / Deny transports
  // ride the non-session envelope context and need no bootstrap payload, so
  // they are registered once here (StrictMode-safe via `started`).
  installWorkflowHandlers();
  agentStore.installProjectionRefresh(runBootstrapFlow);
  agentStore.startPreferences();
  return runBootstrapFlow();
}

/** The Reconnect button on the error screen. */
export async function retryBootstrap(): Promise<void> {
  await runBootstrapFlow();
}

/** Open or focus the Code Editor peer window on demand. */
export async function openEditorWindow(target: {
  projectPath?: string | null;
  filePath?: string | null;
} = {}): Promise<void> {
  const ctx = currentEnvelopeContext();
  if (!ctx) {
    await focusEditorWindow();
    return;
  }
  const projectPath =
    target.projectPath !== undefined
      ? target.projectPath
      : (state.bootstrap?.active_project_path ?? state.bootstrap?.workspace.root ?? null);
  await bridgeOpenEditorWindow(
    {
      projectPath,
      filePath: target.filePath ?? null,
    },
    ctx,
  );
  if (state.bootstrap && state.bootstrap.last_active_surface !== 'editor') {
    state = {
      ...state,
      bootstrap: { ...state.bootstrap, last_active_surface: 'editor' },
    };
    notify();
  }
}

/** Persist the preferred boot startup surface (`agents_standalone` | `editor_split` | `restore_last`). */
export async function setStartupMode(mode: StartupMode): Promise<void> {
  const ctx = currentEnvelopeContext();
  if (!ctx) {
    throw new Error('Core connection is not ready.');
  }
  await bridgeSetStartupMode(mode, ctx);
  if (state.bootstrap && state.bootstrap.startup_mode !== mode) {
    state = {
      ...state,
      bootstrap: { ...state.bootstrap, startup_mode: mode },
    };
    notify();
  }
}

/** Persist whether closing the last window keeps Skarn alive in the system tray. */
export async function setKeepRunningInTray(enabled: boolean): Promise<void> {
  const ctx = currentEnvelopeContext();
  if (!ctx) {
    throw new Error('Core connection is not ready.');
  }
  await bridgeSetKeepRunningInTray(enabled, ctx);
  if (state.bootstrap && state.bootstrap.keep_running_in_tray !== enabled) {
    state = {
      ...state,
      bootstrap: { ...state.bootstrap, keep_running_in_tray: enabled },
    };
    notify();
  }
}

/** Refresh the bootstrap snapshot (e.g. after API key connect/disconnect). */
export async function refreshBootstrap(): Promise<BootstrapState | null> {
  if (isNativeFrontend()) {
    await runBootstrapFlow({ preserveReadyUi: true });
    return state.bootstrap;
  }
  try {
    const bootstrap = await getBootstrapState();
    state = { ...state, bootstrap, phase: 'ready' };
    applyBootstrapAppearance(bootstrap);
    layoutStore.hydrate(bootstrap);
    agentStore.hydrate(bootstrap);
    workflowsStore.hydratePersisted(bootstrap.workflows ?? []);
    decisionStore.hydrate(bootstrap);
    notify();
    return bootstrap;
  } catch (err) {
    console.error('refreshBootstrap failed:', err);
    return null;
  }
}

async function refreshLiveAgentsSnapshot(gen: number): Promise<void> {
  if (!isNativeFrontend() || gen !== generation) return;
  if (liveAgentsRefreshInFlight) return liveAgentsRefreshInFlight;
  liveAgentsRefreshInFlight = (async () => {
    try {
      const agents = await getAgentsSnapshot();
      if (gen !== generation) return;
      const bootstrap = state.bootstrap;
      if (!bootstrap) return;
      if (
        agents.core_instance_id === bootstrap.core_instance_id &&
        agents.workspace_id === bootstrap.workspace.id
      ) {
        agentStore.hydrateAgents(agents);
        agentsSnapshotSequence = agents.snapshot_sequence;
        notify();
      }
    } finally {
      liveAgentsRefreshInFlight = null;
    }
  })();
  return liveAgentsRefreshInFlight;
}

async function runBootstrapFlow(options: { preserveReadyUi?: boolean } = {}): Promise<void> {
  const gen = ++generation;
  const preserveReadyUi = Boolean(
    options.preserveReadyUi && state.phase === 'ready' && state.bootstrap !== null,
  );
  // Reset the held state *and* the gate before subscribing (§3.4): the gate
  // is seeded null so the boot toast still replays. When refreshing a live
  // ready shell (e.g. model catalog or session bootstrap update), keep the
  // existing shell mounted instead of flashing the Connecting screen.
  if (!preserveReadyUi) {
    state = emptyState();
  }
  lastSequence = null;
  agentsSnapshotSequence = null;
  replaying = true;
  liveBuffer.length = 0;
  notify();
  try {
    // 1. Bootstrap → record the envelope context. snapshot_sequence is
    //    diagnostics only — never the gate's seed (§3.4).
    const bootstrap = await getBootstrapState();
    if (gen !== generation) return;
    state = { ...state, phase: 'ready', bootstrap, error: null };
    applyBootstrapAppearance(bootstrap);
    layoutStore.hydrate(bootstrap);
    decisionStore.hydrate(bootstrap);
    // Publish bootstrap before rebuilding large agent projections. Native
    // WebView must paint its workspace before session history hydration runs.
    notify();
    hydrateConnectionError(gen);
    if (typeof process === 'undefined' || process.env.NODE_ENV !== 'test') {
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
    }
    agentStore.hydrate(bootstrap);
    if (isNativeFrontend()) {
      const agents = await getAgentsSnapshot();
      if (gen !== generation) return;
      if (agents.core_instance_id !== bootstrap.core_instance_id || agents.workspace_id !== bootstrap.workspace.id) {
        // A workspace can change while auxiliary window is booting. Do not
        // recurse forever and leave window on Connecting; bootstrap remains a
        // valid renderable fallback until next authoritative refresh.
        agentsSnapshotSequence = null;
      } else {
        // Snapshot projection can contain full timelines and child ledgers.
        // Yield once so native WebView paints workspace before heavy hydration.
        const hydrateSnapshot = () => {
          if (gen !== generation) return;
          agentStore.hydrateAgents(agents);
          agentsSnapshotSequence = agents.snapshot_sequence;
          notify();
        };
        if (typeof process !== 'undefined' && process.env.NODE_ENV === 'test') {
          hydrateSnapshot();
        } else {
          setTimeout(hydrateSnapshot, 0);
        }
      }
    }
    workflowsStore.hydratePersisted(bootstrap.workflows ?? []);
    notify();

    // 2. Subscribe, buffering events until the replay has run.
    unlisten?.();
    unlisten = null;
    const stop = await listenProtocolEvent((event) => {
      if (gen !== generation) return;
      liveBuffer.push(event);
      // During the replay the listener must only buffer; draining here would
      // advance lastSequence past the replay and reorder it.
      if (!replaying) drainLive(gen);
    });
    if (gen !== generation) {
      stop();
      return;
    }
    unlisten = stop;

    // 3. Replay everything that preceded the subscription, through the same
    //    gate, in sequence order, with the gate seeded null.
    const replay = await getEventsAfter(0);
    if (gen !== generation) return;
    for (const event of replay) {
      if (gen !== generation) return;
      applyEvent(event, gen);
    }
    if (gen !== generation) return;

    // Seed the gate from the replay result, but never move it backwards if
    // it was already advanced further (e.g. a rebootstrap mid-replay).
    if (replay.length > 0) {
      const replayedThrough = replay[replay.length - 1]!.sequence;
      lastSequence =
        lastSequence === null ? replayedThrough : Math.max(lastSequence, replayedThrough);
    }

    // 4. Drain the buffered live events through the same gate; afterwards
    //    they apply as they arrive.
    replaying = false;
    drainLive(gen);
    if (gen === generation) markReadyOnce();
  } catch (cause) {
    if (gen !== generation) return;
    replaying = false;
    state = {
      ...state,
      phase: 'error',
      bootstrap: null,
      error: cause instanceof Error ? cause.message : String(cause),
    };
    notify();
  }
}

function drainLive(gen: number): void {
  if (draining) return;
  draining = true;
  try {
    while (liveBuffer.length > 0) {
      if (gen !== generation) return;
      const event = liveBuffer.shift()!;
      applyEvent(event, gen);
    }
  } finally {
    draining = false;
  }
}

function applyEvent(event: EventEnvelope, gen: number): void {
  const bootstrap = state.bootstrap;
  if (!bootstrap) return;
  const result = validateEvent(event, bootstrap, lastSequence);
  if (result === 'stale') return; // duplicate from the replay/live overlap
  if (result === 'applied') {
    lastSequence = event.sequence;
    reduceEvent(event);
    return;
  }
  // gap | epoch-mismatch | version-mismatch: discard all held state and
  // re-run the bootstrap flow (§3.4).
  discardHeldState();
  void runBootstrapFlow();
}

function reduceEvent(event: EventEnvelope): void {
  const payload = event.payload;
  // Keep replay's original gate and boot toast, but do not replay agent state already in the snapshot.
  if (agentsSnapshotSequence !== null && event.sequence <= agentsSnapshotSequence && agentEventTypes.has(payload.type)) return;
  if (isNativeFrontend() && (payload.type === 'chat_delta' || payload.type === 'agent_state_changed') &&
      agentStore.needsRequestHydration(payload.payload)) {
    // Another webview or the backend queue started this request. Hydrate the
    // live agents snapshot in place without tearing down the ready UI.
    void refreshLiveAgentsSnapshot(generation);
    return;
  }
  if (['chat_delta', 'chat_completed', 'chat_failed', 'tool_call_started', 'tool_result',
  'approval_needed', 'agent_state_changed', 'agent_turn_done', 'plan_state_changed', 'todos_changed'].includes(payload.type) &&
    'payload' in payload && 'session_id' in payload.payload &&
    agentStore.routeSessionEvent(payload.payload, () => reduceEvent(event))) return;
  switch (payload.type) {
    case 'bootstrap_state': {
      if (isNativeFrontend()) {
        // An earlier bootstrap cannot overwrite projections from a later agents snapshot.
        if (agentsSnapshotSequence !== null && event.sequence <= agentsSnapshotSequence) return;
        void runBootstrapFlow({ preserveReadyUi: true });
        return;
      }
      // Z4 — a workspace opened: the id, buffers and tree all move at once.
      // A new workspace id invalidates every in-memory conflict marker; a
      // same-workspace rebootstrap keeps its still-live banners.
      const previousWorkspaceId = state.bootstrap?.workspace.id;
      const nextWorkspaceId = payload.payload.workspace.id;
      if (
        state.bootstrap &&
        payload.payload.core_instance_id === state.bootstrap.core_instance_id &&
        payload.payload.snapshot_sequence < state.bootstrap.snapshot_sequence
      ) {
        return;
      }
      state = {
        ...state,
        bootstrap: payload.payload,
        phase: 'ready',
        bufferConflicts:
          previousWorkspaceId === nextWorkspaceId ? state.bufferConflicts : {},
      };
      applyBootstrapAppearance(payload.payload);
      layoutStore.hydrate(payload.payload);
      agentStore.hydrate(payload.payload);
      decisionStore.hydrate(payload.payload);
      if (previousWorkspaceId !== nextWorkspaceId) terminalStore.reset();
      notify();
      return;
    }
    case 'workspace_layout_changed':
      layoutStore.applyLayoutEvent(payload.payload);
      return;
    case 'toast':
      if (getFrontendSurface().kind === 'main') toastStore.pushProtocol(event.sequence, payload.payload);
      return;
    case 'error':
      if (getFrontendSurface().kind === 'main') toastStore.pushProtocolError(event.sequence, payload.payload);
      return;
    case 'chat_delta':
      agentStore.handleChatDelta(payload.payload);
      return;
    case 'chat_completed':
      agentStore.handleChatCompleted(payload.payload);
      return;
    case 'chat_failed':
      agentStore.handleChatFailed(payload.payload);
      return;
    case 'tool_call_started':
      agentStore.handleToolCallStarted(payload.payload);
      return;
    case 'tool_result':
      agentStore.handleToolResult(payload.payload);
      return;
    case 'approval_needed':
      agentStore.handleApprovalNeeded(payload.payload);
      return;
    case 'agent_state_changed':
      agentStore.handleAgentStateChanged(payload.payload);
      return;
    case 'agent_turn_done':
      agentStore.handleAgentTurnDone(payload.payload);
      return;
case 'plan_state_changed':
      agentStore.handlePlanStateChanged(payload.payload);
      return;
    case 'todos_changed':
      agentStore.handleTodosChanged(payload.payload);
      return;
    case 'agent_compaction_failed': {
      if (getFrontendSurface().kind !== 'main') return;
      const failure = payload.payload;
      const partial = failure.partial_summary
        ? ` A partial summary (${failure.partial_summary.length} chars) was kept.`
        : '';
      toastStore.pushProtocol(event.sequence, {
        severity: 'error',
        message: `Context compaction failed: ${failure.message}.${partial}`,
      });
      return;
    }
    case 'subagent_activity':
      // Child activity writes only its own child ledger; it is safe even when
      // another parent session is selected.
      agentStore.handleSubagentActivity(payload.payload);
      return;
    case 'subagent_completed': {
      // Phase 9e: the toast/badge is emitted only for the first accepted
      // delivery of this child id. A failed child is a warning, never a
      // success; a cancelled child never reaches this arm at all.
      const completion = payload.payload;
      if (!agentStore.handleSubagentCompleted(completion)) return;
      if (getFrontendSurface().kind !== 'main') return;
      toastStore.pushSubagentCompletion(event.sequence, {
        childId: completion.child_id,
        sessionId: completion.parent_session_id,
        ok: completion.ok,
        message: completion.ok
          ? `Subagent finished: ${completion.final_message || completion.child_id}`
          : `Subagent failed: ${completion.error ?? completion.child_id}`,
      });
      return;
    }
    case 'subagent_cancelled':
      // Cancellation is terminal but not success: preserve the streamed
      // transcript, close its parked approvals, and ignore a later completion.
      agentStore.handleSubagentCancelled(payload.payload);
      return;
    case 'agent_event':
      agentStore.handleAgentEvent(payload.payload);
      return;
    case 'agent_queue_changed':
      agentStore.handleQueueChanged(payload.payload);
      return;
    case 'agent_session_renamed':
      agentStore.handleSessionRenamed(payload.payload);
      return;
    case 'session_model_handed_off':
      agentStore.handleSessionModelHandedOff(payload.payload);
      return;
    case 'skarn_status_changed':
      if (state.bootstrap) {
        state = {
          ...state,
          bootstrap: {
            ...state.bootstrap,
            connection: payload.payload.status,
            active_model_id: payload.payload.active_model_id ?? state.bootstrap.active_model_id,
          },
          connectionError:
            payload.payload.status === 'connected' ? null : (payload.payload.error ?? null),
        };
        if (payload.payload.active_model_id && !isNativeFrontend()) {
          agentStore.syncBackendActiveModel(payload.payload.active_model_id);
        }
        notify();
      }
      return;
    case 'models_changed':
      if (state.bootstrap) {
        state.bootstrap = {
          ...state.bootstrap,
          models: payload.payload.models,
          discovered_models:
            payload.payload.discovered_models ?? state.bootstrap.discovered_models,
          active_model_id: payload.payload.active_model_id ?? state.bootstrap.active_model_id,
        };
        agentStore.setAvailableModels(
          payload.payload.models,
          payload.payload.active_model_id,
        );
        notify();
      }
      return;
    case 'buffer_snapshot':
      upsertBuffer(payload.payload);
      return;
    case 'buffer_conflict': {
      state = {
        ...state,
        bufferConflicts: {
          ...state.bufferConflicts,
          [payload.payload.buffer_id]: payload.payload.path,
        },
      };
      notify();
      return;
    }
    case 'buffer_conflict_cleared': {
      const next = { ...state.bufferConflicts };
      delete next[payload.payload.buffer_id];
      state = { ...state, bufferConflicts: next };
      notify();
      return;
    }
    case 'buffer_changed': {
      if (!state.bootstrap) return;
      const changed = payload.payload;
      state.bootstrap = {
        ...state.bootstrap,
        buffers: state.bootstrap.buffers.map((buffer) =>
          buffer.buffer_id === changed.buffer_id
            ? { ...buffer, version: changed.version, dirty: true }
            : buffer,
        ),
        active_buffer_id: state.bootstrap.active_buffer_id ?? changed.buffer_id,
      };
      notify();
      return;
    }
    case 'file_tree_changed':
      if (state.bootstrap) {
        state.bootstrap = { ...state.bootstrap, file_tree: payload.payload };
        notify();
      }
      return;
    case 'diagnostics_changed':
      if (state.bootstrap) {
        state.bootstrap = { ...state.bootstrap, diagnostics: payload.payload };
        notify();
      }
      return;
    case 'lsp_server_state_changed':
      if (state.bootstrap) {
        const next = payload.payload;
        const servers = state.bootstrap.lsp_servers ?? [];
        const index = servers.findIndex((server) => server.language === next.language);
        state.bootstrap = {
          ...state.bootstrap,
          lsp_servers:
            index >= 0
              ? servers.map((server, at) => (at === index ? next : server))
              : [...servers, next],
        };
        notify();
      }
      return;
    case 'git_status_changed':
      if (state.bootstrap) {
        state.bootstrap = { ...state.bootstrap, git: payload.payload };
        notify();
      }
      return;
    case 'search_results':
      state = { ...state, searchResults: payload.payload };
      notify();
      return;
    case 'git_diff_ready':
      state = { ...state, gitDiff: payload.payload };
      notify();
      return;
    case 'hover_result':
      state = { ...state, hoverResult: payload.payload };
      notify();
      return;
    case 'completion_result':
      state = { ...state, completionResult: payload.payload };
      notify();
      return;
    case 'definition_result':
      state = { ...state, definitionResult: payload.payload };
      notify();
      return;
    case 'terminal_created':
      terminalStore.handleCreated(payload.payload);
      return;
    case 'terminal_output':
      terminalStore.handleOutput(payload.payload);
      return;
    case 'terminal_exited':
      terminalStore.handleExited(payload.payload);
      return;
    case 'decision_trace':
      agentStore.handleDecisionTrace(payload.payload);
      return;
    case 'turn_checkpoint_updated':
      agentStore.handleTurnCheckpointUpdated(payload.payload);
      if (state.bootstrap) {
        const existing = state.bootstrap.turn_checkpoints ?? [];
        const updated = payload.payload;
        const idx = existing.findIndex(
          (cp) => cp.session_id === updated.session_id && cp.turn_id === updated.turn_id,
        );
        state.bootstrap = {
          ...state.bootstrap,
          turn_checkpoints:
            idx >= 0
              ? existing.map((cp, at) => (at === idx ? updated : cp))
              : [...existing, updated],
        };
        notify();
      }
      return;
    case 'scoped_grants_changed':
      agentStore.handleScopedGrantsChanged(payload.payload);
      if (state.bootstrap) {
        state.bootstrap = {
          ...state.bootstrap,
          scoped_grants: payload.payload.grants,
        };
        notify();
      }
      return;
    case 'rules_loaded':
      agentStore.handleRulesLoaded(payload.payload);
      if (state.bootstrap) {
        state.bootstrap = {
          ...state.bootstrap,
          rules_in_effect: payload.payload.sources,
          settings: {
            ...state.bootstrap.settings,
            workspace_trusted: payload.payload.workspace_trusted,
          },
        };
        notify();
      }
      return;
    case 'question_countdown_updated':
      agentStore.handleQuestionCountdownUpdated(payload.payload);
      return;
    case 'decision_provider_status_changed': {
      const status = payload.payload;
      decisionStore.applyProviderStatus(status);
      if (state.bootstrap) {
        state = {
          ...state,
          bootstrap: {
            ...state.bootstrap,
            settings: {
              ...state.bootstrap.settings,
              jev_key_configured: status.jev_key_configured,
              gemini_key_configured: status.gemini_key_configured,
              custom_decision_key_configured: status.custom_decision_key_configured,
              effective_local_only: status.effective_local_only,
              decision_providers: status,
            },
          },
        };
        notify();
      }
      return;
    }
    case 'laya_status_changed': {
      const laya = payload.payload;
      decisionStore.applyLayaStatus(laya);
      if (state.bootstrap?.settings.decision_providers) {
        state = {
          ...state,
          bootstrap: {
            ...state.bootstrap,
            settings: {
              ...state.bootstrap.settings,
              decision_providers: {
                ...state.bootstrap.settings.decision_providers,
                laya,
              },
            },
          },
        };
        notify();
      }
      return;
    }
    case 'decision_telemetry_loaded':
      decisionStore.applyTelemetry(payload.payload);
      return;
    case 'decision_eval_completed':
      decisionStore.applyEvalReport(payload.payload);
      return;
    default: {
      // Phase 8 workflow progress: one pure mapper decides which protocol
      // events the Workflows panel consumes. Everything else stays explicitly
      // ignored (ARCHITECTURE §2.5).
      const workflowEvent = toWorkflowStoreEvent(payload);
      if (workflowEvent) workflowsStore.applyEvent(workflowEvent);
      return;
    }
  }
}

/** The pristine connecting state (also the discard/reset shape). */
function emptyState(): AppState {
  return {
    phase: 'connecting',
    bootstrap: null,
    error: null,
    connectionError: null,
    searchResults: null,
    gitDiff: null,
    hoverResult: null,
    completionResult: null,
    definitionResult: null,
    bufferConflicts: {},
  };
}

/** Z4 — thread a BufferSnapshot into the bootstrap buffer list (upsert). */
function upsertBuffer(nextBuffer: BufferSnapshot): void {
  if (!state.bootstrap) return;
  const buffers = state.bootstrap.buffers;
  const existing = buffers.findIndex((buffer) => buffer.buffer_id === nextBuffer.buffer_id);
  state.bootstrap = {
    ...state.bootstrap,
    buffers:
      existing >= 0
        ? buffers.map((buffer, index) => (index === existing ? nextBuffer : buffer))
        : [...buffers, nextBuffer],
    active_buffer_id: state.bootstrap.active_buffer_id ?? nextBuffer.buffer_id,
  };
  notify();
}

function discardHeldState(): void {
  generation += 1; // invalidate any in-flight flow
  liveBuffer.length = 0;
  lastSequence = null;
  unlisten?.();
  unlisten = null;
  stopSystemTheme?.();
  stopSystemTheme = null;
  toastStore.clearAll();
  layoutStore.reset();
  agentStore.reset();
  workflowsStore.reset();
  terminalStore.reset();
  decisionStore.reset();
  state = emptyState();
  notify();
}
