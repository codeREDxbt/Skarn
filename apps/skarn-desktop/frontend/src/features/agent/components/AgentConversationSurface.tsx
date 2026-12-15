// Skarn — Phase 9a Agent Workbench (ROADMAP §"Phase 9", task 9a).
// The dedicated agent surface: backend session tabs, transcript reuse
// (AgentExecutionFeed's cards/thinking states), a live todo spine, structured
// question / plan review cards inside ToolCard, the composer's Ask / Agent /
// Plan row, and an explicit way back to the editor or split view.
//
// Every session and todo shown here comes from Rust (`bootstrap.chat`) or a
// real protocol event. New/select go through the real NewSession /
// SwitchSession commands; a rejected command shows its message and creates
// nothing locally.
import React, { useEffect, useState, useSyncExternalStore } from 'react';
import {
  AgentsWindowGlyph,
  HistoryGlyph,
  Plus,
} from '../../../components/icons';
import { StudioCallout } from '../../../components/StudioCallout';
import { agentStore, getComposerGate } from '../agent-store';
import { agentsWorkspaceStore } from '../../agents-workspace/agents-workspace-store';
import { TranscriptDensityDropdown } from '../../agents-workspace/TranscriptDensityDropdown';
import { AgentSessionContextMenu } from './AgentSessionContextMenu';
import { AgentExecutionFeed } from './AgentExecutionFeed';
import { AgentPlanSpine } from './AgentPlanSpine';
import { AgentTaskList } from './AgentTaskList';
import { AgentThreadDrawer } from './AgentThreadDrawer';
import { AgentComposer } from './AgentComposer';
import { SubagentResults } from './SubagentResults';
import { SubagentSessionView } from './SubagentSessionView';
import { BrandMark } from '../../onboarding/BrandFx';
import '../../../styles/onboarding.css';
import './agent-welcome.css';
import { activeEditorContext, editorStore } from '../../editor/editor-store';
import { openAgentsWindow, type BootstrapState } from '../../../bridge/bridge';

const SUGGESTIONS = [
  'Explain this file',
  'Find a bug in the selection',
  'Summarize the workspace',
];

export type AgentConversationSurfaceProps = {
  bootstrap?: BootstrapState;
  presentation?: 'sidebar' | 'agents';
  /** Leave the dedicated agent view for the editor or split shell. */
  onExit?: (mode: 'editor' | 'split') => void;
};

/** Shared composition; sidebar chrome remains exclusive to the main window. */
export function AgentConversationSurface({ bootstrap, onExit: _onExit, presentation = 'sidebar' }: AgentConversationSurfaceProps = {}) {
  const state = useSyncExternalStore(
    agentStore.subscribe,
    agentStore.getSnapshot
  );
  const editor = useSyncExternalStore(
    editorStore.subscribe,
    editorStore.getSnapshot
  );
  const workspaceUi = useSyncExternalStore(
    agentsWorkspaceStore.subscribe,
    agentsWorkspaceStore.getSnapshot,
  );

  const [activeTab, setActiveTab] = useState<'feed' | 'plan'>('feed');
  const [tracePopoverOpen, setTracePopoverOpen] = useState(false);
  const [historyDrawerOpen, setHistoryDrawerOpen] = useState(false);
  const [windowError, setWindowError] = useState<string | null>(null);
  const [sessionMenu, setSessionMenu] = useState<{ sessionId: string; x: number; y: number } | null>(null);

  useEffect(() => {
    if (presentation !== 'sidebar') return;
    const handleToggleHistory = () => setHistoryDrawerOpen((open) => !open);
    window.addEventListener('skarn:toggle-agent-thread-history', handleToggleHistory);
    return () => window.removeEventListener('skarn:toggle-agent-thread-history', handleToggleHistory);
  }, [presentation]);

  const activeSession =
    state.sessions.find((session) => session.id === state.activeSessionId) ?? null;
  const menuSession = state.sessions.find((session) => session.id === sessionMenu?.sessionId);

  const hasMessages = state.messages.length > 0;
  // Only a backend-reported workspace with a real root earns a name line.
  const workspaceName =
    state.workspace?.root &&
    state.workspace.displayName &&
    state.workspace.displayName !== 'No workspace open'
      ? state.workspace.displayName
      : null;
  const gate = getComposerGate(state);
  const completedTodos = state.todos.filter((t) => t.status === 'completed').length;
  const totalTodos = state.todos.length;
  const traceCount = state.sessionTraces.length;
  const headerThreadTitle = activeSession ? activeSession.title : 'New thread';
  const activeChild = state.activeSubagentId
    ? state.subagents.find((subagent) =>
        subagent.id === state.activeSubagentId && subagent.parentSessionId === state.activeSessionId,
      )
    : undefined;

  useEffect(() => {
    if (state.revealedSubagentId) setActiveTab('feed');
  }, [state.revealedSubagentId]);

  const suggestions = SUGGESTIONS.filter((suggestion) => {
    if (presentation === 'agents') return suggestion === 'Summarize the workspace';
    if (suggestion === 'Explain this file') return editor.activeBuffer !== null;
    if (suggestion === 'Find a bug in the selection') return editor.activeSelection !== null;
    return true;
  });

  return (
    <div
      className={`agent-dock agent-workbench-root${presentation === 'agents' ? ' agents-conversation-surface' : ''}`}
      data-presentation={presentation}
      data-conversation-state={hasMessages ? 'active' : 'welcome'}
      role="region"
      aria-label="Agent workbench"
      onKeyDown={(event) => {
        if (
          presentation === 'sidebar' &&
          event.ctrlKey &&
          !event.altKey &&
          !event.shiftKey &&
          !event.metaKey &&
          event.key.toLowerCase() === 'o'
        ) {
          event.preventDefault();
          event.stopPropagation();
          agentsWorkspaceStore.cycleTranscriptDensity();
        }
      }}
    >
      {/* 1. Compact single-row dock header */}
      {presentation === 'sidebar' && <>
      <header className="agent-header agent-workbench-header">
        <div className="header-left-group agent-header-identity" role="group" aria-label="Thread controls">
          <button
            type="button"
            className={`agent-history-btn${historyDrawerOpen ? ' is-active' : ''}`}
            onClick={() => setHistoryDrawerOpen((open) => !open)}
            aria-label="Thread history"
            aria-expanded={historyDrawerOpen}
            aria-controls={historyDrawerOpen ? 'agent-thread-drawer' : undefined}
            title="Thread history (Ctrl+Shift+H)"
          >
            <HistoryGlyph size={13} aria-hidden="true" />
          </button>

          <span
            className="agent-header-thread-title"
            role="status"
            onContextMenu={(event) => {
              if (!activeSession) return;
              event.preventDefault();
              setSessionMenu({ sessionId: activeSession.id, x: event.clientX, y: event.clientY });
            }}
            title={headerThreadTitle}
          >
            {headerThreadTitle}
          </span>

          <button
            type="button"
            className="agent-header-new-btn"
            onClick={() => void agentStore.requestNewSession()}
            disabled={state.sessionBusy}
            aria-busy={state.sessionBusy}
            aria-label="New thread"
            title="New thread"
          >
            <Plus size={12} aria-hidden="true" />
          </button>
        </div>

        <div className="header-right-group agent-header-view" role="group" aria-label="View">
          <div className="agent-view-segmented" role="group" aria-label="Agent surface view">
            <button
              type="button"
              className={`agent-view-tab ${activeTab === 'feed' ? 'is-active' : ''}`}
              onClick={() => setActiveTab('feed')}
              aria-pressed={activeTab === 'feed'}
              disabled={Boolean(activeChild)}
              title={activeChild ? 'Back to parent to leave the child session' : 'Conversation feed'}
            >
              Chat
            </button>
            <button
              type="button"
              className={`agent-view-tab ${activeTab === 'plan' ? 'is-active' : ''}`}
              onClick={() => setActiveTab('plan')}
              aria-pressed={activeTab === 'plan'}
              aria-label={totalTodos > 0 ? `Plan (${completedTodos}/${totalTodos})` : 'Plan'}
              disabled={Boolean(activeChild)}
              title={activeChild ? 'Back to parent to leave the child session' : 'Execution plan'}
            >
              <span>Plan</span>
              {totalTodos > 0 && (
                <span className="agent-view-tab-count tabular-nums">
                  {completedTodos}/{totalTodos}
                </span>
              )}
            </button>
            <button
              type="button"
              className={`agent-view-tab ${tracePopoverOpen ? 'is-active' : ''}`}
              onClick={() => setTracePopoverOpen((open) => !open)}
              aria-expanded={tracePopoverOpen}
              aria-controls={tracePopoverOpen ? 'session-trace-popover' : undefined}
              aria-label={traceCount > 0 ? `Trace (${traceCount})` : 'Trace'}
              title="Inspect session decision traces"
            >
              <span>Trace</span>
              {traceCount > 0 && (
                <span className="agent-view-tab-count tabular-nums">{traceCount}</span>
              )}
            </button>
          </div>

          <TranscriptDensityDropdown
            density={workspaceUi.transcriptDensity}
            onSelect={(next) => agentsWorkspaceStore.setTranscriptDensity(next)}
            align="right"
          />

          <button
            type="button"
            className="agent-exit-btn studio-icon-btn"
            aria-label="Open Agents window"
            title="Open this conversation in the Agents window"
            onClick={() => {
              setWindowError(null);
              void Promise.resolve(openAgentsWindow({
                sessionId: state.activeSessionId ?? undefined,
                childId: state.activeSubagentId ?? undefined,
                workspaceId: state.workspace?.id,
              })).catch((error: unknown) =>
                setWindowError(error instanceof Error ? error.message : String(error)),
              );
            }}
          >
            <AgentsWindowGlyph size={13} aria-hidden="true" />
          </button>
        </div>
      </header>
      {(windowError || state.sessionError) && (
        <StudioCallout
          tone="danger"
          compact
          role="alert"
          className="agent-session-callout"
          headline={windowError || state.sessionError}
        />
      )}

      {tracePopoverOpen && (
        <div
          id="session-trace-popover"
          className="session-trace-popover"
          role="dialog"
          aria-label="Session decision traces"
        >
          <div className="session-trace-popover-header">
            <span className="session-trace-popover-title">
              Session Decision Traces ({state.sessionTraces.length})
            </span>
            <button
              type="button"
              className="session-trace-close"
              onClick={() => setTracePopoverOpen(false)}
              aria-label="Close trace inspector"
            >
              Close
            </button>
          </div>
          {state.sessionTraces.length === 0 ? (
            <p className="session-trace-empty">No decision traces recorded in this session yet.</p>
          ) : (
            <ul className="session-trace-list">
              {state.sessionTraces.map((trace) => (
                <li key={`${trace.trace_id}:${trace.call_id}`} className="session-trace-item">
                  <div className="session-trace-item-head">
                    <span className="session-trace-action">{trace.action_id}</span>
                    <span className={`tool-risk-badge risk-${trace.risk}`}>{trace.risk}</span>
                    <span className="decision-trace-pill">{trace.selected_tier}</span>
                    <span className={`decision-trace-pill phase-${trace.phase}`}>{trace.phase}</span>
                  </div>
                  <div className="session-trace-item-meta">
                    <span>{trace.fsm_path.join(' → ')}</span>
                    <span> · {trace.reason_code}</span>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
      </>}
      {/* Phase 9e: running and finished children under the selected parent.
          Opening one swaps the body below for its read-only transcript. */}
      <SubagentResults
        sessionId={state.activeSessionId}
        subagents={state.subagents}
        revealedChildId={state.revealedSubagentId}
        onRead={agentStore.markSubagentRead}
        onClearReveal={agentStore.clearSubagentReveal}
        onOpenSession={(childId) => {
          if (agentStore.openSubagentSession(childId)) setActiveTab('feed');
        }}
      />

      {/* 3. Workbench body */}
      <div
        className={`agent-workbench-body${activeChild ? ' has-subagent-session' : ''}`}
        id={presentation === 'sidebar' ? 'agent-session-panel' : 'agents-session-panel'}
        role={presentation === 'sidebar' ? 'tabpanel' : undefined}
        aria-label={presentation === 'sidebar' ? headerThreadTitle : undefined}
      >
        <div className="agent-parent-layer" aria-hidden={activeChild ? true : undefined}>
          <div className="agent-feed-column">
            {activeTab === 'feed' ? (
              <div className="agent-chat-content">
                {hasMessages ? (
                  <AgentExecutionFeed
                    scrollKey={`${state.workspace?.id ?? ''}:${state.activeSessionId ?? ''}:${presentation}`}
                    surface={presentation === 'agents' ? 'agents' : 'main'}
                    density={workspaceUi.transcriptDensity}
                    messages={state.messages}
                    inFlight={state.inFlight}
                    thinkingState={state.thinkingState}
                    metrics={state.metrics}
                    promptQueue={state.promptQueue}
                  />
                ) : (
                    <div className="agent-body">
                      <div className="agent-welcome">
                        <div className="agent-welcome-brand" aria-hidden="true">
                          <BrandMark className="agent-welcome-brand-mark" />
                        </div>
                        <h2 className="agent-welcome-heading">What are we building today?</h2>
                        <p className="agent-welcome-sub">Ask about the code, or describe a change.</p>
                        {workspaceName ? (
                          <p className="agent-welcome-workspace" title={workspaceName}>
                            {workspaceName}
                          </p>
                        ) : (
                          <button
                            type="button"
                            className="agent-welcome-project-pill"
                            onClick={() => void agentStore.openProjectFolder()}
                          >
                            No project attached · Open folder
                          </button>
                        )}
                        <div className="agent-suggestions" role="group" aria-label="Suggested prompts">
                          {suggestions.map((suggestion) => (
                            <button
                              key={suggestion}
                              type="button"
                              className="agent-chip"
                              disabled={!gate.ready}
                              title={gate.ready ? undefined : gate.message ?? undefined}
                              onClick={() => {
                                 const context = presentation === 'agents' ? undefined : activeEditorContext();
                                if (context) agentStore.sendUserMessage(suggestion, false, context);
                                else agentStore.sendUserMessage(suggestion);
                              }}
                            >
                              {suggestion}
                            </button>
                          ))}
                        </div>
                      </div>
                    </div>
                  )}
                </div>
            ) : (
              <div className="agent-plan-scroll">
                <AgentPlanSpine
                  todos={state.todos}
                  gitStatus={bootstrap?.git}
                />
              </div>
            )}

            {state.todos.length > 0 && <AgentTaskList todos={state.todos} />}

            <AgentComposer
              surface={presentation === 'agents' ? 'agents' : 'main'}
              compact={presentation === 'sidebar'}
              onPreviewAttachment={presentation === 'agents' ? (path) => window.dispatchEvent(new CustomEvent('skarn:preview-agent-file', {
                detail: { path, workspaceId: state.workspace?.id, sessionId: state.activeSessionId, surface: 'agents' },
              })) : undefined}
              inFlight={state.inFlight}
              streamingActivityLevel={state.streamingActivityLevel}
              permissionMode={state.permissionMode}
              reasoningEffort={state.reasoningEffort}
              promptHistory={state.promptHistory}
            />
          </div>
        </div>
        {presentation === 'sidebar' && (
          <AgentThreadDrawer
            open={historyDrawerOpen}
            onClose={() => setHistoryDrawerOpen(false)}
          />
        )}
        {activeChild && (
          <div className="subagent-session-layer">
            <SubagentSessionView
              child={activeChild}
              parentTitle={activeSession?.title}
              onBack={() => agentStore.closeSubagentSession()}
            />
          </div>
        )}
      </div>
      {sessionMenu && menuSession && (
        <AgentSessionContextMenu
          key={menuSession.id}
          session={menuSession}
          x={sessionMenu.x}
          y={sessionMenu.y}
          isPinned={state.pinnedSessionIds.includes(menuSession.id)}
          canDelete={!menuSession.isRunning && !state.sessionBusy}
          onTogglePin={() => agentStore.toggleSessionPinned(menuSession.id)}
          onDelete={() => void agentStore.requestDeleteSession(menuSession.id)}
          onClose={() => setSessionMenu(null)}
        />
      )}
    </div>
  );
}
