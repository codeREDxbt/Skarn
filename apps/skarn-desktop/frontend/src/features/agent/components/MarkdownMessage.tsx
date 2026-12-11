// Skarn — Markdown Message & Code Block Parser
import React from 'react';
import { CodeBlock } from './CodeBlock';

export type MarkdownMessageProps = {
  content: string;
  className?: string;
  showStreamingCaret?: boolean;
};

type Block =
  | { type: 'text'; content: string }
  | { type: 'code'; code: string; language: string; title?: string };

type TableAlignment = 'left' | 'center' | 'right' | undefined;

type ListItem = {
  text: string;
  children: ListSegment[];
};

type ListSegment = {
  type: 'list';
  ordered: boolean;
  start: number;
  items: ListItem[];
};

type TextSegment =
  | { type: 'heading'; level: 1 | 2 | 3; text: string }
  | { type: 'hr' }
  | { type: 'blockquote'; segments: TextSegment[] }
  | ListSegment
  | {
      type: 'table';
      headers: string[];
      alignments: TableAlignment[];
      rows: string[][];
    }
  | { type: 'paragraph'; text: string };

const HEADING_RE = /^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$/;
const HR_RE = /^\s{0,3}([-*_])(?:\s*\1){2,}\s*$/;
const BLOCKQUOTE_RE = /^\s{0,3}>\s?(.*)$/;
const UNORDERED_LIST_RE = /^( *)([-*+])\s+(.*)$/;
const ORDERED_LIST_RE = /^( *)(\d+)\.\s+(.*)$/;

function parseFenceInfo(rawInfo: string): { language: string; title?: string } {
  const trimmed = rawInfo.trim();
  if (!trimmed) return { language: 'text' };

  const titleMatch = trimmed.match(/(?:^|\s)title=(?:"([^"]+)"|'([^']+)')/);
  const explicitTitle = titleMatch ? (titleMatch[1] ?? titleMatch[2] ?? '').trim() : '';
  const withoutTitleAttr = titleMatch
    ? `${trimmed.slice(0, titleMatch.index)}${trimmed.slice((titleMatch.index ?? 0) + titleMatch[0].length)}`.trim()
    : trimmed;

  if (!withoutTitleAttr) {
    return { language: 'text', ...(explicitTitle ? { title: explicitTitle } : {}) };
  }

  const [firstToken, ...restTokens] = withoutTitleAttr.split(/\s+/);
  let language = firstToken || 'text';
  let title = explicitTitle;

  if (!title && firstToken.includes(':')) {
    const colonIdx = firstToken.indexOf(':');
    const langPart = firstToken.slice(0, colonIdx).trim();
    const titlePart = firstToken.slice(colonIdx + 1).trim();
    if (langPart && titlePart) {
      language = langPart;
      title = titlePart;
    }
  } else if (!title && restTokens.length > 0) {
    title = restTokens.join(' ').trim();
  }

  return {
    language: language || 'text',
    ...(title ? { title } : {}),
  };
}

function parseBlocks(markdown: string): Block[] {
  if (!markdown) return [];

  const normalized = markdown.replace(/\r\n/g, '\n');
  const lines = normalized.split('\n');
  const blocks: Block[] = [];
  let textBuffer: string[] = [];

  let activeFenceChar: '`' | '~' | null = null;
  let activeFenceLength = 0;
  let activeFenceLang = 'text';
  let activeFenceTitle: string | undefined;
  let codeBuffer: string[] = [];

  const flushText = () => {
    const joined = textBuffer.join('\n');
    if (joined.trim()) {
      blocks.push({ type: 'text', content: joined });
    }
    textBuffer = [];
  };

  const flushCode = () => {
    blocks.push({
      type: 'code',
      language: activeFenceLang,
      ...(activeFenceTitle ? { title: activeFenceTitle } : {}),
      code: codeBuffer.join('\n'),
    });
    activeFenceChar = null;
    activeFenceLength = 0;
    activeFenceLang = 'text';
    activeFenceTitle = undefined;
    codeBuffer = [];
  };

  for (const line of lines) {
    if (!activeFenceChar) {
      const openMatch = line.match(/^\s{0,3}(`{3,}|~{3,})(.*)$/);
      if (openMatch) {
        const fence = openMatch[1];
        const fenceChar = fence[0] as '`' | '~';
        const info = openMatch[2] ?? '';
        // Backtick info strings cannot contain unescaped backticks (CommonMark §4.5);
        // otherwise it is inline code on a paragraph line, not an opening fence.
        if (fenceChar === '`' && info.includes('`')) {
          textBuffer.push(line);
          continue;
        }
        flushText();
        const parsedInfo = parseFenceInfo(info);
        activeFenceChar = fenceChar;
        activeFenceLength = fence.length;
        activeFenceLang = parsedInfo.language;
        activeFenceTitle = parsedInfo.title;
        codeBuffer = [];
        continue;
      }
      textBuffer.push(line);
    } else {
      const closeMatch = line.match(/^\s{0,3}(`{3,}|~{3,})\s*$/);
      if (
        closeMatch &&
        closeMatch[1][0] === activeFenceChar &&
        closeMatch[1].length >= activeFenceLength
      ) {
        flushCode();
        continue;
      }
      codeBuffer.push(line);
    }
  }

  if (activeFenceChar) {
    flushCode();
  }
  flushText();

  if (blocks.length === 0) {
    blocks.push({ type: 'text', content: markdown });
  }

  return blocks;
}

type ListMarker = {
  indent: number;
  ordered: boolean;
  start: number;
  content: string;
};

export function parseListMarker(line: string): ListMarker | null {
  if (HR_RE.test(line)) return null;
  const ul = line.match(UNORDERED_LIST_RE);
  if (ul) {
    return {
      indent: ul[1].length,
      ordered: false,
      start: 1,
      content: ul[3],
    };
  }
  const ol = line.match(ORDERED_LIST_RE);
  if (ol) {
    return {
      indent: ol[1].length,
      ordered: true,
      start: Number.parseInt(ol[2], 10) || 1,
      content: ol[3],
    };
  }
  return null;
}

function splitTableRow(line: string): string[] {
  let trimmed = line.trim();
  if (trimmed.startsWith('|')) trimmed = trimmed.slice(1);
  if (trimmed.endsWith('|') && !trimmed.endsWith('\\|')) trimmed = trimmed.slice(0, -1);

  const cells: string[] = [];
  let current = '';
  for (let i = 0; i < trimmed.length; i += 1) {
    const ch = trimmed[i]!;
    if (ch === '\\' && trimmed[i + 1] === '|') {
      current += '|';
      i += 1;
      continue;
    }
    if (ch === '|') {
      cells.push(current.trim());
      current = '';
      continue;
    }
    current += ch;
  }
  cells.push(current.trim());
  return cells;
}

function parseTableSeparator(line: string): TableAlignment[] | null {
  if (!line.includes('|') && !/^\s*:?-{3,}:?\s*$/.test(line)) {
    return null;
  }
  const cells = splitTableRow(line);
  if (cells.length === 0) return null;
  const alignments: TableAlignment[] = [];
  for (const cell of cells) {
    if (!/^:?-{3,}:?$/.test(cell)) return null;
    const left = cell.startsWith(':');
    const right = cell.endsWith(':');
    if (left && right) alignments.push('center');
    else if (right) alignments.push('right');
    else if (left) alignments.push('left');
    else alignments.push(undefined);
  }
  return alignments;
}

function normalizeRowCells(cells: string[], columnCount: number): string[] {
  if (cells.length === columnCount) return cells;
  if (cells.length > columnCount) return cells.slice(0, columnCount);
  return [...cells, ...Array.from({ length: columnCount - cells.length }, () => '')];
}

function isBlockStarter(line: string, nextLine?: string): boolean {
  if (HEADING_RE.test(line) || HR_RE.test(line) || BLOCKQUOTE_RE.test(line)) return true;
  if (parseListMarker(line) !== null) return true;
  if (nextLine !== undefined && line.includes('|') && parseTableSeparator(nextLine) !== null) {
    return true;
  }
  return false;
}

function nextNonBlankIndex(lines: readonly string[], from: number): number {
  let idx = from;
  while (idx < lines.length && !lines[idx]!.trim()) {
    idx += 1;
  }
  return idx;
}

function parseList(
  lines: readonly string[],
  startIndex: number,
  baseIndent: number,
): { segment: ListSegment; nextIndex: number } {
  const firstMarker = parseListMarker(lines[startIndex]!)!;
  const ordered = firstMarker.ordered;
  const start = firstMarker.start;
  const items: ListItem[] = [];
  let idx = startIndex;

  while (idx < lines.length) {
    if (!lines[idx]!.trim()) {
      const lookahead = nextNonBlankIndex(lines, idx + 1);
      if (lookahead >= lines.length) {
        idx = lookahead;
        break;
      }
      const nextMarker = parseListMarker(lines[lookahead]!);
      if (
        nextMarker &&
        nextMarker.indent >= baseIndent &&
        (nextMarker.indent > baseIndent || nextMarker.ordered === ordered)
      ) {
        idx = lookahead;
        continue;
      }
      break;
    }

    const marker = parseListMarker(lines[idx]!);
    if (!marker || marker.indent < baseIndent) {
      break;
    }
    if (marker.indent === baseIndent && marker.ordered !== ordered) {
      break;
    }

    const itemTextLines: string[] = [marker.content];
    const children: ListSegment[] = [];
    idx += 1;

    while (idx < lines.length) {
      const currentLine = lines[idx]!;
      if (!currentLine.trim()) {
        const lookahead = nextNonBlankIndex(lines, idx + 1);
        if (lookahead >= lines.length) {
          idx = lookahead;
          break;
        }
        const aheadMarker = parseListMarker(lines[lookahead]!);
        if (aheadMarker && aheadMarker.indent > baseIndent) {
          idx = lookahead;
          continue;
        }
        break;
      }

      const nextMarker = parseListMarker(currentLine);
      if (nextMarker) {
        if (nextMarker.indent > baseIndent) {
          const nested = parseList(lines, idx, nextMarker.indent);
          children.push(nested.segment);
          idx = nested.nextIndex;
          continue;
        }
        break;
      }

      if (isBlockStarter(currentLine, lines[idx + 1])) {
        break;
      }

      itemTextLines.push(currentLine.trim());
      idx += 1;
    }

    items.push({
      text: itemTextLines.join(' ').trim(),
      children,
    });
  }

  return {
    segment: { type: 'list', ordered, start, items },
    nextIndex: idx,
  };
}

function parseTextSegments(text: string): TextSegment[] {
  const lines = text.replace(/\r\n/g, '\n').split('\n');
  const segments: TextSegment[] = [];
  let paraLines: string[] = [];

  const flushPara = () => {
    const joined = paraLines.join('\n').trim();
    if (joined) {
      segments.push({ type: 'paragraph', text: joined });
    }
    paraLines = [];
  };

  let i = 0;
  while (i < lines.length) {
    const line = lines[i]!;

    if (!line.trim()) {
      flushPara();
      i += 1;
      continue;
    }

    const headingMatch = line.match(HEADING_RE);
    if (headingMatch) {
      flushPara();
      const level = Math.min(3, headingMatch[1].length) as 1 | 2 | 3;
      segments.push({ type: 'heading', level, text: headingMatch[2] });
      i += 1;
      continue;
    }

    // GFM table (header line + delimiter row)
    if (i + 1 < lines.length && line.includes('|')) {
      const alignments = parseTableSeparator(lines[i + 1]!);
      if (alignments) {
        const headers = normalizeRowCells(splitTableRow(line), alignments.length);
        flushPara();
        const rows: string[][] = [];
        i += 2;
        while (i < lines.length) {
          const rowLine = lines[i]!;
          if (!rowLine.trim() || !rowLine.includes('|') || isBlockStarter(rowLine, lines[i + 1])) {
            break;
          }
          rows.push(normalizeRowCells(splitTableRow(rowLine), headers.length));
          i += 1;
        }
        segments.push({ type: 'table', headers, alignments, rows });
        continue;
      }
    }

    if (HR_RE.test(line)) {
      flushPara();
      segments.push({ type: 'hr' });
      i += 1;
      continue;
    }

    if (BLOCKQUOTE_RE.test(line)) {
      flushPara();
      const quoteLines: string[] = [];
      while (i < lines.length) {
        const qMatch = lines[i]!.match(BLOCKQUOTE_RE);
        if (!qMatch) break;
        quoteLines.push(qMatch[1]);
        i += 1;
      }
      const innerSegments = parseTextSegments(quoteLines.join('\n'));
      segments.push({ type: 'blockquote', segments: innerSegments });
      continue;
    }

    const listMarker = parseListMarker(line);
    if (listMarker) {
      flushPara();
      const parsed = parseList(lines, i, listMarker.indent);
      segments.push(parsed.segment);
      i = parsed.nextIndex;
      continue;
    }

    paraLines.push(line);
    i += 1;
  }

  flushPara();
  return segments;
}

function renderFormattedInline(text: string): React.ReactNode {
  // Parse `inline code`, **bold**, *italic*, and safe [label](https?://...) links without disturbing code spans.
  const inlineRegex =
    /(`[^`\n]+`|\*\*[^*\n]+?\*\*|\*(?:[^\s*\n][^*\n]*?[^\s*\n]|[^\s*\n])\*|\[[^\]\n]+\]\(https?:\/\/[^\s)]+\))/g;
  const nodes: React.ReactNode[] = [];
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let keyIdx = 0;

  while ((match = inlineRegex.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index));
    }
    const token = match[0];
    if (token.startsWith('`') && token.endsWith('`') && token.length > 2) {
      nodes.push(
        <code key={`tok-${keyIdx++}`} className="inline-code-pill">
          {token.slice(1, -1)}
        </code>,
      );
    } else if (token.startsWith('**') && token.endsWith('**') && token.length > 4) {
      nodes.push(
        <strong key={`tok-${keyIdx++}`} className="message-bold">
          {token.slice(2, -2)}
        </strong>,
      );
    } else if (token.startsWith('*') && token.endsWith('*') && token.length > 2) {
      nodes.push(
        <em key={`tok-${keyIdx++}`} className="message-italic">
          {token.slice(1, -1)}
        </em>,
      );
    } else if (token.startsWith('[')) {
      const linkMatch = token.match(/^\[([^\]\n]+)\]\((https?:\/\/[^\s)]+)\)$/);
      if (linkMatch) {
        nodes.push(
          <a
            key={`tok-${keyIdx++}`}
            className="message-link"
            href={linkMatch[2]}
            target="_blank"
            rel="noopener noreferrer"
          >
            {linkMatch[1]}
          </a>,
        );
      } else {
        nodes.push(token);
      }
    } else {
      nodes.push(token);
    }
    lastIndex = match.index + token.length;
  }

  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex));
  }

  return nodes.length > 0 ? nodes : text;
}

const STREAMING_CARET_NODE = <span className="streaming-caret" aria-hidden="true" />;

function renderListSegment(
  segment: ListSegment,
  key: React.Key,
  showCaret = false,
): React.ReactNode {
  const Tag = segment.ordered ? 'ol' : 'ul';
  const lastItemIdx = segment.items.length - 1;
  return (
    <Tag
      key={key}
      className={`message-list ${segment.ordered ? 'message-list-ordered tabular-nums' : 'message-list-unordered'}`}
      start={segment.ordered && segment.start !== 1 ? segment.start : undefined}
    >
      {segment.items.map((item, idx) => {
        const isLastItem = showCaret && idx === lastItemIdx;
        const hasChildren = item.children.length > 0;
        const lastChildIdx = item.children.length - 1;
        return (
          <li key={idx} className="message-list-item">
            <span className="message-list-item-text">
              {renderFormattedInline(item.text)}
              {isLastItem && !hasChildren && STREAMING_CARET_NODE}
            </span>
            {item.children.map((child, childIdx) =>
              renderListSegment(
                child,
                `${idx}-${childIdx}`,
                isLastItem && childIdx === lastChildIdx,
              ),
            )}
          </li>
        );
      })}
    </Tag>
  );
}

function renderTextSegments(
  segments: readonly TextSegment[],
  showCaret = false,
): React.ReactNode {
  const lastIdx = segments.length - 1;
  return segments.map((seg, segIdx) => {
    const isLast = showCaret && segIdx === lastIdx;
    switch (seg.type) {
      case 'heading': {
        const Tag = (`h${seg.level}`) as 'h1' | 'h2' | 'h3';
        return (
          <Tag key={segIdx} className={`message-heading message-heading-${seg.level}`}>
            {renderFormattedInline(seg.text)}
            {isLast && STREAMING_CARET_NODE}
          </Tag>
        );
      }
      case 'hr':
        return (
          <React.Fragment key={segIdx}>
            <hr className="message-hr" />
            {isLast && STREAMING_CARET_NODE}
          </React.Fragment>
        );
      case 'blockquote':
        return (
          <blockquote key={segIdx} className="message-blockquote">
            {renderTextSegments(seg.segments, isLast)}
          </blockquote>
        );
      case 'list':
        return renderListSegment(seg, segIdx, isLast);
      case 'table':
        return (
          <React.Fragment key={segIdx}>
            <div className="message-table-wrap">
              <table className="message-table tabular-nums">
                <thead>
                  <tr>
                    {seg.headers.map((header, colIdx) => {
                      const align = seg.alignments[colIdx];
                      return (
                        <th
                          key={colIdx}
                          style={align ? { textAlign: align } : undefined}
                        >
                          {renderFormattedInline(header)}
                        </th>
                      );
                    })}
                  </tr>
                </thead>
                <tbody>
                  {seg.rows.map((row, rowIdx) => (
                    <tr key={rowIdx}>
                      {row.map((cell, colIdx) => {
                        const align = seg.alignments[colIdx];
                        return (
                          <td
                            key={colIdx}
                            style={align ? { textAlign: align } : undefined}
                          >
                            {renderFormattedInline(cell)}
                          </td>
                        );
                      })}
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
            {isLast && STREAMING_CARET_NODE}
          </React.Fragment>
        );
      case 'paragraph':
      default:
        return (
          <p key={segIdx} className="message-paragraph">
            {renderFormattedInline(seg.text)}
            {isLast && STREAMING_CARET_NODE}
          </p>
        );
    }
  });
}

export const MarkdownBlockNodes: React.FC<{
  content: string;
  showStreamingCaret?: boolean;
}> = ({ content, showStreamingCaret = false }) => {
  const blocks = parseBlocks(content);
  const lastBlockIdx = blocks.length - 1;

  return (
    <>
      {blocks.map((block, idx) => {
        const isLast = showStreamingCaret && idx === lastBlockIdx;
        if (block.type === 'code') {
          return (
            <React.Fragment key={idx}>
              <CodeBlock
                code={block.code}
                language={block.language}
                title={block.title}
              />
              {isLast && STREAMING_CARET_NODE}
            </React.Fragment>
          );
        }

        const segments = parseTextSegments(block.content);
        if (segments.length === 0) {
          return (
            <p key={idx} className="message-paragraph">
              {renderFormattedInline(block.content)}
              {isLast && STREAMING_CARET_NODE}
            </p>
          );
        }

        return <React.Fragment key={idx}>{renderTextSegments(segments, isLast)}</React.Fragment>;
      })}
    </>
  );
};

export const MarkdownMessage: React.FC<MarkdownMessageProps> = ({
  content,
  className = '',
  showStreamingCaret = false,
}) => {
  return (
    <div className={`message-text-content ${className}`}>
      <MarkdownBlockNodes content={content} showStreamingCaret={showStreamingCaret} />
    </div>
  );
};
