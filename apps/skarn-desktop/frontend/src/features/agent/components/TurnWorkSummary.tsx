// Skarn Studio v3 — Unified Collapsible Turn-Work Drawer
//
// Consolidates per-turn reasoning checkpoints and routine/executed tool calls
// into one cohesive hairline disclosure row placed above final assistant prose,
// while honoring all 4 Transcript View Modes (Normal / Thinking / Verbose / Summary)
// and preserving the Hard Safety Invariant (pending approvals, high/critical risk
// ceilings, policy-blocked cards, and active question/plan cards always stay
// visible outside collapsed drawers).
import React, { useEffect, useRef, useState } from 'react';
import {
  ChevronDown,
  ChevronRight,
  FileEdit,
  FilePlus,
} from '../../../components/icons';
import type { DecisionTraceDto } from '../../../bridge/bridge';
import type { TranscriptDensity } from '../../agents-workspace/agents-workspace-store';
import type { AgentToolCall } from '../types';
import { extractReasoningSteps, ReasoningAccordion } from './ReasoningAccordion';
import { ToolCard } from './ToolCard';

const MODIFIED_FILE_TOOLS = new Set(['edit_file', 'write_file', 'apply_patch']);

/**
 * Hard Safety Invariant: pending approvals, High/Critical risk ceilings,
 * policy-blocked cards, and active question/plan prompts MUST NEVER be
 * collapsed or hidden in any transcript view mode.
 */
export function isSafetyPinnedToolCall(
  tool: AgentToolCall,
  decisionTracesByCallId?: Record<string, DecisionTraceDto>,
): boolean {
  if (tool.status === 'needs_approval' || String(tool.status) === 'awaiting_approval') {
    return true;
  }
  const trace = tool.decisionTrace ?? decisionTracesByCallId?.[tool.id];
  const effectiveRisk = tool.risk ?? trace?.risk;
  if (effectiveRisk === 'high' || effectiveRisk === 'critical') {
    return true;
  }
  if (tool.policyBlocked) {
    return true;
  }
  if (tool.decisionPrompt && !tool.resolution) {
    return true;
  }
  return false;
}

function extractToolTargetPath(tool: AgentToolCall): string {
  const rawPath = tool.argsRaw?.path ?? tool.argsRaw?.filePath ?? tool.argsRaw?.url ?? tool.argsRaw?.query;
  if (typeof rawPath === 'string' && rawPath.trim()) return rawPath.trim();
  return tool.argsSummary?.trim() || tool.toolName;
}

function computeStaticDurationSeconds(
  toolCalls: readonly AgentToolCall[],
  thoughtDurationSeconds?: number,
): number {
  let minStart = Number.POSITIVE_INFINITY;
  let maxEnd = 0;
  let totalDurationMs = 0;
  for (const tool of toolCalls) {
    const dur =
      typeof tool.durationMs === 'number' && Number.isFinite(tool.durationMs) && tool.durationMs > 0
        ? tool.durationMs
        : 0;
    totalDurationMs += dur;
    if (typeof tool.startedAt === 'number' && Number.isFinite(tool.startedAt) && tool.startedAt > 0) {
      if (tool.startedAt < minStart) minStart = tool.startedAt;
      const end = tool.startedAt + dur;
      if (end > maxEnd) maxEnd = end;
    }
  }
  const toolSpan =
    Number.isFinite(minStart) && maxEnd >= minStart
      ? (maxEnd - minStart) / 1000
      : totalDurationMs / 1000;
  return Math.max(thoughtDurationSeconds ?? 0, toolSpan);
}

function activeStreamingToolLabel(
  toolCalls: readonly AgentToolCall[],
  hasThought: boolean,
): string | null {
  for (let i = toolCalls.length - 1; i >= 0; i -= 1) {
    const tool = toolCalls[i]!;
    if (tool.status === 'running' || tool.status === 'needs_approval') {
      return tool.toolName;
    }
  }
  if (toolCalls.length > 0) {
    return toolCalls[toolCalls.length - 1]!.toolName;
  }
  return hasThought ? 'thinking' : null;
}

export type TurnWorkSummaryProps = {
  thought?: string;
  thoughtDurationSeconds?: number;
  toolCalls?: AgentToolCall[];
  isStreaming: boolean;
  density: TranscriptDensity;
  decisionTracesByCallId: Record<string, DecisionTraceDto>;
};

export const TurnWorkSummary: React.FC<TurnWorkSummaryProps> = ({
  thought,
  thoughtDurationSeconds,
  toolCalls = [],
  isStreaming,
  density,
  decisionTracesByCallId,
}) => {
  const trimmedThought = thought?.trim() ?? '';
  const hasThought = trimmedThought.length > 0;
  const stepsCount = hasThought ? Math.max(1, extractReasoningSteps(trimmedThought).length) : 0;

  const safetyPinnedTools: AgentToolCall[] = [];
  const workTools: AgentToolCall[] = [];
  for (const tool of toolCalls) {
    if (isSafetyPinnedToolCall(tool, decisionTracesByCallId)) {
      safetyPinnedTools.push(tool);
    } else {
      workTools.push(tool);
    }
  }

  const modifiedFiles = workTools.filter(
    (tool) =>
      tool.status !== 'error' &&
      tool.status !== 'denied' &&
      (Boolean(tool.diff) || MODIFIED_FILE_TOOLS.has(tool.toolName)),
  );

  const totalCalls = toolCalls.length;
  const workCalls = workTools.length;
  const issueCount = toolCalls.filter(
    (tool) => tool.status === 'error' || tool.status === 'denied' || Boolean(tool.policyBlocked),
  ).length;

  const [drawerOpen, setDrawerOpen] = useState(false);
  const [expandedFileIds, setExpandedFileIds] = useState<Set<string>>(() => new Set());
  const userPinnedRef = useRef(false);
  const prevStreamingRef = useRef(isStreaming);
  const streamStartRef = useRef<number | null>(isStreaming ? Date.now() : null);
  const [liveSeconds, setLiveSeconds] = useState(0);
  const [measuredFinalSeconds, setMeasuredFinalSeconds] = useState(0);

  useEffect(() => {
    const wasStreaming = prevStreamingRef.current;
    prevStreamingRef.current = isStreaming;

    if (!wasStreaming && isStreaming) {
      userPinnedRef.current = false;
      setDrawerOpen(false);
      streamStartRef.current = Date.now();
      setLiveSeconds(0);
    } else if (wasStreaming && !isStreaming) {
      if (streamStartRef.current !== null) {
        setMeasuredFinalSeconds((Date.now() - streamStartRef.current) / 1000);
        streamStartRef.current = null;
      }
      if (!userPinnedRef.current) {
        setDrawerOpen(false);
      }
    }
  }, [isStreaming]);

  useEffect(() => {
    if (!isStreaming) return;
    if (streamStartRef.current === null) {
      streamStartRef.current = Date.now();
    }
    const timer = window.setInterval(() => {
      if (streamStartRef.current !== null) {
        setLiveSeconds((Date.now() - streamStartRef.current) / 1000);
      }
    }, 100);
    return () => window.clearInterval(timer);
  }, [isStreaming]);

  const staticDuration = computeStaticDurationSeconds(toolCalls, thoughtDurationSeconds);
  const displaySeconds = isStreaming
    ? Math.max(staticDuration, liveSeconds)
    : Math.max(staticDuration, measuredFinalSeconds);
  const durationLabel = `${displaySeconds.toFixed(1)}s`;
  const activeToolLabel = isStreaming ? activeStreamingToolLabel(toolCalls, hasThought) : null;

  const toggleDrawer = () => {
    setDrawerOpen((prev) => {
      const next = !prev;
      if (isStreaming) {
        userPinnedRef.current = next;
      }
      return next;
    });
  };

  const toggleModifiedCard = (id: string) => {
    setExpandedFileIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  if (!hasThought && toolCalls.length === 0) {
    return null;
  }

  // 1. Verbose mode: reasoning checkpoints and all tool calls expanded inline.
  if (density === 'verbose') {
    return (
      <div className="turn-work-stack is-verbose" data-testid="turn-work-verbose">
        {hasThought && (
          <div className="message-thought-block">
            <ReasoningAccordion
              thought={trimmedThought}
              durationSeconds={thoughtDurationSeconds}
              isStreaming={isStreaming}
              forceExpanded={true}
            />
          </div>
        )}
        {toolCalls.length > 0 && (
          <div className="message-tool-calls-stack">
            {toolCalls.map((tool) => (
              <ToolCard key={tool.id} tool={tool} density="verbose" />
            ))}
          </div>
        )}
      </div>
    );
  }

  // 2. Thinking mode: reasoning expanded inline; tool calls stay inside work drawer.
  if (density === 'thinking') {
    const thinkingToolCallsLabel = isStreaming
      ? `Working · ${durationLabel}${activeToolLabel ? ` · ${activeToolLabel} ...` : ''}`
      : [`Worked for ${durationLabel}`, workCalls > 0 ? `${workCalls} ${workCalls === 1 ? 'call' : 'calls'}` : null]
          .filter(Boolean)
          .join(' · ');

    return (
      <div className="turn-work-stack is-thinking" data-testid="turn-work-thinking">
        {hasThought && (
          <div className="message-thought-block">
            <ReasoningAccordion
              thought={trimmedThought}
              durationSeconds={thoughtDurationSeconds}
              isStreaming={isStreaming}
              forceExpanded={true}
            />
          </div>
        )}
        {workTools.length > 0 && (
          <div
            className={`turn-work-summary${drawerOpen ? ' is-expanded' : ''}${isStreaming ? ' is-streaming' : ''}`}
            data-testid="turn-work-summary"
          >
            <button
              type="button"
              className="turn-work-trigger"
              data-testid="turn-work-trigger"
              aria-expanded={drawerOpen}
              onClick={toggleDrawer}
            >
              <span className="turn-work-chevron" aria-hidden="true">
                {drawerOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              </span>
              {isStreaming && <span className="turn-work-live-dot" aria-hidden="true" />}
              <span className="turn-work-label tabular-nums">{thinkingToolCallsLabel}</span>
              {!isStreaming && issueCount > 0 && (
                <span className="turn-work-issue-badge tabular-nums" data-testid="turn-work-issue-badge">
                  {issueCount} {issueCount === 1 ? 'issue' : 'issues'}
                </span>
              )}
            </button>
            {drawerOpen && (
              <div className="turn-work-drawer-body" data-testid="turn-work-drawer-body">
                <div className="message-tool-calls-stack">
                  {workTools.map((tool) => (
                    <ToolCard key={tool.id} tool={tool} density="normal" />
                  ))}
                </div>
              </div>
            )}
          </div>
        )}
        {safetyPinnedTools.length > 0 && (
          <div className="message-tool-calls-stack">
            {safetyPinnedTools.map((tool) => (
              <ToolCard key={tool.id} tool={tool} density="thinking" />
            ))}
          </div>
        )}
      </div>
    );
  }

  // 3. Summary mode: compact file-changes recap strip + quiet "Show work" toggle.
  if (density === 'summary') {
    const workParts: string[] = [];
    if (stepsCount > 0) {
      workParts.push(`${stepsCount} ${stepsCount === 1 ? 'step' : 'steps'}`);
    }
    if (workCalls > 0) {
      workParts.push(`${workCalls} ${workCalls === 1 ? 'call' : 'calls'}`);
    }
    const summaryToggleText =
      workParts.length > 0 ? `Show work (${workParts.join(' · ')})` : 'Show work';

    return (
      <div className="turn-work-stack is-summary" data-testid="turn-work-summary-mode">
        {modifiedFiles.length > 0 && (
          <div className="summary-modified-files-strip" data-testid="summary-modified-files">
            <div className="summary-modified-files-chips">
              {modifiedFiles.map((tool) => {
                const target = extractToolTargetPath(tool);
                const isOpen = expandedFileIds.has(tool.id);
                return (
                  <button
                    key={tool.id}
                    type="button"
                    className={`summary-modified-file-chip${isOpen ? ' is-open' : ''}`}
                    data-testid="summary-modified-file"
                    aria-expanded={isOpen}
                    onClick={() => toggleModifiedCard(tool.id)}
                    title={`${tool.toolName}: ${target}`}
                  >
                    {tool.toolName === 'write_file' ? (
                      <FilePlus size={11} aria-hidden="true" />
                    ) : (
                      <FileEdit size={11} aria-hidden="true" />
                    )}
                    <span className="summary-modified-file-path">{target}</span>
                    {tool.diff && (
                      <span className="summary-modified-file-diff tabular-nums">
                        <span className="diff-add">+{tool.diff.added}</span>
                        <span className="diff-remove">-{tool.diff.removed}</span>
                      </span>
                    )}
                  </button>
                );
              })}
            </div>
            {modifiedFiles
              .filter((tool) => expandedFileIds.has(tool.id))
              .map((tool) => (
                <ToolCard key={tool.id} tool={tool} density="summary" />
              ))}
          </div>
        )}

        {(hasThought || workTools.length > 0) && (
          <div
            className={`turn-work-summary is-quiet${drawerOpen ? ' is-expanded' : ''}${isStreaming ? ' is-streaming' : ''}`}
            data-testid="turn-work-summary"
          >
            <button
              type="button"
              className="turn-work-trigger is-quiet"
              data-testid="turn-work-trigger"
              aria-expanded={drawerOpen}
              onClick={toggleDrawer}
            >
              <span className="turn-work-chevron" aria-hidden="true">
                {drawerOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
              </span>
              {isStreaming && <span className="turn-work-live-dot" aria-hidden="true" />}
              <span className="turn-work-label tabular-nums">
                {isStreaming
                  ? `Working · ${durationLabel}${activeToolLabel ? ` · ${activeToolLabel} ...` : ''}`
                  : summaryToggleText}
              </span>
              {!isStreaming && issueCount > 0 && (
                <span className="turn-work-issue-badge tabular-nums" data-testid="turn-work-issue-badge">
                  {issueCount} {issueCount === 1 ? 'issue' : 'issues'}
                </span>
              )}
            </button>
            {drawerOpen && (
              <div className="turn-work-drawer-body" data-testid="turn-work-drawer-body">
                {hasThought && (
                  <div className="message-thought-block">
                    <ReasoningAccordion
                      thought={trimmedThought}
                      durationSeconds={thoughtDurationSeconds}
                      isStreaming={isStreaming}
                      forceExpanded={true}
                    />
                  </div>
                )}
                {workTools.length > 0 && (
                  <div className="message-tool-calls-stack">
                    {workTools.map((tool) => (
                      <ToolCard key={tool.id} tool={tool} density="summary" />
                    ))}
                  </div>
                )}
              </div>
            )}
          </div>
        )}

        {safetyPinnedTools.length > 0 && (
          <div className="message-tool-calls-stack">
            {safetyPinnedTools.map((tool) => (
              <ToolCard key={tool.id} tool={tool} density="summary" />
            ))}
          </div>
        )}
      </div>
    );
  }

  // 4. Normal mode (default): ONE unified collapsed disclosure row above final assistant output.
  const normalParts = [`Worked for ${durationLabel}`];
  if (stepsCount > 0) {
    normalParts.push(`${stepsCount} ${stepsCount === 1 ? 'step' : 'steps'}`);
  }
  if (totalCalls > 0) {
    normalParts.push(`${totalCalls} ${totalCalls === 1 ? 'call' : 'calls'}`);
  }
  const collapsedLabel = normalParts.join(' · ');
  const streamingLabel = `Working · ${durationLabel}${activeToolLabel ? ` · ${activeToolLabel} ...` : ''}`;

  return (
    <div className="turn-work-stack is-normal" data-testid="turn-work-normal">
      {(hasThought || workTools.length > 0) && (
        <div
          className={`turn-work-summary${drawerOpen ? ' is-expanded' : ''}${isStreaming ? ' is-streaming' : ''}`}
          data-testid="turn-work-summary"
        >
          <button
            type="button"
            className="turn-work-trigger"
            data-testid="turn-work-trigger"
            aria-expanded={drawerOpen}
            onClick={toggleDrawer}
          >
            <span className="turn-work-chevron" aria-hidden="true">
              {drawerOpen ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
            </span>
            {isStreaming && <span className="turn-work-live-dot" aria-hidden="true" />}
            <span className="turn-work-label tabular-nums">
              {isStreaming ? streamingLabel : collapsedLabel}
            </span>
            {!isStreaming && issueCount > 0 && (
              <span className="turn-work-issue-badge tabular-nums" data-testid="turn-work-issue-badge">
                {issueCount} {issueCount === 1 ? 'issue' : 'issues'}
              </span>
            )}
          </button>
          {drawerOpen && (
            <div className="turn-work-drawer-body" data-testid="turn-work-drawer-body">
              {hasThought && (
                <div className="message-thought-block">
                  <ReasoningAccordion
                    thought={trimmedThought}
                    durationSeconds={thoughtDurationSeconds}
                    isStreaming={isStreaming}
                    forceExpanded={true}
                  />
                </div>
              )}
              {workTools.length > 0 && (
                <div className="message-tool-calls-stack">
                  {workTools.map((tool) => (
                    <ToolCard key={tool.id} tool={tool} density="normal" />
                  ))}
                </div>
              )}
            </div>
          )}
        </div>
      )}

      {safetyPinnedTools.length > 0 && (
        <div className="message-tool-calls-stack">
          {safetyPinnedTools.map((tool) => (
            <ToolCard key={tool.id} tool={tool} density="normal" />
          ))}
        </div>
      )}
    </div>
  );
};
