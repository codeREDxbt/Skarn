// Skarn — Premium AI IDE Code Block (Cursor/Windsurf parity)
//
// Features:
// - Header bar with language badge (e.g. RUST, TYPESCRIPT)
// - Copy button with smooth checkmark transition
// - "Apply to Editor" button with custom event dispatch & feedback
// - Line numbers with faint styling
// - Clean syntax colors (monochrome/syntax palette tokens)
import React, { useEffect, useRef, useState } from 'react';
import { Copy, Check, Code2, Sparkles } from '../../../components/icons';

export type CodeBlockProps = {
  code: string;
  language?: string;
  title?: string;
  showLineNumbers?: boolean;
};

async function copyTextWithFallback(text: string): Promise<boolean> {
  if (typeof navigator !== 'undefined' && navigator.clipboard?.writeText) {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      // Fall through to legacy textarea selection for WebView2 / non-secure frames.
    }
  }

  if (typeof document === 'undefined' || !document.body) {
    return false;
  }

  const textarea = document.createElement('textarea');
  textarea.value = text;
  textarea.setAttribute('readonly', '');
  textarea.style.position = 'fixed';
  textarea.style.left = '-9999px';
  textarea.style.top = '0';
  textarea.style.opacity = '0';
  document.body.appendChild(textarea);

  let ok = false;
  try {
    textarea.focus();
    textarea.select();
    ok = typeof document.execCommand === 'function' ? document.execCommand('copy') : false;
  } catch {
    ok = false;
  } finally {
    document.body.removeChild(textarea);
  }
  return ok;
}

// Lightweight tokenizer for syntax highlighting without external heavy dependencies
function highlightLine(line: string): React.ReactNode {
  if (!line) return <span>&nbsp;</span>;

  // Single-line comments (// or #)
  const commentMatch = line.match(/^(\s*)((\/\/|#).*)$/);
  if (commentMatch) {
    return (
      <>
        <span>{commentMatch[1]}</span>
        <span className="syn-comment">{commentMatch[2]}</span>
      </>
    );
  }

  // Tokenize words, strings, numbers, punctuation
  const tokenRegex = /(".*?"|'.*?'|`.*?`|\b(?:fn|function|pub|struct|impl|enum|type|interface|class|let|const|var|return|if|else|match|for|while|async|await|import|export|from|use|mod|crate|mut|true|false|null|undefined|self|None|Some|Ok|Err)\b|\b(?:String|str|bool|u8|u16|u32|u64|usize|i32|i64|f32|f64|Option|Result|Vec|Promise|Record|Array|Map|Set|number|boolean|any|void)\b|\b\d+(?:\.\d+)?\b|[{}()[\];,.:]|=>|->|::|\S+|\s+)/g;

  const tokens: React.ReactNode[] = [];
  let match: RegExpExecArray | null;
  let idx = 0;

  const keywords = new Set([
    'fn', 'function', 'pub', 'struct', 'impl', 'enum', 'type', 'interface',
    'class', 'let', 'const', 'var', 'return', 'if', 'else', 'match', 'for',
    'while', 'async', 'await', 'import', 'export', 'from', 'use', 'mod',
    'crate', 'mut', 'self', 'def',
  ]);

  const constants = new Set(['true', 'false', 'null', 'undefined', 'None', 'Some', 'Ok', 'Err']);

  const types = new Set([
    'String', 'str', 'bool', 'u8', 'u16', 'u32', 'u64', 'usize', 'i32', 'i64',
    'f32', 'f64', 'Option', 'Result', 'Vec', 'Promise', 'Record', 'Array',
    'Map', 'Set', 'number', 'boolean', 'any', 'void',
  ]);

  while ((match = tokenRegex.exec(line)) !== null) {
    const text = match[0];
    const key = `token-${idx++}`;

    if (text.startsWith('"') || text.startsWith("'") || text.startsWith('`')) {
      tokens.push(<span key={key} className="syn-string">{text}</span>);
    } else if (keywords.has(text)) {
      tokens.push(<span key={key} className="syn-keyword">{text}</span>);
    } else if (constants.has(text)) {
      tokens.push(<span key={key} className="syn-const">{text}</span>);
    } else if (types.has(text)) {
      tokens.push(<span key={key} className="syn-type">{text}</span>);
    } else if (/^\d+(\.\d+)?$/.test(text)) {
      tokens.push(<span key={key} className="syn-number">{text}</span>);
    } else if (/^[{}()[\];,.:]$/.test(text)) {
      tokens.push(<span key={key} className="syn-punct">{text}</span>);
    } else {
      tokens.push(<span key={key}>{text}</span>);
    }
  }

  return tokens.length > 0 ? tokens : line;
}

export const CodeBlock: React.FC<CodeBlockProps> = ({
  code,
  language = 'TEXT',
  title,
  showLineNumbers = true,
}) => {
  const [copied, setCopied] = useState(false);
  const [applied, setApplied] = useState(false);
  const [wrapped, setWrapped] = useState(false);
  const copyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const applyTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
      if (applyTimerRef.current) clearTimeout(applyTimerRef.current);
    };
  }, []);

  const cleanLang = (language || 'CODE').toUpperCase().trim();
  const cleanTitle = title?.trim() || '';
  const trimmedCode = code.replace(/\r\n/g, '\n').replace(/^\n+|\n+$/g, '');
  const lines = trimmedCode.split('\n');

  const handleCopy = async () => {
    const ok = await copyTextWithFallback(trimmedCode);
    setCopied(ok);
    if (copyTimerRef.current) clearTimeout(copyTimerRef.current);
    if (ok) {
      copyTimerRef.current = setTimeout(() => setCopied(false), 1800);
    }
  };

  const handleApply = () => {
    if (typeof window !== 'undefined') {
      window.dispatchEvent(
        new CustomEvent('skarn:apply-code', {
          detail: { code: trimmedCode, language: cleanLang.toLowerCase(), title: cleanTitle || undefined },
        })
      );
    }
    setApplied(true);
    if (applyTimerRef.current) clearTimeout(applyTimerRef.current);
    applyTimerRef.current = setTimeout(() => setApplied(false), 2000);
  };

  return (
    <div className={`skarn-code-block-root${wrapped ? ' is-wrapped' : ''}`}>
      {/* Code Header Bar */}
      <div className="code-block-header">
        <div className="code-header-left">
          <Code2 size={12} className="code-lang-icon" />
          <span className="code-lang-badge">{cleanLang}</span>
          {cleanTitle && (
            <span className="code-title-badge" title={cleanTitle}>
              {cleanTitle}
            </span>
          )}
          <span className="code-line-count-badge tabular-nums">
            {lines.length} {lines.length === 1 ? 'line' : 'lines'}
          </span>
        </div>

        <div className="code-header-actions">
          {/* Wrap / No wrap Toggle */}
          <button
            type="button"
            className={`code-action-btn wrap-btn${wrapped ? ' is-active' : ''}`}
            onClick={() => setWrapped((prev) => !prev)}
            aria-pressed={wrapped}
            title={wrapped ? 'Disable line wrapping' : 'Wrap long lines'}
            aria-label={wrapped ? 'No wrap' : 'Wrap'}
          >
            <span>{wrapped ? 'No wrap' : 'Wrap'}</span>
          </button>

          {/* Apply to Editor Button */}
          <button
            type="button"
            className={`code-action-btn apply-btn ${applied ? 'is-applied' : ''}`}
            onClick={handleApply}
            title="Apply this snippet directly to active editor"
            aria-label="Apply to Editor"
          >
            {applied ? <Check size={11} className="text-ok" /> : <Sparkles size={11} />}
            <span>{applied ? 'Applied' : 'Apply to Editor'}</span>
          </button>

          {/* Copy Button */}
          <button
            type="button"
            className={`code-action-btn copy-btn ${copied ? 'is-copied' : ''}`}
            onClick={handleCopy}
            title={copied ? 'Copied code to clipboard!' : 'Copy code block'}
            aria-label={copied ? 'Copied' : 'Copy'}
          >
            {copied ? <Check size={11} className="text-ok" /> : <Copy size={11} />}
            <span>{copied ? 'Copied' : 'Copy'}</span>
          </button>
        </div>
      </div>

      {/* Code Scrollable Area */}
      <div className="code-block-container">
        <pre className="code-block-pre">
          <code className={`language-${cleanLang.toLowerCase()}`}>
            {lines.map((lineText, lineIdx) => (
              <div key={lineIdx} className="code-line-row">
                {showLineNumbers && (
                  <span className="code-line-number tabular-nums" aria-hidden="true">
                    {lineIdx + 1}
                  </span>
                )}
                <span className="code-line-content">{highlightLine(lineText)}</span>
              </div>
            ))}
          </code>
        </pre>
      </div>
    </div>
  );
};
