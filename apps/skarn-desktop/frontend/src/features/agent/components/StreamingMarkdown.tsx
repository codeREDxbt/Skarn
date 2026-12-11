// Skarn Studio v3 — Block-Memoized Smooth Streaming Markdown Renderer
//
// Partitions streaming Markdown into:
// 1. Settled top-level blocks rendered via `React.memo` with stable keys so
//    completed paragraphs, headings, lists, tables, and closed 3/4-backtick
//    fences NEVER re-parse, flash, or lose horizontal scroll position.
// 2. One active trailing block driven by `useSmoothStreamText` with synthetic
//    balancing for unclosed fences / inline code and an inline mineral caret.
import React, { useMemo } from 'react';
import { useSmoothStreamText } from '../hooks/useSmoothStreamText';
import { MarkdownBlockNodes, parseListMarker } from './MarkdownMessage';

export type TopLevelMarkdownBlock = {
  id: string;
  raw: string;
  kind: 'code' | 'prose';
  closed: boolean;
};

const HEADING_LINE_RE = /^\s{0,3}#{1,6}\s+.+$/;
const HR_LINE_RE = /^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/;

function nextNonBlankLine(lines: readonly string[], startIndex: number): string | undefined {
  for (let i = startIndex; i < lines.length; i += 1) {
    if (lines[i]!.trim()) return lines[i];
  }
  return undefined;
}

/**
 * Partition Markdown into top-level blocks while preserving nested 3- and
 * 4-backtick fences (and `~~~` fences) intact.
 */
export function partitionMarkdownBlocks(
  markdown: string,
  isStreaming: boolean,
): {
  settled: TopLevelMarkdownBlock[];
  trailing: TopLevelMarkdownBlock | null;
} {
  if (!markdown) {
    return { settled: [], trailing: null };
  }

  const normalized = markdown.replace(/\r\n/g, '\n');
  const lines = normalized.split('\n');
  const blocks: TopLevelMarkdownBlock[] = [];

  let proseLines: string[] = [];
  let activeFence: { char: '`' | '~'; length: number } | null = null;
  let fenceLines: string[] = [];

  const flushProse = (closed: boolean) => {
    const raw = proseLines.join('\n');
    if (raw.trim()) {
      blocks.push({
        id: `block-${blocks.length}`,
        raw,
        kind: 'prose',
        closed,
      });
    }
    proseLines = [];
  };

  const flushFence = (closed: boolean) => {
    blocks.push({
      id: `block-${blocks.length}`,
      raw: fenceLines.join('\n'),
      kind: 'code',
      closed,
    });
    activeFence = null;
    fenceLines = [];
  };

  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    if (!activeFence) {
      const openMatch = line.match(/^\s{0,3}(`{3,}|~{3,})(.*)$/);
      if (openMatch) {
        const fence = openMatch[1]!;
        const fenceChar = fence[0] as '`' | '~';
        const info = openMatch[2] ?? '';
        if (!(fenceChar === '`' && info.includes('`'))) {
          flushProse(true);
          activeFence = { char: fenceChar, length: fence.length };
          fenceLines = [line];
          continue;
        }
      }

      if (!line.trim()) {
        if (proseLines.length > 0) {
          const firstNonBlank = proseLines.find((l) => l.trim().length > 0) ?? '';
          const inList = parseListMarker(firstNonBlank) !== null;
          const ahead = nextNonBlankLine(lines, i + 1);
          if (inList && ahead !== undefined && parseListMarker(ahead) !== null) {
            proseLines.push(line);
            continue;
          }
          flushProse(true);
        }
        continue;
      }

      if (proseLines.length > 0) {
        const prev = proseLines[proseLines.length - 1]!;
        if (HEADING_LINE_RE.test(prev) || HR_LINE_RE.test(prev)) {
          flushProse(true);
        } else if (HEADING_LINE_RE.test(line) || HR_LINE_RE.test(line)) {
          flushProse(true);
        }
      }

      proseLines.push(line);
    } else {
      fenceLines.push(line);
      const closeMatch = line.match(/^\s{0,3}(`{3,}|~{3,})\s*$/);
      if (
        closeMatch &&
        closeMatch[1]![0] === activeFence.char &&
        closeMatch[1]!.length >= activeFence.length
      ) {
        flushFence(true);
      }
    }
  }

  if (activeFence) {
    flushFence(false);
  }
  if (proseLines.length > 0) {
    flushProse(!isStreaming);
  }

  if (blocks.length === 0) {
    return {
      settled: [],
      trailing: { id: 'block-0', raw: markdown, kind: 'prose', closed: !isStreaming },
    };
  }

  if (!isStreaming) {
    return { settled: blocks, trailing: null };
  }

  return {
    settled: blocks.slice(0, -1),
    trailing: blocks[blocks.length - 1]!,
  };
}

/**
 * Synthetically balance unclosed fenced code blocks (3- or 4-backtick, or tilde)
 * and unclosed inline code backticks in the trailing streaming block so code stays
 * rendered cleanly inside its container while tokens arrive.
 */
export function balanceTrailingMarkdown(raw: string): string {
  if (!raw) return raw;
  const normalized = raw.replace(/\r\n/g, '\n');
  const lines = normalized.split('\n');

  let openFence: { char: '`' | '~'; length: number } | null = null;
  for (const line of lines) {
    if (!openFence) {
      const openMatch = line.match(/^\s{0,3}(`{3,}|~{3,})(.*)$/);
      if (openMatch) {
        const fence = openMatch[1]!;
        const fenceChar = fence[0] as '`' | '~';
        const info = openMatch[2] ?? '';
        if (!(fenceChar === '`' && info.includes('`'))) {
          openFence = { char: fenceChar, length: fence.length };
        }
      }
    } else {
      const closeMatch = line.match(/^\s{0,3}(`{3,}|~{3,})\s*$/);
      if (
        closeMatch &&
        closeMatch[1]![0] === openFence.char &&
        closeMatch[1]!.length >= openFence.length
      ) {
        openFence = null;
      }
    }
  }

  if (openFence) {
    return `${normalized}\n${openFence.char.repeat(openFence.length)}`;
  }

  // Balance unclosed inline backtick spans on the last line so inline code
  // pills do not jump visually between opening and closing backticks.
  const lastLineIdx = lines.length - 1;
  const lastLine = lines[lastLineIdx] ?? '';
  let inBacktickSpan: number | null = null;
  let i = 0;
  while (i < lastLine.length) {
    if (lastLine[i] === '`') {
      let run = 1;
      while (i + run < lastLine.length && lastLine[i + run] === '`') {
        run += 1;
      }
      if (inBacktickSpan === null) {
        inBacktickSpan = run;
      } else if (inBacktickSpan === run) {
        inBacktickSpan = null;
      }
      i += run;
    } else {
      i += 1;
    }
  }

  if (inBacktickSpan !== null && !lastLine.endsWith('\\')) {
    return `${normalized}${'`'.repeat(inBacktickSpan)}`;
  }

  return raw;
}

export type SettledBlockRendererProps = {
  raw: string;
  onRenderCount?: () => void;
};

export const SettledMarkdownBlock: React.FC<SettledBlockRendererProps> = React.memo(
  ({ raw, onRenderCount }) => {
    onRenderCount?.();
    return <MarkdownBlockNodes content={raw} />;
  },
  (prev, next) => prev.raw === next.raw,
);
SettledMarkdownBlock.displayName = 'SettledMarkdownBlock';

export type StreamingMarkdownProps = {
  content: string;
  isStreaming: boolean;
  className?: string;
  onSettledBlockRender?: (blockId: string) => void;
};

export const StreamingMarkdown: React.FC<StreamingMarkdownProps> = ({
  content,
  isStreaming,
  className = '',
  onSettledBlockRender,
}) => {
  const smoothed = useSmoothStreamText(content, isStreaming);

  const { settled, trailing } = useMemo(
    () => partitionMarkdownBlocks(smoothed, isStreaming),
    [smoothed, isStreaming],
  );

  const balancedTrailing = useMemo(
    () => (trailing ? balanceTrailingMarkdown(trailing.raw) : ''),
    [trailing],
  );

  return (
    <div
      className={`message-text-content${isStreaming ? ' is-streaming-markdown' : ''}${className ? ` ${className}` : ''}`}
    >
      {settled.map((block) => (
        <SettledMarkdownBlock
          key={block.id}
          raw={block.raw}
          onRenderCount={
            onSettledBlockRender ? () => onSettledBlockRender(block.id) : undefined
          }
        />
      ))}
      {trailing && (
        <div
          key={trailing.id}
          className="streaming-trailing-block"
          data-testid="streaming-trailing-block"
        >
          <MarkdownBlockNodes
            content={balancedTrailing}
            showStreamingCaret={isStreaming}
          />
        </div>
      )}
    </div>
  );
};
