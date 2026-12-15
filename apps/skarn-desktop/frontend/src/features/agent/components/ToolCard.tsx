// Skarn — ZCode Parity Tool & Approval Card (UI_SPEC §4.2, PHASE5D §A)
//
// Elevated with top-tier AI IDE styling (Cursor/Windsurf parity):
// - Glowing status border (amber = pending, green = approved/done, blue = running, red = error)
// - Header with tool icon, tool name, target path chip with copy button, elapsed duration badge
// - Diff View overhaul: split / unified toggle, crisp line-by-line diff styling, syntax highlight
// - Approval buttons: "Accept (Enter)" with functional green glow, "Reject (Esc)" with subtle red hover
import React, { useState, useEffect, useSyncExternalStore } from 'react';
import {
  FileText,
  FileEdit,
  FilePlus,
  Terminal,
  Search,
  Globe,
  Code2,
  Check,
  X,
  ChevronDown,
  ChevronRight,
  AskShieldGlyph,
  BlockedShieldGlyph,
  LocalOnlyLockGlyph,
  VerifiedCheckGlyph,
  CountdownClockGlyph,
  Copy,
  Columns,
  Eye,
  ExternalLink,
} from '../../../components/icons';
import { StudioCallout } from '../../../components/StudioCallout';
import { getFrontendSurface } from '../../../app/surface';
import { openEditorWindow } from '../../../app/app-store';
import type { AgentToolCall } from '../types';
import { agentStore, type WorkflowToolCall } from '../agent-store';
import { WorkflowCard } from './WorkflowCard';
import { AgentQuestionCard } from './AgentQuestionCard';
import { AgentPlanCard } from './AgentPlanCard';
import { DecisionTraceDrawer } from './DecisionTraceDrawer';

export type ToolCardProps = {
  /** A workflow card carries the §18.1 confirmation payload on the call. */
  tool: WorkflowToolCall;
  /** Transcript density mode (`verbose` expands every card & decision trace). */
  density?: 'normal' | 'thinking' | 'verbose' | 'summary';
};

type DiffLine = {
  type: 'add' | 'remove' | 'context' | 'header';
  oldLineNumber?: number;
  newLineNumber?: number;
  text: string;
};

type SplitRow = {
  left?: { lineNumber?: number; text: string; type: 'remove' | 'context' };
  right?: { lineNumber?: number; text: string; type: 'add' | 'context' };
};

/**
 * Parses raw diff hunk lines into structured lines with line numbering.
 */
function parseDiffHunks(hunks: string[]): { unified: DiffLine[]; split: SplitRow[] } {
  const unified: DiffLine[] = [];
  const split: SplitRow[] = [];

  let oldCounter = 1;
  let newCounter = 1;

  for (const line of hunks) {
    if (line.startsWith('@@')) {
      // Parse hunk header: @@ -start,len +start,len @@
      const match = line.match(/@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/);
      if (match) {
        oldCounter = parseInt(match[1], 10);
        newCounter = parseInt(match[2], 10);
      }
      unified.push({ type: 'header', text: line });
      split.push({
        left: { text: line, type: 'context' },
        right: { text: line, type: 'context' },
      });
      continue;
    }

    if (line.startsWith('+')) {
      unified.push({
        type: 'add',
        newLineNumber: newCounter++,
        text: line.slice(1),
      });
      split.push({
        right: {
          lineNumber: newCounter - 1,
          text: line.slice(1),
          type: 'add',
        },
      });
    } else if (line.startsWith('-')) {
      unified.push({
        type: 'remove',
        oldLineNumber: oldCounter++,
        text: line.slice(1),
      });
      split.push({
        left: {
          lineNumber: oldCounter - 1,
          text: line.slice(1),
          type: 'remove',
        },
      });
    } else {
      const content = line.startsWith(' ') ? line.slice(1) : line;
      unified.push({
        type: 'context',
        oldLineNumber: oldCounter++,
        newLineNumber: newCounter++,
        text: content,
      });
      split.push({
        left: {
          lineNumber: oldCounter - 1,
          text: content,
          type: 'context',
        },
        right: {
          lineNumber: newCounter - 1,
          text: content,
          type: 'context',
        },
      });
    }
  }

  return { unified, split };
}

/**
 * Elements that own their own keyboard semantics. A keystroke that starts in one
 * of these (composer, search field, a button inside the card, ...) must never be
 * interpreted as an approval decision — otherwise typing anywhere in the app can
 * approve a pending destructive tool call.
 */
function isKeyboardOwnedTarget(target: EventTarget | null): boolean {
  if (!target || !(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  return Boolean(
    target.closest(
      'input, textarea, select, button, a[href], [contenteditable=""], [contenteditable="true"], [contenteditable="plaintext-only"], [role="textbox"], [role="searchbox"], [role="combobox"]',
    ),
  );
}

/**
 * Extracts target file path or shell command from tool call args.
 */
function extractTargetInfo(tool: AgentToolCall): { path: string; isCommand: boolean } | null {
  if (tool.argsRaw) {
    if (typeof tool.argsRaw.path === 'string' && tool.argsRaw.path) {
      return { path: tool.argsRaw.path, isCommand: false };
    }
    if (typeof tool.argsRaw.filePath === 'string' && tool.argsRaw.filePath) {
      return { path: tool.argsRaw.filePath, isCommand: false };
    }
    if (typeof tool.argsRaw.command === 'string' && tool.argsRaw.command) {
      return { path: tool.argsRaw.command, isCommand: true };
    }
    if (typeof tool.argsRaw.cmd === 'string' && tool.argsRaw.cmd) {
      return { path: tool.argsRaw.cmd, isCommand: true };
    }
    if (typeof tool.argsRaw.url === 'string' && tool.argsRaw.url) {
      return { path: tool.argsRaw.url, isCommand: false };
    }
    if (typeof tool.argsRaw.query === 'string' && tool.argsRaw.query) {
      return { path: tool.argsRaw.query, isCommand: false };
    }
  }

  const summary = tool.argsSummary?.trim();
  if (!summary) return null;

  if (summary.startsWith('{') && summary.endsWith('}')) {
    try {
      const parsed = JSON.parse(summary);
      if (parsed.path) return { path: parsed.path, isCommand: false };
      if (parsed.filePath) return { path: parsed.filePath, isCommand: false };
      if (parsed.command) return { path: parsed.command, isCommand: true };
    } catch {
      // not JSON
    }
  }

  if (tool.toolName === 'bash' || tool.toolName === 'run_command') {
    return { path: summary, isCommand: true };
  }

  const pathMatch = summary.match(/(?:(?:path|file|target)\s*[:=]\s*)?["']?([a-zA-Z0-9_\-./\\]+\.[a-zA-Z0-9]+)["']?/i);
  if (pathMatch) {
    return { path: pathMatch[1], isCommand: false };
  }

  return { path: summary, isCommand: false };
}

export const ToolCard: React.FC<ToolCardProps> = ({ tool, density = 'normal' }) => {
  const storeSnapshot = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const [expanded, setExpanded] = useState(
    density === 'verbose' || tool.status === 'needs_approval' || Boolean(tool.decisionPrompt),
  );
  const [diffViewMode, setDiffViewMode] = useState<'unified' | 'split'>('unified');
  const isAgentsSurface = getFrontendSurface().kind === 'agents';
  const [pathCopied, setPathCopied] = useState(false);
  const [runningElapsed, setRunningElapsed] = useState<number>(0);

  const trace = tool.decisionTrace ?? storeSnapshot.decisionTracesByCallId[tool.id];
  const effectiveRisk = tool.risk ?? trace?.risk;
  const highOrCriticalRisk = effectiveRisk === 'high' || effectiveRisk === 'critical';
  const persistentAllowAllowed = effectiveRisk === 'low' || effectiveRisk === 'medium';

  const isRunning = tool.status === 'running';
  const isApproval = tool.status === 'needs_approval';
  const isError = tool.status === 'error' || tool.status === 'denied';
  const isSuccess = tool.status === 'completed' || tool.status === 'approved';

  // A `run_workflow` card is a grant, not a diff: once the confirmation
  // payload is attached (tool_call_started's args or approval_needed), the
  // whole body is the WorkflowCard. It stays visible after the decision so the
  // card records Approve/Deny instead of reverting to a generic tool body.
  const workflow = tool.workflow;
  const showWorkflowGrant =
    Boolean(workflow) &&
    tool.toolName === 'run_workflow' &&
    (isApproval ||
      tool.status === 'approved' ||
      tool.status === 'denied' ||
      tool.status === 'completed');
  const workflowDecision: 'approve' | 'deny' | null = isApproval
    ? null
    : tool.status === 'denied'
    ? 'deny'
    : 'approve';

  // Phase 9a: a structured question / plan is the body of the same parked
  // card. It stays expanded after the decision so the answer remains visible.
   const decisionPrompt = tool.decisionPrompt ?? (tool.plan ? {
     kind: 'plan' as const,
     summary: tool.plan.summary ?? undefined,
     steps: tool.plan.steps.map((title) => ({ title })),
   } : undefined);
  const showDecisionPrompt = Boolean(decisionPrompt);
  // Phase 9b: an `exit_plan_mode` card owns the body with its steps and the
  // Approve/Revise pair. It stays visible after the decision, like the
  // workflow grant, so the transcript records what was approved.

  // Live timer for running tools
  useEffect(() => {
    if (!isRunning) return;
    const interval = setInterval(() => {
      const elapsedMs = Date.now() - (tool.startedAt || Date.now());
      setRunningElapsed(elapsedMs);
    }, 100);
    return () => clearInterval(interval);
  }, [isRunning, tool.startedAt]);

  // A parked approval must be readable the moment it lands: a card that was
  // already on screen while `running` (the `run_workflow` grant is upgraded in
  // place) has to open when it becomes `needs_approval`.
  useEffect(() => {
    if (density === 'verbose' || tool.status === 'needs_approval' || tool.decisionPrompt) {
      setExpanded(true);
    } else {
      setExpanded(false);
    }
  }, [density, tool.status, tool.decisionPrompt]);

  // Keyboard decisions are handled on the card itself (see handleCardKeyDown),
  // never through a global listener: only keystrokes routed to this card — and
  // not owned by a form/button/contentEditable descendant — may decide.
  const handleCardKeyDown = (e: React.KeyboardEvent<HTMLDivElement>) => {
    if (!isApproval || !tool.approvalId || showDecisionPrompt) return;

    // Modified keystrokes belong to global shortcuts (Ctrl+Enter, Cmd+K, ...).
    if (e.ctrlKey || e.altKey || e.metaKey) return;

    // Typing in the composer/search (or activating a nested control) is not consent.
    if (isKeyboardOwnedTarget(e.target)) return;

    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      e.stopPropagation();
      void agentStore.handleScopedApprovalDecision(tool.approvalId, 'allow_once', targetInfo?.path);
    } else if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      void agentStore.handleScopedApprovalDecision(tool.approvalId, 'deny_once', targetInfo?.path);
    }
  };

  const renderToolIcon = () => {
    const iconProps = { size: 13, className: 'tool-icon-svg' };
    switch (tool.toolName) {
      case 'read_file':
        return <FileText {...iconProps} />;
      case 'edit_file':
        return <FileEdit {...iconProps} />;
      case 'write_file':
        return <FilePlus {...iconProps} />;
      case 'bash':
      case 'run_command':
        return <Terminal {...iconProps} />;
      case 'web_search':
        return <Search {...iconProps} />;
      case 'web_fetch':
        return <Globe {...iconProps} />;
      default:
        return <Code2 {...iconProps} />;
    }
  };

  const targetInfo = extractTargetInfo(tool);

  const handleCopyPath = async (e: React.MouseEvent) => {
    e.stopPropagation();
    if (!targetInfo) return;
    try {
      await navigator.clipboard.writeText(targetInfo.path);
      setPathCopied(true);
      setTimeout(() => setPathCopied(false), 1600);
    } catch {
      setPathCopied(false);
    }
  };

  const formatDuration = () => {
    if (isRunning) {
      return `${(runningElapsed / 1000).toFixed(1)}s`;
    }
    if (tool.durationMs !== undefined) {
      if (tool.durationMs < 1000) return `${tool.durationMs}ms`;
      return `${(tool.durationMs / 1000).toFixed(1)}s`;
    }
    return null;
  };

  const durationText = formatDuration();
  const parsedDiff = tool.diff?.hunks ? parseDiffHunks(tool.diff.hunks) : null;
  const isSafetyPinned =
    isApproval ||
    highOrCriticalRisk ||
    Boolean(tool.policyBlocked) ||
    showDecisionPrompt ||
    (showWorkflowGrant && isApproval);
  const isQuietInline = !expanded && !isSafetyPinned;
  const showCollapsedInlineError = isQuietInline && isError && !tool.policyBlocked;

  return (
    <div
      className={`agent-tool-card tool-${tool.toolName} status-${tool.status} ${
        expanded ? 'is-expanded' : ''
      } ${isQuietInline ? 'is-quiet-inline' : ''} ${
        isSafetyPinned ? 'is-safety-pinned' : ''
      } ${isApproval ? 'is-approval-pending' : ''} ${
        highOrCriticalRisk ? 'is-high-risk' : ''
      } ${tool.policyBlocked ? 'is-policy-blocked' : ''}`}
      tabIndex={isApproval ? 0 : undefined}
      onKeyDown={handleCardKeyDown}
      role={isApproval ? 'group' : undefined}
      aria-label={isApproval ? `Review pending ${tool.toolName} tool call` : undefined}
      data-testid={`tool-card-${tool.toolName}`}
    >
      {/* Header Row */}
      <div className="tool-card-header" onClick={() => setExpanded(!expanded)}>
        <div className="tool-header-primary">
          <button
            type="button"
            className="tool-header-toggle"
            onClick={(event) => {
              event.stopPropagation();
              setExpanded(!expanded);
            }}
            aria-expanded={expanded}
            aria-label={`Toggle ${tool.toolName} tool details`}
          >
            <span className="tool-chevron-icon" aria-hidden="true">
              {expanded ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </span>

            <span className="tool-icon">{renderToolIcon()}</span>

            <span className="tool-name">{tool.toolName}</span>
          </button>

          {/* Target Path Chip with Copy & Agents Surface Actions */}
          {targetInfo && (
            <span
              className={`tool-target-chip ${
                targetInfo.isCommand ? 'is-command' : 'is-file'
              }`}
              title={targetInfo.path}
            >
              <span className="target-chip-text">{targetInfo.path}</span>
              {isAgentsSurface && !targetInfo.isCommand && (
                <>
                  <button
                    type="button"
                    className="target-chip-action-btn"
                    onClick={(event) => {
                      event.stopPropagation();
                      window.dispatchEvent(
                        new CustomEvent('skarn:preview-agent-file', {
                          detail: { path: targetInfo.path },
                        }),
                      );
                    }}
                    title="Inspect file inline"
                    aria-label={`Inspect ${targetInfo.path} inline`}
                  >
                    <Eye size={10} aria-hidden="true" />
                  </button>
                  <button
                    type="button"
                    className="target-chip-action-btn"
                    onClick={(event) => {
                      event.stopPropagation();
                      void openEditorWindow({ filePath: targetInfo.path });
                    }}
                    title="Open in Editor"
                    aria-label={`Open ${targetInfo.path} in Editor`}
                  >
                    <ExternalLink size={10} aria-hidden="true" />
                  </button>
                </>
              )}
              <button
                type="button"
                className={`target-chip-copy-btn ${pathCopied ? 'is-copied' : ''}`}
                onClick={handleCopyPath}
                title={pathCopied ? 'Copied!' : 'Copy path'}
                aria-label={pathCopied ? 'Copied path' : 'Copy path'}
              >
                {pathCopied ? <Check size={10} className="text-ok" /> : <Copy size={10} />}
              </button>
            </span>
          )}

          {!targetInfo && tool.argsSummary && (
            <span className="tool-args-summary">{tool.argsSummary}</span>
          )}
        </div>

        <div className="tool-header-telemetry">
          {showCollapsedInlineError ? (
            <span className="tool-inline-failed-label tabular-nums" title={tool.resultSummary || 'Tool call failed'}>
              {durationText ? `failed · ${durationText}` : 'failed'}
            </span>
          ) : (
            <>
              {/* Risk level badge */}
              {effectiveRisk && (
                <span
                  className={`tool-risk-badge risk-${effectiveRisk}`}
                  title={`Action risk level: ${effectiveRisk}`}
                  data-testid="tool-risk-badge"
                >
                  {effectiveRisk}
                </span>
              )}

              {/* Diff badge if present (+X -Y) */}
              {tool.diff && (
                <span className="tool-diff-badge tabular-nums" title={`+${tool.diff.added} / -${tool.diff.removed}`}>
                  <span className="diff-add">+{tool.diff.added}</span>
                  <span className="diff-remove">-{tool.diff.removed}</span>
                </span>
              )}

              {/* Elapsed Duration Badge */}
              {durationText && (
                <span
                  className={`tool-duration-badge tabular-nums ${isRunning ? 'is-running' : ''}`}
                  title="Execution duration"
                >
                  <CountdownClockGlyph size={10} className="duration-icon" />
                  <span>{durationText}</span>
                </span>
              )}

              {/* Policy-blocked badge replaces exit code when rejected by Skarn policy */}
              {tool.policyBlocked ? (
                <span
                  className="tool-blocked-badge"
                  title="Blocked by Skarn policy"
                  data-testid="tool-blocked-badge"
                >
                  <BlockedShieldGlyph size={11} aria-hidden="true" />
                  <span>Blocked</span>
                </span>
              ) : (
                tool.exitCode !== undefined && (
                  <span
                    className={`tool-exit-badge tabular-nums ${tool.exitCode === 0 ? 'is-ok' : 'is-error'}`}
                    title="Exit code"
                  >
                    exit {tool.exitCode}
                  </span>
                )
              )}
            </>
          )}

          {/* Status Indicator */}
          <span className="tool-status-glyph">
            {isRunning && (
              <svg
                className="tool-running-arc"
                width="14"
                height="14"
                viewBox="0 0 16 16"
                fill="none"
                aria-label="Running"
              >
                <circle
                  cx="8"
                  cy="8"
                  r="5.5"
                  stroke="var(--grid-major)"
                  strokeWidth="1.5"
                />
                <path
                  d="M 8 2.5 A 5.5 5.5 0 1 1 2.5 8"
                  stroke="var(--info)"
                  strokeWidth="1.6"
                  strokeLinecap="round"
                />
              </svg>
            )}
            {isApproval && (
              <span className="tool-approval-pill">
                <AskShieldGlyph size={11} aria-hidden="true" />
                <span>Review</span>
              </span>
            )}
            {isSuccess && (
              <span className="tool-glyph-ok" aria-label="Completed">
                <VerifiedCheckGlyph size={12} />
              </span>
            )}
            {isError && !tool.policyBlocked && (
              <span className="tool-glyph-err" aria-label="Error">
                <X size={12} />
              </span>
            )}
          </span>
        </div>
      </div>

      {/* Expanded Content Drawer */}
      {expanded && (
        <div className="tool-card-body">
          {/* Output / Result text */}
          {tool.resultSummary && (
            <div className="tool-result-box">
              <pre className="tool-result-pre">{tool.resultSummary}</pre>
            </div>
          )}

          {/* Phase 9a: structured question / plan review on the park channel. */}
          {decisionPrompt?.kind === 'question' && tool.approvalId ? (
            <div className="tool-decision-prompt" data-testid="tool-question-card">
              <AgentQuestionCard
                prompt={decisionPrompt}
                submitting={tool.decisionSubmitting}
                error={tool.decisionError}
                resolution={tool.resolution}
                questionTimeout={tool.questionTimeout}
                onToggleCountdownPaused={(paused) =>
                  void agentStore.setQuestionCountdownPaused(tool.approvalId!, paused)
                }
                onAnswer={(optionId, text) =>
                  void agentStore.answerQuestion(tool.approvalId!, optionId, text)
                }
              />
            </div>
          ) : null}

          {decisionPrompt?.kind === 'plan' && tool.approvalId ? (
            <div className="tool-decision-prompt" data-testid="tool-plan-card">
              <AgentPlanCard
                prompt={decisionPrompt}
                submitting={tool.decisionSubmitting}
                error={tool.decisionError}
                resolution={tool.resolution ?? (isApproval ? undefined : {
                  kind: 'plan', decision: tool.status === 'denied' ? 'request_changes' : 'approve',
                  feedback: tool.status === 'denied' ? 'Plan denied' : undefined,
                })}
                onDecide={(decision, feedback) =>
                  void agentStore.resolvePlan(tool.approvalId!, decision, feedback)
                }
                onDeny={isApproval ? () => agentStore.handleApprovalDecision(tool.approvalId!, 'deny') : undefined}
              />
            </div>
          ) : null}

          {/* A workflow grant owns the body: script, command set, cap, and the
              Approve/Deny pair the session routes through the existing
              decision callback. */}
          {showWorkflowGrant && workflow && (
            <div className="tool-approval-gate" data-testid="tool-workflow-grant">
              <WorkflowCard
                name={workflow.name || tool.argsSummary}
                script={workflow.script}
                commands={workflow.commands}
                maxCostUsd={workflow.max_cost_usd}
                approvalId={tool.approvalId}
                decision={workflowDecision}
                onDecision={(decision) => {
                  if (tool.approvalId) {
                    agentStore.handleApprovalDecision(tool.approvalId, decision);
                  }
                }}
              />
            </div>
          )}

          {/* Interactive Approval Gate & Diff View */}
          {isApproval && !showWorkflowGrant && !showDecisionPrompt && (
            <div className="tool-approval-gate">
              <div className="approval-banner">
                <div className="approval-banner-left">
                  <span className="approval-badge">Needs Approval</span>
                  <span className="approval-desc">Review proposed changes.</span>
                </div>

                {/* Split vs Unified Diff Toggle */}
                {parsedDiff && parsedDiff.unified.length > 0 && (
                  <div className="diff-view-toggle-group">
                    <button
                      type="button"
                      className={`diff-toggle-btn ${diffViewMode === 'unified' ? 'is-active' : ''}`}
                      onClick={() => setDiffViewMode('unified')}
                      title="Unified Diff View"
                    >
                      Unified
                    </button>
                    <button
                      type="button"
                      className={`diff-toggle-btn ${diffViewMode === 'split' ? 'is-active' : ''}`}
                      onClick={() => setDiffViewMode('split')}
                      title="Split Diff View"
                    >
                      <Columns size={11} />
                      <span>Split</span>
                    </button>
                  </div>
                )}
              </div>

              {/* Overhauled Line-by-Line Diff Viewer */}
              {parsedDiff && parsedDiff.unified.length > 0 && (
                <div className={`approval-diff-viewer mode-${diffViewMode}`}>
                  {diffViewMode === 'unified' ? (
                    /* Unified Diff Mode */
                    <div className="diff-unified-table">
                      {parsedDiff.unified.map((line, idx) => (
                        <div
                          key={idx}
                          className={`diff-line line-${line.type}`}
                        >
                          <span className="diff-line-num old-num">
                            {line.oldLineNumber ?? ''}
                          </span>
                          <span className="diff-line-num new-num">
                            {line.newLineNumber ?? ''}
                          </span>
                          <span className="diff-line-marker">
                            {line.type === 'add' ? '+' : line.type === 'remove' ? '-' : ' '}
                          </span>
                          <span className="diff-line-code">{line.text}</span>
                        </div>
                      ))}
                    </div>
                  ) : (
                    /* Split Diff Mode */
                    <div className="diff-split-table">
                      <div className="diff-split-header">
                        <div className="split-header-col">ORIGINAL</div>
                        <div className="split-header-col">PROPOSED</div>
                      </div>
                      <div className="diff-split-body">
                        {parsedDiff.split.map((row, idx) => (
                          <div key={idx} className="diff-split-row">
                            {/* Left (Original / Deletion) */}
                            <div
                              className={`split-col left-col ${
                                row.left ? `line-${row.left.type}` : 'line-empty'
                              }`}
                            >
                              <span className="split-num">{row.left?.lineNumber ?? ''}</span>
                              <span className="split-text">{row.left?.text ?? ''}</span>
                            </div>

                            {/* Right (Proposed / Addition) */}
                            <div
                              className={`split-col right-col ${
                                row.right ? `line-${row.right.type}` : 'line-empty'
                              }`}
                            >
                              <span className="split-num">{row.right?.lineNumber ?? ''}</span>
                              <span className="split-text">{row.right?.text ?? ''}</span>
                            </div>
                          </div>
                        ))}
                      </div>
                    </div>
                  )}
                </div>
              )}

              {/* Scoped Approval Actions */}
              {tool.decisionError && (
                <StudioCallout tone="danger" compact role="alert" headline={tool.decisionError} />
              )}
              {highOrCriticalRisk && (
                <StudioCallout
                  tone="danger"
                  compact
                  role="status"
                  testId="approval-risk-ceiling"
                  icon={<BlockedShieldGlyph size={12} />}
                  headline={`${effectiveRisk} risk: persistent session/project allow disabled`}
                />
              )}
              <div className="tool-approval-deck">
                <div className="approval-actions approval-actions-primary">
                  <button
                    type="button"
                    className="btn-deny"
                    aria-label="Deny once"
                    disabled={tool.decisionSubmitting}
                    onClick={() =>
                      void agentStore.handleScopedApprovalDecision(
                        tool.approvalId!,
                        'deny_once',
                        targetInfo?.path,
                      )
                    }
                    title="Deny this action once (Esc)"
                  >
                    <X size={12} className="btn-icon" aria-hidden="true" />
                    <span>
                      Deny once <span className="approval-key-hint">(Esc)</span>
                    </span>
                  </button>
                  <button
                    type="button"
                    className="btn-approve"
                    aria-label="Allow once"
                    disabled={tool.decisionSubmitting}
                    onClick={() =>
                      void agentStore.handleScopedApprovalDecision(
                        tool.approvalId!,
                        'allow_once',
                        targetInfo?.path,
                      )
                    }
                    title="Allow this action once (Enter)"
                  >
                    <VerifiedCheckGlyph size={12} className="btn-icon" aria-hidden="true" />
                    <span>
                      Allow once <span className="approval-key-hint">(Enter)</span>
                    </span>
                  </button>
                </div>

                <div className="approval-scope-header">
                  {highOrCriticalRisk
                    ? 'Scoped persistence (ceiling enforced)'
                    : 'Scoped persistence'}
                </div>

                <div className="approval-actions-grid">
                  {persistentAllowAllowed ? (
                    <>
                      <button
                        type="button"
                        className="btn-approve-all"
                        aria-label="Always allow (session)"
                        disabled={tool.decisionSubmitting}
                        onClick={() =>
                          void agentStore.handleScopedApprovalDecision(
                            tool.approvalId!,
                            'allow_session',
                            targetInfo?.path,
                          )
                        }
                        title="Always allow matching target for this session"
                      >
                        <span>Allow session</span>
                      </button>
                      <button
                        type="button"
                        className="btn-approve-all"
                        aria-label="Always allow (project)"
                        disabled={tool.decisionSubmitting}
                        onClick={() =>
                          void agentStore.handleScopedApprovalDecision(
                            tool.approvalId!,
                            'allow_project',
                            targetInfo?.path,
                          )
                        }
                        title="Always allow matching target for this project"
                      >
                        <span>Allow project</span>
                      </button>
                    </>
                  ) : (
                    <>
                      <button
                        type="button"
                        className="btn-grant-locked"
                        disabled
                        aria-label="Session (Locked)"
                        title="Persistent session allow disabled on high/critical risk"
                      >
                        <LocalOnlyLockGlyph size={11} aria-hidden="true" />
                        <span>Session (Locked)</span>
                      </button>
                      <button
                        type="button"
                        className="btn-grant-locked"
                        disabled
                        aria-label="Project (Locked)"
                        title="Persistent project allow disabled on high/critical risk"
                      >
                        <LocalOnlyLockGlyph size={11} aria-hidden="true" />
                        <span>Project (Locked)</span>
                      </button>
                    </>
                  )}

                  <button
                    type="button"
                    className="btn-deny btn-deny-scoped"
                    aria-label="Always deny (session)"
                    disabled={tool.decisionSubmitting}
                    onClick={() =>
                      void agentStore.handleScopedApprovalDecision(
                        tool.approvalId!,
                        'deny_session',
                        targetInfo?.path,
                      )
                    }
                    title="Always deny matching target for this session"
                  >
                    <span>Deny session</span>
                  </button>
                  <button
                    type="button"
                    className="btn-deny btn-deny-scoped"
                    aria-label="Always deny (project)"
                    disabled={tool.decisionSubmitting}
                    onClick={() =>
                      void agentStore.handleScopedApprovalDecision(
                        tool.approvalId!,
                        'deny_project',
                        targetInfo?.path,
                      )
                    }
                    title="Always deny matching target for this project"
                  >
                    <span>Deny project</span>
                  </button>
                </div>
              </div>
            </div>
          )}

          {/* Collapsible Decision Trace Drawer */}
          {trace && <DecisionTraceDrawer trace={trace} defaultOpen={density === 'verbose'} />}
        </div>
      )}
    </div>
  );
};
