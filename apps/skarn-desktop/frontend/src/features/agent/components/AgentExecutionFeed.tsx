// Skarn — ZCode Parity Execution Feed (UI_SPEC §4.2, REVAMP_SPEC §4/§5)
//
// Elevated with top-tier AI IDE styling (Cursor/Windsurf parity):
// - Reasoning Accordion with live elapsed stopwatch & checkpoint breakdown
// - Tool Execution Cards with glowing status borders & overhauled diffs
// - Markdown Code Blocks with language badges, copy feedback, & "Apply to Editor"
// - User message bubble actions: Copy, Rewind, Edit, Retry with sleek tooltips
import React, { useRef, useEffect, useLayoutEffect, useState, useSyncExternalStore } from 'react';
import {
  ProblemsDiagGlyph,
  ChevronDown,
  ChevronRight,
  Copy,
  Check,
  Edit,
  UndoTurnGlyph,
  ReapplyGlyph,
  DirectSend,
  X,
  FileText,
  FileEdit,
  FilePlus,
  FileTsGlyph,
  FileRsGlyph,
  FileCssGlyph,
  FileJsonGlyph,
  FileMdGlyph,
  Search,
  VerifiedCheckGlyph,
  ArrowDownGlyph,
} from '../../../components/icons';
import type {
  AgentToolCall,
  ChatMessage,
  MessageImageAttachment,
  ThinkingState,
  AgentMetrics,
  QueuedPrompt,
  SessionModelHandoff,
} from '../types';
import type { DecisionTraceDto, ProtocolErrorDto, TurnCheckpointSummaryDto } from '../../../bridge/bridge';
import type { TranscriptDensity } from '../../agents-workspace/agents-workspace-store';
import { ToolCard } from './ToolCard';
import { ReasoningAccordion } from './ReasoningAccordion';
import { MarkdownMessage } from './MarkdownMessage';
import { ImageLightboxModal, isSafeImageDataUrl } from './ImageLightboxModal';
import { ThinkingOrb } from '../presence/ThinkingOrb';
import { PromptSuggestions } from './PromptSuggestions';
import { BotAvatar } from '../presence/BotAvatar';
import { agentStore } from '../agent-store';

export type AgentExecutionFeedProps = {
  messages: ChatMessage[];
  inFlight: boolean;
  thinkingState: ThinkingState;
  metrics: AgentMetrics;
  promptQueue?: QueuedPrompt[];
  handoffEvents?: SessionModelHandoff[];
  scrollKey?: string;
  surface?: 'main' | 'agents';
  density?: TranscriptDensity;
};

function formatHandoffTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return '0';
  if (tokens < 1000) return `${tokens}`;
  return `${Math.max(1, Math.round(tokens / 1000))}k`;
}

function anchorIndexForHandoff(
  ev: SessionModelHandoff,
  messages: readonly ChatMessage[],
  hasNonZeroTimestamps: boolean,
  claimedHydratedIndices: Set<number>,
): number {
  if (ev.afterMessageId) {
    const explicitIdx = messages.findIndex((msg) => msg.id === ev.afterMessageId);
    if (explicitIdx >= 0) return explicitIdx;
  }
  if (hasNonZeroTimestamps) {
    let lastIdx = -1;
    for (let i = 0; i < messages.length; i += 1) {
      const ts = messages[i]!.timestamp;
      if (ts > 0 && ts <= ev.timestamp) {
        lastIdx = i;
      }
    }
    return lastIdx;
  }
  for (let i = 0; i < messages.length; i += 1) {
    const msg = messages[i]!;
    if (!claimedHydratedIndices.has(i) && msg.role === 'assistant' && msg.modelId === ev.to_model_id) {
      claimedHydratedIndices.add(i);
      if (i > 0 && messages[i - 1]!.role === 'user') {
        return i - 2;
      }
      return i - 1;
    }
  }
  return messages.length - 1;
}

export const ROUTINE_READ_SEARCH_TOOLS = new Set([
  'read_file',
  'view_file',
  'list_dir',
  'glob',
  'grep',
  'fuzzy_find',
  'search_files',
  'find_by_name',
  'grep_search',
  'web_search',
  'web_fetch',
]);

const MODIFIED_FILE_TOOLS = new Set(['edit_file', 'write_file', 'apply_patch']);

/**
 * Hard Safety Invariant: pending approvals, High/Critical risk ceilings,
 * policy-blocked cards, and active question/plan prompts MUST NEVER be
 * collapsed or hidden in any transcript density mode.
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

export function isRoutineReadSearchToolCall(
  tool: AgentToolCall,
  decisionTracesByCallId?: Record<string, DecisionTraceDto>,
): boolean {
  if (isSafetyPinnedToolCall(tool, decisionTracesByCallId)) return false;
  if (!ROUTINE_READ_SEARCH_TOOLS.has(tool.toolName)) return false;
  if (tool.status === 'error' || tool.status === 'denied') return false;
  if (tool.diff) return false;
  return true;
}

export type NormalFeedSegment =
  | { kind: 'tool'; tool: AgentToolCall }
  | { kind: 'routine-group'; id: string; tools: AgentToolCall[] };

export function groupToolCallsForNormalDensity(
  toolCalls: AgentToolCall[],
  decisionTracesByCallId?: Record<string, DecisionTraceDto>,
): NormalFeedSegment[] {
  const segments: NormalFeedSegment[] = [];
  let run: AgentToolCall[] = [];

  const flushRun = () => {
    if (run.length === 0) return;
    if (run.length === 1) {
      segments.push({ kind: 'tool', tool: run[0]! });
    } else {
      segments.push({
        kind: 'routine-group',
        id: run.map((item) => item.id).join(':'),
        tools: run,
      });
    }
    run = [];
  };

  for (const tool of toolCalls) {
    if (isRoutineReadSearchToolCall(tool, decisionTracesByCallId)) {
      run.push(tool);
    } else {
      flushRun();
      segments.push({ kind: 'tool', tool });
    }
  }
  flushRun();
  return segments;
}

function summarizeToolCounts(tools: AgentToolCall[]): string {
  const counts = new Map<string, number>();
  for (const tool of tools) {
    counts.set(tool.toolName, (counts.get(tool.toolName) ?? 0) + 1);
  }
  return [...counts.entries()]
    .map(([name, count]) => (count > 1 ? `${name} ×${count}` : name))
    .join(' · ');
}

function extractToolTargetPath(tool: AgentToolCall): string {
  const rawPath = tool.argsRaw?.path ?? tool.argsRaw?.filePath ?? tool.argsRaw?.url ?? tool.argsRaw?.query;
  if (typeof rawPath === 'string' && rawPath.trim()) return rawPath.trim();
  return tool.argsSummary?.trim() || tool.toolName;
}

const RoutineToolGroup: React.FC<{ tools: AgentToolCall[] }> = ({ tools }) => {
  const [open, setOpen] = useState(false);
  const summary = summarizeToolCounts(tools);

  return (
    <div className={`routine-tool-group${open ? ' is-expanded' : ''}`} data-testid="routine-tool-group">
      <button
        type="button"
        className="routine-tool-group-trigger"
        aria-expanded={open}
        onClick={() => setOpen((prev) => !prev)}
      >
        <span className="routine-tool-group-chevron" aria-hidden="true">
          {open ? <ChevronDown size={12} /> : <ChevronRight size={12} />}
        </span>
        <Search size={12} className="routine-tool-group-icon" aria-hidden="true" />
        <span className="routine-tool-group-count tabular-nums">
          {tools.length} read/search calls
        </span>
        <span className="routine-tool-group-summary" title={summary}>
          {summary}
        </span>
      </button>
      {open && (
        <div className="routine-tool-group-list">
          {tools.map((tool) => (
            <ToolCard key={tool.id} tool={tool} density="normal" />
          ))}
        </div>
      )}
    </div>
  );
};

const SummaryToolCallsBlock: React.FC<{
  toolCalls: AgentToolCall[];
  decisionTracesByCallId: Record<string, DecisionTraceDto>;
}> = ({ toolCalls, decisionTracesByCallId }) => {
  const [showCondensed, setShowCondensed] = useState(false);
  const [expandedFileIds, setExpandedFileIds] = useState<Set<string>>(() => new Set());

  const safetyPinned: AgentToolCall[] = [];
  const errors: AgentToolCall[] = [];
  const modifiedFiles: AgentToolCall[] = [];
  const condensed: AgentToolCall[] = [];

  for (const tool of toolCalls) {
    if (isSafetyPinnedToolCall(tool, decisionTracesByCallId)) {
      safetyPinned.push(tool);
    } else if (tool.status === 'error' || tool.status === 'denied') {
      errors.push(tool);
    } else if (tool.diff || MODIFIED_FILE_TOOLS.has(tool.toolName)) {
      modifiedFiles.push(tool);
    } else {
      condensed.push(tool);
    }
  }

  const toggleModifiedCard = (id: string) => {
    setExpandedFileIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  return (
    <div className="message-tool-calls-stack is-summary">
      {safetyPinned.map((tool) => (
        <ToolCard key={tool.id} tool={tool} density="summary" />
      ))}

      {errors.map((tool) => (
        <ToolCard key={tool.id} tool={tool} density="summary" />
      ))}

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

      {condensed.length > 0 && (
        <div className="summary-condensed-wrap">
          <button
            type="button"
            className="summary-condensed-pill tabular-nums"
            data-testid="summary-condensed-pill"
            aria-expanded={showCondensed}
            onClick={() => setShowCondensed((prev) => !prev)}
          >
            {showCondensed ? <ChevronDown size={11} aria-hidden="true" /> : <ChevronRight size={11} aria-hidden="true" />}
            <span>
              {condensed.length} {condensed.length === 1 ? 'tool call' : 'tool calls'} condensed
            </span>
          </button>
          {showCondensed && (
            <div className="summary-condensed-list">
              {condensed.map((tool) => (
                <ToolCard key={tool.id} tool={tool} density="summary" />
              ))}
            </div>
          )}
        </div>
      )}
    </div>
  );
};

const SUGGESTIONS = [
  'Explain this workspace architecture',
  'Find TODOs and unhandled edge cases',
  'Review the workspace for bugs',
];

function conflictFileIcon(path: string) {
  const lower = path.toLowerCase();
  if (lower.endsWith('.rs')) return <FileRsGlyph size={12} aria-hidden="true" />;
  if (lower.endsWith('.ts') || lower.endsWith('.tsx') || lower.endsWith('.js') || lower.endsWith('.jsx')) {
    return <FileTsGlyph size={12} aria-hidden="true" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss')) return <FileCssGlyph size={12} aria-hidden="true" />;
  if (lower.endsWith('.json') || lower.endsWith('.toml')) return <FileJsonGlyph size={12} aria-hidden="true" />;
  if (lower.endsWith('.md')) return <FileMdGlyph size={12} aria-hidden="true" />;
  return <FileText size={12} aria-hidden="true" />;
}

export function isAuthErrorForCta(
  error?: ProtocolErrorDto | null,
  fallbackText?: string,
): boolean {
  if (error) {
    if (error.is_auth_error === true) return true;
    if (error.http_status === 401 || error.http_status === 403) return true;
    if (
      error.code === 'not_connected' ||
      error.code === 'missing_api_key' ||
      error.code === 'auth_error'
    ) {
      return true;
    }
    if (error.is_auth_error === false || typeof error.http_status === 'number') {
      return false;
    }
  }

  const lower = (fallbackText || '').toLowerCase();
  if (!lower) return false;
  return (
    lower.includes('no ai provider is connected') ||
    lower.includes('configure your api key') ||
    lower.includes('missing api key')
  );
}

function shortModelSlug(modelId: string): string {
  const trimmed = modelId.trim();
  const slashIdx = trimmed.lastIndexOf('/');
  return slashIdx >= 0 && slashIdx < trimmed.length - 1 ? trimmed.slice(slashIdx + 1) : trimmed;
}

/** Distance from the bottom (px) that still counts as "following" the stream. */
const NEAR_BOTTOM_THRESHOLD_PX = 48;
const scrollPositions = new Map<string, { top: number; following: boolean }>();

export const AgentExecutionFeed: React.FC<AgentExecutionFeedProps> = ({
  messages,
  inFlight,
  thinkingState,
  metrics,
  promptQueue,
  handoffEvents,
  scrollKey,
  surface = 'main',
  density = 'normal',
}) => {
  const bottomRef = useRef<HTMLDivElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const nearBottomRef = useRef(true);
  const lastScrollTopRef = useRef(0);
  const lastUserScrollUpAtRef = useRef(0);
  const [showScrollToBottom, setShowScrollToBottom] = useState(false);
  const [copiedId, setCopiedId] = useState<string | null>(null);
  const [editingId, setEditingId] = useState<string | null>(null);
  const [editBuffer, setEditBuffer] = useState<string>('');
  const [expandedHandoffs, setExpandedHandoffs] = useState<Record<string, boolean>>({});
  const [lightboxImage, setLightboxImage] = useState<MessageImageAttachment | null>(null);
  const storeState = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);

  const activeQueue = promptQueue ?? storeState.promptQueue;
  const activeHandoffs = handoffEvents ?? storeState.handoffEvents ?? [];
  const sessionCheckpoints = storeState.turnCheckpoints.filter(
    (cp) => !storeState.activeSessionId || cp.session_id === storeState.activeSessionId,
  );
  const checkpointByTurnId = new Map<string, TurnCheckpointSummaryDto>(
    sessionCheckpoints.map((cp) => [cp.turn_id, cp]),
  );
  const matchedCheckpointTurns = new Set<string>();
  for (const msg of messages) {
    if (msg.role !== 'user' && msg.turnId && checkpointByTurnId.has(msg.turnId)) {
      matchedCheckpointTurns.add(msg.turnId);
    }
  }
  const unattachedCheckpoints = sessionCheckpoints.filter(
    (cp) => !matchedCheckpointTurns.has(cp.turn_id),
  );
  const checkpointConflict = storeState.checkpointConflict;

  const updateScrollIndicators = (list: HTMLDivElement | null, userScrolledUp = false) => {
    if (!list) {
      nearBottomRef.current = true;
      setShowScrollToBottom(false);
      return;
    }
    const scrollable = list.scrollHeight - list.clientHeight > 8;
    const distanceFromBottom = list.scrollHeight - list.scrollTop - list.clientHeight;
    const atBottom = distanceFromBottom <= NEAR_BOTTOM_THRESHOLD_PX && (!userScrolledUp || distanceFromBottom <= 8);
    nearBottomRef.current = scrollable ? atBottom : true;
    setShowScrollToBottom(scrollable && !atBottom);
  };

  const handleScroll = () => {
    const list = listRef.current;
    if (!list) return;
    const recentWheelUp = Date.now() - lastUserScrollUpAtRef.current < 250;
    const scrolledUp = list.scrollTop < lastScrollTopRef.current - 2 || recentWheelUp;
    lastScrollTopRef.current = list.scrollTop;
    updateScrollIndicators(list, scrolledUp);
    if (scrollKey) {
      scrollPositions.set(scrollKey, { top: list.scrollTop, following: nearBottomRef.current });
      if (scrollPositions.size > 100) scrollPositions.delete(scrollPositions.keys().next().value!);
    }
  };

  const pauseAutoFollowOnUserUp = () => {
    lastUserScrollUpAtRef.current = Date.now();
    const list = listRef.current;
    if (!list) return;
    if (list.scrollHeight - list.clientHeight > 8) {
      nearBottomRef.current = false;
      setShowScrollToBottom(true);
    }
  };

  const handleScrollToBottom = () => {
    const list = listRef.current;
    nearBottomRef.current = true;
    setShowScrollToBottom(false);
    if (list) {
      if (typeof list.scrollTo === 'function') {
        list.scrollTo({ top: list.scrollHeight, behavior: 'smooth' });
      } else {
        list.scrollTop = list.scrollHeight;
      }
      lastScrollTopRef.current = list.scrollHeight;
      if (scrollKey) {
        scrollPositions.set(scrollKey, { top: list.scrollHeight, following: true });
      }
    }
    bottomRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'end' });
  };

  useLayoutEffect(() => {
    const list = listRef.current;
    const saved = scrollKey ? scrollPositions.get(scrollKey) : undefined;
    nearBottomRef.current = saved?.following ?? true;
    if (list) {
      list.scrollTop = saved && !saved.following ? saved.top : list.scrollHeight;
      lastScrollTopRef.current = list.scrollTop;
    }
    updateScrollIndicators(list);
    setEditingId(null);
  }, [scrollKey]);

  useEffect(() => {
    const list = listRef.current;
    // Follow new output only while the reader is already at the bottom; a
    // reader who scrolled back into history is never yanked forward.
    if (nearBottomRef.current && list) {
      list.scrollTop = list.scrollHeight;
      lastScrollTopRef.current = list.scrollTop;
    }
    updateScrollIndicators(list);
  }, [messages, activeHandoffs.length, inFlight, activeQueue.length, scrollKey]);

  useEffect(() => {
    const list = listRef.current;
    if (!list || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (nearBottomRef.current) {
        list.scrollTop = list.scrollHeight;
        lastScrollTopRef.current = list.scrollTop;
      }
      updateScrollIndicators(list);
    });
    for (const child of Array.from(list.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [messages.length, scrollKey]);

  const getStatusText = () => {
    switch (thinkingState) {
      case 'working':
        return 'Thinking…';
      case 'searching':
        return 'Searching codebase…';
      case 'solving':
        return 'Executing tool changes…';
      case 'listening':
        return 'Awaiting your approval…';
      case 'connecting':
        return 'Streaming response…';
      case 'weaving':
        return 'Weaving workspace symbols…';
      default:
        return 'Ready';
    }
  };

  // If transcript is empty, show the hero welcome state
  if (messages.length === 0) {
    return (
      <div className="agent-execution-feed is-empty">
        <div className="agent-welcome-hero">
          {/* 64px Breathing ThinkingOrb */}
          <ThinkingOrb state="breathing" size={64} isLive={true} />

          <h2 className="welcome-heading">Ask anything</h2>
          <p className="welcome-subline">
            <em>Ask about the code, or tell Skarn what to change.</em>
          </p>

          <PromptSuggestions
            onSelectPrompt={(prompt) => agentStore.sendUserMessage(prompt)}
            layout="grid"
            className="welcome-prompt-suggestions"
          />
        </div>
      </div>
    );
  }

  function parseMessageContent(rawContent: string): { thoughtText?: string; mainContent: string } {
    if (!rawContent) return { mainContent: '' };
    const thoughts: string[] = [];
    let stripped = rawContent.replace(/<(think|thinking)>([\s\S]*?)<\/\1>/gi, (_, _tag, inner: string) => {
      const trimmed = inner.trim();
      if (trimmed) thoughts.push(trimmed);
      return '';
    });
    const partialMatch = stripped.match(/<(think|thinking)>([\s\S]*)$/i);
    if (partialMatch) {
      const trimmed = partialMatch[2].trim();
      if (trimmed) thoughts.push(trimmed);
      stripped = stripped.slice(0, partialMatch.index);
    }
    const mainContent = stripped.trim();
    return {
      ...(thoughts.length > 0 ? { thoughtText: thoughts.join('\n\n') } : {}),
      mainContent,
    };
  }

  return (
    <div
      className="agent-execution-feed"
      data-density={density}
      role="log"
      aria-live="polite"
      aria-relevant="additions text"
      aria-label="Conversation Feed"
    >
      <div
        ref={listRef}
        className="feed-messages-list"
        onScroll={handleScroll}
        onWheel={(e) => {
          if (e.deltaY < 0) pauseAutoFollowOnUserUp();
        }}
        onTouchMove={pauseAutoFollowOnUserUp}
      >
        {(() => {
          const buckets = new Map<number, SessionModelHandoff[]>();
          if (activeHandoffs.length > 0) {
            const hasNonZeroTs = messages.some((m) => m.timestamp > 0);
            const claimed = new Set<number>();
            const sortedHandoffs = [...activeHandoffs].sort((a, b) => a.timestamp - b.timestamp);
            for (const ev of sortedHandoffs) {
              const anchor = anchorIndexForHandoff(ev, messages, hasNonZeroTs, claimed);
              const list = buckets.get(anchor) ?? [];
              list.push(ev);
              buckets.set(anchor, list);
            }
          }

          const renderHandoff = (ev: SessionModelHandoff, seq: number) => {
            const evKey = `${ev.timestamp}-${ev.to_model_id}-${seq}`;
            const targetSlug = shortModelSlug(ev.to_model_id);
            const isCompacted = ev.mode === 'compacted';
            const hasSummary = Boolean(ev.summary && ev.summary.trim().length > 0);
            const isExpanded = Boolean(expandedHandoffs[evKey]);
            return (
              <div
                key={`handoff-${evKey}`}
                className={`feed-handoff-divider${isCompacted ? ' is-compacted' : ''}`}
                data-testid="model-handoff-divider"
                data-handoff-mode={ev.mode}
              >
                <div className="feed-handoff-row">
                  <span className="feed-handoff-line" aria-hidden="true" />
                  <div className="feed-handoff-pill">
                    <span className="feed-handoff-text tabular-nums">
                      Switched to {targetSlug} ·{' '}
                      {isCompacted
                        ? `Context compacted · ${formatHandoffTokens(ev.estimated_tokens)} tokens`
                        : 'Context carried'}
                    </span>
                    {hasSummary && (
                      <button
                        type="button"
                        className="feed-handoff-preview-btn"
                        aria-expanded={isExpanded}
                        onClick={() =>
                          setExpandedHandoffs((prev) => ({ ...prev, [evKey]: !prev[evKey] }))
                        }
                      >
                        {isExpanded ? 'Hide summary' : 'Preview summary'}
                      </button>
                    )}
                  </div>
                  <span className="feed-handoff-line" aria-hidden="true" />
                </div>
                {hasSummary && isExpanded && (
                  <div className="feed-handoff-summary" role="region" aria-label="Handoff summary">
                    <p>{ev.summary}</p>
                  </div>
                )}
              </div>
            );
          };

          let handoffSeq = 0;
          const beforeFirst = buckets.get(-1) ?? [];
          const timelineNodes: React.ReactNode[] = beforeFirst.map((ev) =>
            renderHandoff(ev, handoffSeq++),
          );

          messages.forEach((msg, index) => {
            const isUser = msg.role === 'user';
            const parsed = !isUser ? parseMessageContent(msg.content) : { mainContent: msg.content };
            const thoughtToShow = parsed.thoughtText || msg.thought;
            const contentToShow = parsed.mainContent || (!parsed.thoughtText ? msg.content : '');

            timelineNodes.push(
              <div
                key={msg.id}
                className={`feed-message-row ${
                  isUser ? 'row-user' : 'row-assistant'
                }`}
              >
              {isUser ? (
                /* --- USER MESSAGE CONTAINER WITH MICRO-ACTION TOOLBAR --- */
                <div className="user-bubble-wrapper">
                  <div
                    className={`message-bubble bubble-user ${
                      msg.isSteer ? 'is-steer-prompt' : ''
                    } ${editingId === msg.id ? 'is-editing' : ''}`}
                  >
                    {/* Steer Directive Indicator */}
                    {msg.isSteer && (
                      <div className="user-steer-badge" title="Steering directive sent mid-flight">
                        <DirectSend size={12} className="steer-badge-icon" />
                        <span>Steer Directive</span>
                      </div>
                    )}

                    {/* Attached User Images */}
                    {(() => {
                      const safeImages = (msg.images ?? []).filter((img) =>
                        isSafeImageDataUrl(img.preview_data_url),
                      );
                      if (safeImages.length === 0) return null;
                      return (
                        <div className="user-message-images" role="list" aria-label="Attached images">
                          {safeImages.map((img) => {
                            const label = img.name?.trim() || 'Attached image';
                            const dims =
                              img.width && img.height ? `${img.width}×${img.height}` : img.mime_type;
                            const caption = `${label} · ${dims}`;
                            return (
                              <div key={img.id} role="listitem" className="user-message-image-item">
                                <button
                                  type="button"
                                  className="user-message-image-card"
                                  onClick={() => setLightboxImage(img)}
                                  title={caption}
                                  aria-label={`View attached image ${label}`}
                                >
                                  <img
                                    className="user-message-image-thumb"
                                    src={img.preview_data_url}
                                    alt={label}
                                  />
                                  <span className="user-message-image-caption tabular-nums">
                                    {caption}
                                  </span>
                                </button>
                              </div>
                            );
                          })}
                        </div>
                      );
                    })()}

                    {/* Attached Context Mentions (@file, @skill, @browser, @console, @diff, @selection) */}
                    {msg.contextMentions && msg.contextMentions.length > 0 && (
                      <div className="user-message-mentions" role="list" aria-label="Attached context mentions">
                        {msg.contextMentions.map((mention, mIdx) => (
                          <span
                            key={`${mention.kind}:${mention.path ?? mention.label}:${mIdx}`}
                            className={`user-message-mention-chip kind-${mention.kind}`}
                            role="listitem"
                            title={mention.path || mention.metadata || mention.label}
                          >
                            <span className="user-message-mention-kind">{mention.kind}</span>
                            <span className="user-message-mention-label">{mention.label}</span>
                          </span>
                        ))}
                      </div>
                    )}

                    {/* Inline Edit Mode vs Display Mode */}
                    {editingId === msg.id ? (
                      <div className="user-prompt-edit-container">
                        <textarea
                          className="user-prompt-edit-textarea"
                          value={editBuffer}
                          onChange={(e) => setEditBuffer(e.target.value)}
                          onKeyDown={(e) => {
                            if (e.key === 'Enter' && !e.shiftKey) {
                              e.preventDefault();
                              if (editBuffer.trim()) {
                                agentStore.resubmitEditedPrompt(msg.id, editBuffer);
                                setEditingId(null);
                              }
                            } else if (e.key === 'Escape') {
                              e.preventDefault();
                              setEditingId(null);
                            }
                          }}
                          rows={Math.max(2, Math.min(8, editBuffer.split('\n').length))}
                          autoFocus
                          aria-label="Edit prompt input"
                        />
                        <div className="user-prompt-edit-actions">
                          <span className="user-prompt-edit-hint">Enter to resubmit · Esc to cancel</span>
                          <div className="edit-btn-group">
                            <button
                              type="button"
                              className="user-prompt-cancel-btn"
                              onClick={() => setEditingId(null)}
                            >
                              Cancel
                            </button>
                            <button
                              type="button"
                              className="user-prompt-submit-btn"
                              disabled={!editBuffer.trim()}
                              onClick={() => {
                                if (editBuffer.trim()) {
                                  agentStore.resubmitEditedPrompt(msg.id, editBuffer);
                                  setEditingId(null);
                                }
                              }}
                            >
                              Save &amp; Resubmit
                            </button>
                          </div>
                        </div>
                      </div>
                    ) : (
                      <>
                        <div className="message-text-content">
                          <p className="message-paragraph">{contentToShow}</p>
                        </div>
                        {msg.isEdited && (
                          <span className="user-msg-edited-indicator" title="This prompt was edited">
                            (edited)
                          </span>
                        )}
                      </>
                    )}
                  </div>

                  {/* Micro-Action Hover Toolbar (Copy, Rewind, Edit, Fork) */}
                  {editingId !== msg.id && (
                    <div className="user-prompt-action-toolbar" role="toolbar" aria-label="Prompt actions">
                      {/* Copy Button */}
                      <button
                        type="button"
                        className={`user-action-btn ${copiedId === msg.id ? 'is-copied' : ''}`}
                        onClick={async () => {
                          const ok = await agentStore.copyPrompt(msg.content);
                          if (ok) {
                            setCopiedId(msg.id);
                            setTimeout(() => setCopiedId(null), 1800);
                          }
                        }}
                        title={copiedId === msg.id ? 'Copied to clipboard!' : 'Copy prompt'}
                        aria-label={copiedId === msg.id ? 'Copied' : 'Copy prompt'}
                      >
                        {copiedId === msg.id ? (
                          <Check size={12} className="text-ok" />
                        ) : (
                          <Copy size={12} />
                        )}
                        <span className="btn-tooltip-label">
                          {copiedId === msg.id ? 'Copied!' : 'Copy'}
                        </span>
                      </button>

                      {/* Rewind Button */}
                      <button
                        type="button"
                        className="user-action-btn rewind-btn"
                        onClick={() => {
                          agentStore.rewindToPrompt(msg.id, true);
                        }}
                        title="Rewind conversation to this checkpoint (restores draft & rolls back turns)"
                        aria-label="Rewind here"
                      >
                        <UndoTurnGlyph size={12} />
                        <span className="btn-tooltip-label">Rewind</span>
                      </button>

                      {/* Edit Button */}
                      <button
                        type="button"
                        className="user-action-btn"
                        onClick={() => {
                          setEditingId(msg.id);
                          setEditBuffer(msg.content);
                        }}
                        title="Edit prompt & rerun"
                        aria-label="Edit prompt"
                      >
                        <Edit size={12} />
                        <span className="btn-tooltip-label">Edit</span>
                      </button>

                      {/* Retry Button: backend truncates the tail and re-dispatches */}
                      <button
                        type="button"
                        className="user-action-btn"
                        onClick={() => {
                          void agentStore.retryMessage(msg.id);
                        }}
                        title="Retry this prompt (removes the failed tail and re-sends once)"
                        aria-label="Retry from this prompt"
                      >
                        <ReapplyGlyph size={12} />
                        <span className="btn-tooltip-label">Retry</span>
                      </button>
                    </div>
                  )}
                </div>
              ) : (
                /* --- ASSISTANT MESSAGE CONTAINER --- */
                <div className="message-bubble bubble-assistant">
                  <div className="assistant-bubble-meta">
                    <BotAvatar
                      role="orchestrator"
                      status={msg.status === 'streaming' ? 'working' : 'default'}
                      size={16}
                      name="Skarn Coding Agent"
                    />
                    <span className="assistant-meta-label">Skarn Agent</span>
                    {msg.modelId && (
                      <span className="assistant-meta-model" title={msg.modelId}>
                        {shortModelSlug(msg.modelId)}
                      </span>
                    )}
                  </div>

                  {/* 1. Reasoning Accordion (Cursor/Windsurf parity) */}
                  {thoughtToShow && density !== 'summary' && (
                    <div className="message-thought-block">
                      <ReasoningAccordion
                        thought={thoughtToShow}
                        durationSeconds={msg.thoughtDurationSeconds}
                        isStreaming={msg.status === 'streaming'}
                        defaultExpanded={!contentToShow && !!thoughtToShow}
                        forceExpanded={density === 'verbose' ? true : undefined}
                      />
                    </div>
                  )}

                  {/* 2. Tool Execution Cards */}
                  {msg.toolCalls && msg.toolCalls.length > 0 && (
                    density === 'summary' ? (
                      <SummaryToolCallsBlock
                        toolCalls={msg.toolCalls}
                        decisionTracesByCallId={storeState.decisionTracesByCallId}
                      />
                    ) : density === 'verbose' ? (
                      <div className="message-tool-calls-stack">
                        {msg.toolCalls.map((tool) => (
                          <ToolCard key={tool.id} tool={tool} density="verbose" />
                        ))}
                      </div>
                    ) : (
                      <div className="message-tool-calls-stack">
                        {groupToolCallsForNormalDensity(
                          msg.toolCalls,
                          storeState.decisionTracesByCallId,
                        ).map((segment) =>
                          segment.kind === 'routine-group' ? (
                            <RoutineToolGroup key={segment.id} tools={segment.tools} />
                          ) : (
                            <ToolCard key={segment.tool.id} tool={segment.tool} density="normal" />
                          ),
                        )}
                      </div>
                    )
                  )}

                  {/* 3. Message Text Content or Streaming Indicator */}
                  {contentToShow ? (
                    <div className="assistant-content-wrap">
                      <MarkdownMessage content={contentToShow} />
                      {msg.status === 'error' && isAuthErrorForCta(msg.error ?? null, contentToShow) && (
                        <div className="feed-connect-key-row">
                          <button
                            type="button"
                            className="feed-connect-key-btn"
                            onClick={() => window.dispatchEvent(new CustomEvent('skarn:open-connect'))}
                          >
                            Configure API Key &amp; Provider
                          </button>
                        </div>
                      )}
                    </div>
                  ) : msg.status === 'streaming' ? (
                    <div className="agent-thinking-stream-indicator">
                      <span className="typing-dot" />
                      <span className="typing-dot" />
                      <span className="typing-dot" />
                    </div>
                  ) : msg.status === 'error' ? (
                    <div className="message-text-content">
                      <p className="message-paragraph text-error">
                        {msg.terminalError ||
                          msg.error?.message ||
                          'Encountered an issue executing request.'}
                      </p>
                      {isAuthErrorForCta(msg.error ?? null, msg.terminalError || msg.error?.message) && (
                        <div className="feed-connect-key-row">
                          <button
                            type="button"
                            className="feed-connect-key-btn"
                            onClick={() => window.dispatchEvent(new CustomEvent('skarn:open-connect'))}
                          >
                            Configure API Key &amp; Provider
                          </button>
                        </div>
                      )}
                    </div>
                  ) : !thoughtToShow ? (
                    <div className="message-text-content">
                      <p className="message-paragraph text-muted is-placeholder">
                        {msg.toolCalls && msg.toolCalls.length > 0 ? 'Executed tools successfully.' : 'Ready for your next instruction.'}
                      </p>
                    </div>
                  ) : null}

                  {/* 4. Per-turn Undo / Reapply checkpoint control */}
                  {msg.turnId && checkpointByTurnId.has(msg.turnId) && (() => {
                    const cp = checkpointByTurnId.get(msg.turnId)!;
                    const busy = storeState.checkpointBusyTurnId === cp.turn_id;
                    return (
                      <div className="turn-checkpoint-actions" data-testid={`turn-checkpoint-${cp.turn_id}`}>
                        <span className="turn-checkpoint-files tabular-nums">
                          <VerifiedCheckGlyph size={11} className="turn-checkpoint-check" aria-hidden="true" />
                          <span>
                            Turn {cp.turn_id} · {cp.files.length} {cp.files.length === 1 ? 'file' : 'files'}
                            {cp.undone ? ' · undone' : ''}
                          </span>
                        </span>
                        <div className="turn-checkpoint-buttons">
                          {cp.undone ? (
                            <button
                              type="button"
                              className="turn-checkpoint-btn"
                              disabled={busy || inFlight}
                              onClick={() => void agentStore.reapplyTurn(cp.turn_id)}
                            >
                              <ReapplyGlyph size={11} aria-hidden="true" />
                              <span>{busy ? 'Reapplying…' : 'Reapply'}</span>
                            </button>
                          ) : (
                            <button
                              type="button"
                              className="turn-checkpoint-btn"
                              disabled={busy || inFlight}
                              onClick={() => void agentStore.undoTurn(cp.turn_id)}
                            >
                              <UndoTurnGlyph size={11} aria-hidden="true" />
                              <span>{busy ? 'Undoing…' : 'Undo turn'}</span>
                            </button>
                          )}
                        </div>
                      </div>
                    );
                  })()}
                </div>
              )}
            </div>
            );
            const afterThis = buckets.get(index);
            if (afterThis) {
              for (const ev of afterThis) {
                timelineNodes.push(renderHandoff(ev, handoffSeq++));
              }
            }
          });

          return timelineNodes;
        })()}

        {/* Unattached Turn Checkpoints (e.g. restored from bootstrap) */}
        {unattachedCheckpoints.length > 0 && (
          <div className="turn-checkpoints-strip" aria-label="Turn Checkpoints">
            {unattachedCheckpoints.map((cp) => {
              const busy = storeState.checkpointBusyTurnId === cp.turn_id;
              return (
                <div
                  key={`${cp.session_id}:${cp.turn_id}`}
                  className="turn-checkpoint-actions"
                  data-testid={`turn-checkpoint-${cp.turn_id}`}
                >
                  <span className="turn-checkpoint-files tabular-nums">
                    <VerifiedCheckGlyph size={11} className="turn-checkpoint-check" aria-hidden="true" />
                    <span>
                      Turn {cp.turn_id} · {cp.files.map((f) => f.path).join(', ')}
                      {cp.undone ? ' (undone)' : ''}
                    </span>
                  </span>
                  <div className="turn-checkpoint-buttons">
                    {cp.undone ? (
                      <button
                        type="button"
                        className="turn-checkpoint-btn"
                        disabled={busy || inFlight}
                        onClick={() => void agentStore.reapplyTurn(cp.turn_id)}
                      >
                        <ReapplyGlyph size={11} aria-hidden="true" />
                        <span>{busy ? 'Reapplying…' : 'Reapply'}</span>
                      </button>
                    ) : (
                      <button
                        type="button"
                        className="turn-checkpoint-btn"
                        disabled={busy || inFlight}
                        onClick={() => void agentStore.undoTurn(cp.turn_id)}
                      >
                        <UndoTurnGlyph size={11} aria-hidden="true" />
                        <span>{busy ? 'Undoing…' : 'Undo turn'}</span>
                      </button>
                    )}
                  </div>
                </div>
              );
            })}
          </div>
        )}

        {/* Explicit CheckpointConflict Dialog on manual human edits */}
        {checkpointConflict && (
          <div
            className="checkpoint-conflict-dialog"
            role="alertdialog"
            aria-labelledby="checkpoint-conflict-title"
            data-testid="checkpoint-conflict-dialog"
          >
            <div className="checkpoint-conflict-header">
              <div className="checkpoint-conflict-title-wrap">
                <ProblemsDiagGlyph size={14} className="checkpoint-conflict-icon" aria-hidden="true" />
                <strong id="checkpoint-conflict-title">
                  {checkpointConflict.action === 'undo' ? 'Undo turn' : 'Reapply'} aborted — manual edits detected
                </strong>
              </div>
              <span className="checkpoint-conflict-tag">CheckpointConflict</span>
            </div>
            <p className="checkpoint-conflict-message">
              {checkpointConflict.message ||
                'All-or-nothing preflight halted before touching workspace files. Inspect buffer drift below:'}
            </p>
            {checkpointConflict.conflicts.length > 0 && (
              <div className="checkpoint-conflict-well">
                <div className="checkpoint-conflict-cols" aria-hidden="true">
                  <span>Drifted File Path</span>
                  <span>Preflight Reason</span>
                </div>
                <ul className="checkpoint-conflict-list">
                  {checkpointConflict.conflicts.map((conflict) => (
                    <li key={`${conflict.path}:${conflict.reason}`} className="checkpoint-conflict-item">
                      <span className="checkpoint-conflict-path">
                        <span className="checkpoint-conflict-file-icon">{conflictFileIcon(conflict.path)}</span>
                        <span>{conflict.path}</span>
                      </span>
                      <span className="checkpoint-conflict-reason">{conflict.reason}</span>
                    </li>
                  ))}
                </ul>
              </div>
            )}
            <div className="checkpoint-conflict-footer">
              <span className="checkpoint-conflict-meta tabular-nums">
                Turn {checkpointConflict.turnId} snapshot preserved · 0 bytes overwritten
              </span>
              <div className="checkpoint-conflict-actions">
                <button
                  type="button"
                  className="checkpoint-conflict-dismiss"
                  onClick={() => agentStore.dismissCheckpointConflict()}
                >
                  Dismiss
                </button>
              </div>
            </div>
          </div>
        )}

        {/* 4. Prompt Queue Tray (shows all queued instructions scheduled to run next) */}
        {activeQueue && activeQueue.length > 0 && (
          <div className="agent-prompt-queue-tray" aria-label="Prompt Queue">
            <div className="prompt-queue-header">
              <div className="queue-header-left">
                <span className="queue-pulse-dot" />
                <span className="queue-title">Prompt Queue</span>
                <span className="queue-count-badge tabular-nums">{activeQueue.length}</span>
              </div>
              <div className="queue-header-actions">
                <button
                  type="button"
                  className="queue-clear-btn"
                  onClick={() => agentStore.clearPromptQueue()}
                  title="Clear all queued prompts"
                >
                  Clear queue
                </button>
              </div>
            </div>
            <div className="prompt-queue-items-list">
              {activeQueue.map((item, index) => (
                <div key={item.id} className="prompt-queue-item-row">
                  <span className="queue-order-badge tabular-nums">#{index + 1}</span>
                  <span className="queue-item-text" title={item.text}>
                    {item.text}
                  </span>
                  <div className="queue-item-actions">
                    <button
                      type="button"
                      className="queue-action-btn steer-now-btn"
                      onClick={() => {
                        agentStore.removeQueuedPrompt(item.id);
                        agentStore.steerActiveTurn(item.text);
                      }}
                      title="Steer now (promote immediately as steering directive)"
                      aria-label="Steer now"
                    >
                      <DirectSend size={11} />
                      <span>Steer now</span>
                    </button>
                    <button
                      type="button"
                      className="queue-action-btn"
                      onClick={() => {
                        agentStore.removeQueuedPrompt(item.id);
                        if (typeof window !== 'undefined') {
                          window.dispatchEvent(
                            new CustomEvent('skarn:set-composer-draft', {
                              detail: { text: item.text, surface, sessionId: agentStore.getSnapshot().activeSessionId },
                            })
                          );
                        }
                      }}
                      title="Edit in composer"
                      aria-label="Edit in composer"
                    >
                      <Edit size={11} />
                    </button>
                    <button
                      type="button"
                      className="queue-action-btn remove-btn"
                      onClick={() => agentStore.removeQueuedPrompt(item.id)}
                      title="Remove from queue"
                      aria-label="Remove"
                    >
                      <X size={11} />
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}

        {/* 5. Active Status Line (when in flight) */}
        {inFlight && (
          <div className="agent-active-status-line">
            <div className="status-line-left">
              <ThinkingOrb state={thinkingState} size={20} />
              <BotAvatar role="orchestrator" status="working" size={20} name="Skarn Orchestrator" />
              <span className="status-text">{getStatusText()}</span>
            </div>
            <button
              type="button"
              className="status-stop-btn"
              onClick={() => agentStore.stopActiveTurn()}
              title="Stop execution (Esc)"
            >
              Stop
            </button>
          </div>
        )}

        {/* 5b. Active Session-Level Error Banner (only when not already anchored on tail row) */}
        {!inFlight &&
          storeState.lastError &&
          messages[messages.length - 1]?.status !== 'error' && (
            <div
              className="session-last-error-banner"
              role="alert"
              data-testid="session-last-error-banner"
            >
              <div className="session-last-error-main">
                <ProblemsDiagGlyph size={13} className="session-last-error-icon" aria-hidden="true" />
                <span className="session-last-error-message">{storeState.lastError.message}</span>
              </div>
              <div className="session-last-error-actions">
                {isAuthErrorForCta(storeState.lastError) && (
                  <button
                    type="button"
                    className="feed-connect-key-btn"
                    onClick={() => window.dispatchEvent(new CustomEvent('skarn:open-connect'))}
                  >
                    Configure API Key &amp; Provider
                  </button>
                )}
                <button
                  type="button"
                  className="session-last-error-dismiss"
                  onClick={() => agentStore.dismissLastError()}
                  aria-label="Dismiss error"
                  title="Dismiss error"
                >
                  <X size={12} aria-hidden="true" />
                </button>
              </div>
            </div>
          )}

        {/* 6. Turn Summary Footer (when done and tools ran) */}
        {!inFlight && metrics.activeToolsCount > 0 && (
          <div className="turn-summary-footer tabular-nums">
            <span>
              {metrics.activeToolsCount} tools · {metrics.approvedCount} approved ·{' '}
              {metrics.deniedCount} denied · {(metrics.totalTokens / 1000).toFixed(1)}k tokens · $
              {metrics.costUsd.toFixed(3)}
            </span>
          </div>
        )}

        <div ref={bottomRef} />
      </div>

      {showScrollToBottom && (
        <button
          type="button"
          className={`feed-scroll-to-bottom-btn${inFlight ? ' is-streaming' : ''}`}
          data-testid="scroll-to-bottom-btn"
          onClick={handleScrollToBottom}
          aria-label={inFlight ? 'Scroll to new output' : 'Scroll to bottom'}
          title={inFlight ? 'Jump to latest output' : 'Scroll to bottom'}
        >
          {inFlight && <span className="scroll-new-output-dot" aria-hidden="true" />}
          {inFlight && <span className="scroll-new-output-label">New output</span>}
          <ArrowDownGlyph size={14} aria-hidden="true" />
        </button>
      )}

      <ImageLightboxModal image={lightboxImage} onClose={() => setLightboxImage(null)} />
    </div>
  );
};
