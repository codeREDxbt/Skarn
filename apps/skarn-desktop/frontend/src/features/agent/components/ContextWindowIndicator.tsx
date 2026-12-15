// Skarn Studio v3 — Claude Code-Style Context Window Indicator
//
// Compact radial ring + tabular percentage in the Composer footer, with a
// viewport-clamped popover showing token breakdown and 1-click compaction.
import React, { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { ContextWindowUsageDto } from '../../../bridge/bridge';
import { computeClampedPopoverPosition, type ClampedPopoverStyle } from './popover-clamp';
import './context-window-indicator.css';

export type ContextThresholdTone = 'neutral' | 'warn' | 'danger';

export type ContextWindowIndicatorProps = {
  usage: ContextWindowUsageDto | null;
  fallbackContextWindow?: number | null;
  modelLabel?: string | null;
  inFlight?: boolean;
  onCompact?: () => Promise<unknown> | void;
  compactDisabled?: boolean;
};

export function formatCompactTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) return '0';
  if (tokens < 1_000) return `${Math.round(tokens)}`;
  if (tokens < 100_000) {
    return `${(tokens / 1_000).toFixed(1).replace(/\.0$/, '')}k`;
  }
  if (tokens < 1_000_000) {
    return `${Math.round(tokens / 1_000)}k`;
  }
  return `${(tokens / 1_000_000).toFixed(2).replace(/\.?0+$/, '')}M`;
}

export function contextThresholdTone(
  usedTokens: number,
  contextWindow: number,
  compactionThresholdRatio = 0.85,
): ContextThresholdTone {
  if (!Number.isFinite(contextWindow) || contextWindow <= 0) return 'neutral';
  const ratio = usedTokens / contextWindow;
  const dangerAt =
    Number.isFinite(compactionThresholdRatio) && compactionThresholdRatio > 0
      ? compactionThresholdRatio
      : 0.85;
  if (ratio >= dangerAt) return 'danger';
  if (ratio >= 0.7) return 'warn';
  return 'neutral';
}

const DEFAULT_FALLBACK_CONTEXT_WINDOW = 128_000;
const RING_RADIUS = 5.25;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

export const ContextWindowIndicator: React.FC<ContextWindowIndicatorProps> = ({
  usage,
  fallbackContextWindow,
  modelLabel,
  inFlight = false,
  onCompact,
  compactDisabled,
}) => {
  const [open, setOpen] = useState(false);
  const [compacting, setCompacting] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const [popoverPos, setPopoverPos] = useState<ClampedPopoverStyle | null>(null);

  const updatePosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === 'undefined') return;
    const triggerRect = triggerEl.getBoundingClientRect();
    const popRect = popoverRef.current?.getBoundingClientRect();
    const maxW = Math.min(300, Math.max(0, window.innerWidth - 16));
    const popWidth = popRect && popRect.width > 0 ? Math.min(popRect.width, maxW) : maxW;
    const popHeight = popRect && popRect.height > 0 ? popRect.height : 270;
    setPopoverPos(
      computeClampedPopoverPosition(
        triggerRect,
        { width: popWidth, height: popHeight },
        { width: window.innerWidth, height: window.innerHeight },
        {
          preferredPlacement: 'up',
          align: 'right',
          maxWidthCap: 300,
          margin: 8,
          gap: 6,
        },
      ),
    );
  }, []);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      const inRoot = rootRef.current?.contains(target) ?? false;
      const inPopover = popoverRef.current?.contains(target) ?? false;
      if (!inRoot && !inPopover) {
        setOpen(false);
      }
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [open]);

  const resolvedFallbackWindow =
    typeof fallbackContextWindow === 'number' &&
    Number.isFinite(fallbackContextWindow) &&
    fallbackContextWindow > 0
      ? fallbackContextWindow
      : DEFAULT_FALLBACK_CONTEXT_WINDOW;
  const resolvedUsage: ContextWindowUsageDto =
    usage && usage.context_window > 0
      ? usage
      : {
          used_tokens: Math.max(0, usage?.used_tokens ?? 0),
          context_window: resolvedFallbackWindow,
          compaction_threshold_ratio:
            usage &&
            Number.isFinite(usage.compaction_threshold_ratio) &&
            usage.compaction_threshold_ratio > 0
              ? usage.compaction_threshold_ratio
              : 0.85,
          system_and_tools_tokens: Math.max(0, usage?.system_and_tools_tokens ?? 0),
          messages_tokens: Math.max(0, usage?.messages_tokens ?? 0),
          attachments_tokens: Math.max(0, usage?.attachments_tokens ?? 0),
          is_estimated: true,
        };

  useLayoutEffect(() => {
    if (!open) {
      setPopoverPos(null);
      return;
    }
    updatePosition();
    const handleReclamp = () => updatePosition();
    window.addEventListener('resize', handleReclamp);
    window.addEventListener('scroll', handleReclamp, true);
    return () => {
      window.removeEventListener('resize', handleReclamp);
      window.removeEventListener('scroll', handleReclamp, true);
    };
  }, [open, updatePosition, resolvedUsage.used_tokens, resolvedUsage.context_window]);

  const contextWindow = Math.max(1, resolvedUsage.context_window);
  const usedTokens = Math.max(0, resolvedUsage.used_tokens);
  const thresholdRatio =
    Number.isFinite(resolvedUsage.compaction_threshold_ratio) &&
    resolvedUsage.compaction_threshold_ratio > 0
      ? resolvedUsage.compaction_threshold_ratio
      : 0.85;
  const rawRatio = usedTokens / contextWindow;
  const clampedRatio = Math.max(0, Math.min(1, rawRatio));
  const rawPct = rawRatio * 100;
  const roundedPct = Math.round(rawPct);
  const precisePct = rawPct.toFixed(1).replace(/\.0$/, '');
  const tone = contextThresholdTone(usedTokens, contextWindow, thresholdRatio);
  const dashOffset = RING_CIRCUMFERENCE * (1 - clampedRatio);

  const approxPrefix = resolvedUsage.is_estimated ? '~' : '';
  const usedLabel = `${approxPrefix}${formatCompactTokens(usedTokens)}`;
  const windowLabel = formatCompactTokens(contextWindow);
  const headerSummary = `${usedLabel} / ${windowLabel} · ${precisePct}%`;

  const systemTokens = Math.max(0, resolvedUsage.system_and_tools_tokens);
  const messagesTokens = Math.max(0, resolvedUsage.messages_tokens);
  const attachmentsTokens = Math.max(0, resolvedUsage.attachments_tokens);
  const autoCompactAtTokens = Math.round(contextWindow * thresholdRatio);
  const autoCompactBufferTokens = Math.max(0, contextWindow - autoCompactAtTokens);
  const freeSpaceTokens = Math.max(0, contextWindow - usedTokens);
  const thresholdPctLabel = Math.round(thresholdRatio * 100);

  const sysWidthPct = Math.min(100, (systemTokens / contextWindow) * 100);
  const msgWidthPct = Math.min(Math.max(0, 100 - sysWidthPct), (messagesTokens / contextWindow) * 100);
  const attachWidthPct = Math.min(
    Math.max(0, 100 - sysWidthPct - msgWidthPct),
    (attachmentsTokens / contextWindow) * 100,
  );
  const bufferWidthPct = Math.min(100, Math.max(0, (1 - thresholdRatio) * 100));

  const isTrivialUsage = usedTokens === 0 || (messagesTokens === 0 && attachmentsTokens === 0);
  const isCompactDisabled = Boolean(compactDisabled || inFlight || compacting || isTrivialUsage || !onCompact);

  const handleCompact = async () => {
    if (isCompactDisabled || !onCompact) return;
    setCompacting(true);
    try {
      await onCompact();
      setOpen(false);
    } finally {
      setCompacting(false);
    }
  };

  const fallbackMaxW =
    typeof window !== 'undefined' ? Math.min(300, Math.max(0, window.innerWidth - 16)) : 300;
  const popoverStyle: React.CSSProperties = popoverPos
    ? {
        position: 'fixed',
        left: `${popoverPos.left}px`,
        top: `${popoverPos.top}px`,
        maxWidth: `${popoverPos.maxWidth}px`,
        maxHeight: `${popoverPos.maxHeight}px`,
      }
    : {
        position: 'fixed',
        left: '8px',
        top: '8px',
        maxWidth: `${fallbackMaxW}px`,
      };

  const handleKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'Escape' && open) {
      event.preventDefault();
      event.stopPropagation();
      setOpen(false);
      triggerRef.current?.focus();
    }
  };

  const popoverNode = open ? (
    <div
      ref={popoverRef}
      style={popoverStyle}
      className="context-indicator-popover"
      role="dialog"
      aria-label="Context Window"
      data-testid="context-window-popover"
      onKeyDown={handleKeyDown}
    >
      <div className="context-popover-header">
        <div className="context-popover-title-row">
          <span className="context-popover-title">Context Window</span>
          <span className={`context-popover-count tabular-nums tone-${tone}`} data-testid="context-popover-count">
            {headerSummary}
          </span>
        </div>
        {modelLabel && (
          <div className="context-popover-model" title={modelLabel}>
            {modelLabel}
          </div>
        )}
      </div>

      <div className="context-segmented-bar" aria-hidden="true">
        <div
          className="context-bar-seg is-system"
          style={{ width: `${sysWidthPct.toFixed(2)}%` }}
        />
        <div
          className="context-bar-seg is-messages"
          style={{ width: `${msgWidthPct.toFixed(2)}%` }}
        />
        <div
          className="context-bar-seg is-attachments"
          style={{ width: `${attachWidthPct.toFixed(2)}%` }}
        />
        <div
          className="context-bar-buffer"
          style={{ width: `${bufferWidthPct.toFixed(2)}%` }}
        />
      </div>

      <div className="context-breakdown-list" role="list" aria-label="Context token breakdown">
        <div className="context-breakdown-row" role="listitem">
          <span className="context-row-label">
            <span className="context-swatch is-system" aria-hidden="true" />
            <span>System &amp; tools</span>
          </span>
          <span className="context-row-value tabular-nums">{formatCompactTokens(systemTokens)}</span>
        </div>
        <div className="context-breakdown-row" role="listitem">
          <span className="context-row-label">
            <span className="context-swatch is-messages" aria-hidden="true" />
            <span>Messages</span>
          </span>
          <span className="context-row-value tabular-nums">{formatCompactTokens(messagesTokens)}</span>
        </div>
        <div className="context-breakdown-row" role="listitem">
          <span className="context-row-label">
            <span className="context-swatch is-attachments" aria-hidden="true" />
            <span>Attachments</span>
          </span>
          <span className="context-row-value tabular-nums">{formatCompactTokens(attachmentsTokens)}</span>
        </div>
        <div className="context-breakdown-row" role="listitem">
          <span className="context-row-label">
            <span className="context-swatch is-buffer" aria-hidden="true" />
            <span>Auto-compact buffer</span>
          </span>
          <span className="context-row-value tabular-nums">{formatCompactTokens(autoCompactBufferTokens)}</span>
        </div>
        <div className="context-breakdown-row" role="listitem">
          <span className="context-row-label">
            <span className="context-swatch is-free" aria-hidden="true" />
            <span>Free space</span>
          </span>
          <span className="context-row-value tabular-nums">{formatCompactTokens(freeSpaceTokens)}</span>
        </div>
      </div>

      <div className="context-popover-footer">
        <span className="context-popover-note tabular-nums">
          Auto-compacts at {thresholdPctLabel}%
        </span>
        <button
          type="button"
          className="context-compact-btn"
          disabled={isCompactDisabled}
          onClick={() => void handleCompact()}
        >
          {compacting ? 'Compacting…' : 'Compact context'}
        </button>
      </div>
    </div>
  ) : null;

  return (
    <div ref={rootRef} className="context-indicator-root" onKeyDown={handleKeyDown}>
      <button
        ref={triggerRef}
        type="button"
        className={`context-indicator-trigger tone-${tone}${open ? ' is-open' : ''}`}
        data-testid="context-window-trigger"
        data-tone={tone}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={`Context window: ${headerSummary}`}
        title={`Context window: ${headerSummary} (${resolvedUsage.is_estimated ? 'estimated' : 'reported'})`}
        onClick={() => setOpen((cur) => !cur)}
      >
        <svg
          className="context-indicator-ring"
          width="14"
          height="14"
          viewBox="0 0 14 14"
          aria-hidden="true"
        >
          <circle
            className="context-ring-track"
            cx="7"
            cy="7"
            r={RING_RADIUS}
            fill="none"
            strokeWidth="1.5"
          />
          <circle
            className="context-ring-progress"
            cx="7"
            cy="7"
            r={RING_RADIUS}
            fill="none"
            strokeWidth="1.5"
            strokeLinecap="round"
            strokeDasharray={RING_CIRCUMFERENCE}
            strokeDashoffset={dashOffset}
            transform="rotate(-90 7 7)"
          />
        </svg>
        <span className="context-indicator-pct tabular-nums">{roundedPct}%</span>
      </button>

      {popoverNode && (typeof document !== 'undefined' ? createPortal(popoverNode, document.body) : popoverNode)}
    </div>
  );
};
