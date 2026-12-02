// Skarn — Markdown Message & Code Block Parser
import React from 'react';
import { CodeBlock } from './CodeBlock';

export type MarkdownMessageProps = {
  content: string;
  className?: string;
};

type Block =
  | { type: 'text'; content: string }
  | { type: 'code'; code: string; language: string; title?: string };

type TextSegment =
  | { type: 'heading'; level: 1 | 2 | 3; text: string }
  | { type: 'paragraph'; text: string };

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

  for (const line of lines) {
    const headingMatch = line.match(/^\s{0,3}(#{1,6})\s+(.+?)\s*#*\s*$/);
    if (headingMatch) {
      flushPara();
      const level = Math.min(3, headingMatch[1].length) as 1 | 2 | 3;
      segments.push({ type: 'heading', level, text: headingMatch[2] });
      continue;
    }

    if (!line.trim()) {
      flushPara();
      continue;
    }

    paraLines.push(line);
  }

  flushPara();
  return segments;
}

function renderFormattedInline(text: string): React.ReactNode {
  // Parse `inline code`, **bold**, and *italic* without disturbing code spans.
  const inlineRegex = /(`[^`\n]+`|\*\*[^*\n]+?\*\*|\*(?:[^\s*\n][^*\n]*?[^\s*\n]|[^\s*\n])\*)/g;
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

export const MarkdownMessage: React.FC<MarkdownMessageProps> = ({ content, className = '' }) => {
  const blocks = parseBlocks(content);

  return (
    <div className={`message-text-content ${className}`}>
      {blocks.map((block, idx) => {
        if (block.type === 'code') {
          return (
            <CodeBlock
              key={idx}
              code={block.code}
              language={block.language}
              title={block.title}
            />
          );
        }

        const segments = parseTextSegments(block.content);
        if (segments.length === 0) {
          return (
            <p key={idx} className="message-paragraph">
              {renderFormattedInline(block.content)}
            </p>
          );
        }

        return (
          <React.Fragment key={idx}>
            {segments.map((seg, segIdx) => {
              if (seg.type === 'heading') {
                const Tag = (`h${seg.level}`) as 'h1' | 'h2' | 'h3';
                return (
                  <Tag key={segIdx} className={`message-heading message-heading-${seg.level}`}>
                    {renderFormattedInline(seg.text)}
                  </Tag>
                );
              }
              return (
                <p key={segIdx} className="message-paragraph">
                  {renderFormattedInline(seg.text)}
                </p>
              );
            })}
          </React.Fragment>
        );
      })}
    </div>
  );
};
