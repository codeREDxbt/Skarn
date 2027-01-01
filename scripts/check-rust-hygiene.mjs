#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('..', import.meta.url));
const ratchetPath = new URL('./allow-ratchet.json', import.meta.url);
const writeRatchet = process.argv.includes('--write-ratchet');

const INCLUDE_MACRO_RE = /\binclude!\s*\(/g;
const ATTR_START_RE = /#!?\s*\[/g;
const ALLOW_CALL_RE = /^allow\s*\(/;
const CFG_ATTR_CALL_RE = /^cfg_attr\s*\(/;
const CRATE_CARGO_TOML_RE = /^crates\/(?:.*\/)?Cargo\.toml$/;
const CRATE_RS_RE = /^crates\/.*\.rs$/;
const GPUI_TOML_DEP_RE = /^\s*(?:gpui\s*=|\[\s*(?:(?:dev|build)-)?dependencies\.gpui\s*\])/;
const GPUI_RS_REF_RE = /\b(?:use|extern\s+crate)\s+gpui\b|\bgpui::/g;
const CLUTTER_SOCIAL_RE = /^social\//;
const CLUTTER_PROGRESS_RE = /(^|\/)progress\.md$/i;
const CLUTTER_MEDIA_RE = /\.(mp4|mov|mkv|avi|webm|wav|mp3)$/i;

// Mask comments and literals while preserving line breaks and source offsets.
function lex(source) {
  const token = /\/\/|\/\*|\b[bc]?r(#*)"|"|'(?:\\(?:x[\da-fA-F]{2}|u\{[\da-fA-F_]+\}|.)|[^'\\\n])'/gu;
  const parts = [];
  let start = 0;
  for (let match; (match = token.exec(source));) {
    let end = token.lastIndex;
    if (match[0] === '//') {
      end = source.indexOf('\n', end);
      if (end < 0) end = source.length;
    } else if (match[0] === '/*') {
      let depth = 1;
      const comment = /\/\*|\*\//g;
      comment.lastIndex = end;
      while (depth) {
        const next = comment.exec(source);
        if (!next) throw new Error('unterminated block comment');
        depth += next[0] === '/*' ? 1 : -1;
      }
      end = comment.lastIndex;
    } else if (match[1] !== undefined) {
      const closing = '"' + match[1];
      end = source.indexOf(closing, end);
      if (end < 0) throw new Error('unterminated raw string');
      end += closing.length;
    } else if (match[0] === '"') {
      while (end < source.length && source[end] !== '"') {
        end += source[end] === '\\' ? 2 : 1;
      }
      if (end >= source.length) throw new Error('unterminated string');
      end++;
    }
    // Only a complete character literal matches the token regex, leaving lifetimes intact.
    parts.push(source.slice(start, match.index), source.slice(match.index, end).replace(/[^\n]/g, ' '));
    start = token.lastIndex = end;
  }
  parts.push(source.slice(start));
  return parts.join('');
}

function findMatchingDelimiter(code, openIndex, openChar, closeChar, limit = code.length) {
  let depth = 0;
  for (let i = openIndex; i < limit; i++) {
    const ch = code[i];
    if (ch === openChar) depth++;
    else if (ch === closeChar) {
      depth--;
      if (depth === 0) return i;
    }
  }
  return -1;
}

function countAllowInAttrList(code, start, end) {
  let count = 0;
  let segStart = start;
  let parens = 0;
  let brackets = 0;
  let braces = 0;

  const inspectSegment = (from, to) => {
    let s = from;
    while (s < to && /\s/.test(code[s])) s++;
    if (s >= to) return;
    const slice = code.slice(s, to);
    if (ALLOW_CALL_RE.test(slice)) {
      count++;
      return;
    }
    if (CFG_ATTR_CALL_RE.test(slice)) {
      const openParen = code.indexOf('(', s);
      if (openParen < 0 || openParen >= to) return;
      const closeParen = findMatchingDelimiter(code, openParen, '(', ')', to);
      if (closeParen < 0) return;
      let innerDepth = 0;
      let firstComma = -1;
      for (let i = openParen + 1; i < closeParen; i++) {
        const ch = code[i];
        if (ch === '(' || ch === '[' || ch === '{') innerDepth++;
        else if (ch === ')' || ch === ']' || ch === '}') innerDepth--;
        else if (ch === ',' && innerDepth === 0) {
          firstComma = i;
          break;
        }
      }
      if (firstComma >= 0) {
        count += countAllowInAttrList(code, firstComma + 1, closeParen);
      }
    }
  };

  for (let i = start; i < end; i++) {
    const ch = code[i];
    if (ch === '(') parens++;
    else if (ch === ')' && parens > 0) parens--;
    else if (ch === '[') brackets++;
    else if (ch === ']' && brackets > 0) brackets--;
    else if (ch === '{') braces++;
    else if (ch === '}' && braces > 0) braces--;
    else if (ch === ',' && parens === 0 && brackets === 0 && braces === 0) {
      inspectSegment(segStart, i);
      segStart = i + 1;
    }
  }
  inspectSegment(segStart, end);
  return count;
}

function countAllowAttributes(code) {
  let count = 0;
  ATTR_START_RE.lastIndex = 0;
  for (let match; (match = ATTR_START_RE.exec(code));) {
    const openBracket = match.index + match[0].length - 1;
    const closeBracket = findMatchingDelimiter(code, openBracket, '[', ']');
    if (closeBracket < 0) {
      throw new Error(`unterminated attribute at offset ${openBracket}`);
    }
    count += countAllowInAttrList(code, openBracket + 1, closeBracket);
    ATTR_START_RE.lastIndex = closeBracket + 1;
  }
  return count;
}

function lineNumberAt(text, offset) {
  let line = 1;
  for (let i = 0; i < offset; i++) {
    if (text.charCodeAt(i) === 10) line++;
  }
  return line;
}

function loadRatchet() {
  let raw;
  try {
    raw = readFileSync(ratchetPath, 'utf8');
  } catch (error) {
    throw new Error(`failed to read scripts/allow-ratchet.json: ${error.message}`);
  }
  const config = JSON.parse(raw);
  if (
    !config ||
    typeof config !== 'object' ||
    Array.isArray(config) ||
    config.schema_version !== 1 ||
    !config.overrides ||
    typeof config.overrides !== 'object' ||
    Array.isArray(config.overrides)
  ) {
    throw new Error('scripts/allow-ratchet.json must have schema_version: 1 and an overrides object');
  }
  return config;
}

const allFiles = execFileSync('git', ['ls-files', '-z'], {
  cwd: repoRoot,
  encoding: 'utf8',
})
  .split('\0')
  .filter(Boolean)
  .sort();

const rsFiles = [];
const errors = [];
const allowCounts = new Map();
let lexFailed = false;

for (const file of allFiles) {
  // 4. Repo clutter guard
  if (CLUTTER_SOCIAL_RE.test(file)) {
    errors.push(`${file}: forbidden tracked file under social/`);
  }
  if (CLUTTER_PROGRESS_RE.test(file)) {
    errors.push(`${file}: forbidden tracked progress.md file`);
  }
  if (CLUTTER_MEDIA_RE.test(file)) {
    errors.push(`${file}: forbidden tracked media file`);
  }

  // 3a. Zero gpui dependency in crates/**/Cargo.toml
  if (CRATE_CARGO_TOML_RE.test(file)) {
    const content = readFileSync(join(repoRoot, file), 'utf8');
    const lines = content.split(/\r?\n/);
    for (let i = 0; i < lines.length; i++) {
      const line = lines[i];
      if (line.trimStart().startsWith('#')) continue;
      if (GPUI_TOML_DEP_RE.test(line)) {
        errors.push(`${file}:${i + 1}: forbidden gpui dependency in crates/`);
      }
    }
  }

  if (!file.endsWith('.rs')) continue;
  rsFiles.push(file);

  let code;
  try {
    code = lex(readFileSync(join(repoRoot, file), 'utf8'));
  } catch (error) {
    lexFailed = true;
    errors.push(`${file}: ${error.message}`);
    continue;
  }

  // 1. Zero include! fragments
  for (const match of code.matchAll(INCLUDE_MACRO_RE)) {
    const line = lineNumberAt(code, match.index);
    errors.push(`${file}:${line}: forbidden include! macro call`);
  }

  // 2. Count #[allow] / #![allow] / cfg_attr(..., allow(...)) including nested parens
  try {
    allowCounts.set(file, countAllowAttributes(code));
  } catch (error) {
    lexFailed = true;
    errors.push(`${file}: ${error.message}`);
    continue;
  }

  // 3b. Zero gpui references in crates/**/*.rs
  if (CRATE_RS_RE.test(file)) {
    for (const match of code.matchAll(GPUI_RS_REF_RE)) {
      const line = lineNumberAt(code, match.index);
      errors.push(`${file}:${line}: forbidden gpui reference in crates/`);
    }
  }
}

const ratchetedEntries = [...allowCounts].filter(([, count]) => count > 0);
const totalAllows = ratchetedEntries.reduce((sum, [, count]) => sum + count, 0);

if (writeRatchet) {
  if (!lexFailed) {
    const config = {
      schema_version: 1,
      overrides: Object.fromEntries(ratchetedEntries),
    };
    writeFileSync(ratchetPath, JSON.stringify(config, null, 2) + '\n');
  }
} else {
  let config;
  try {
    config = loadRatchet();
  } catch (error) {
    errors.push(error.message);
  }
  if (config) {
    const { overrides } = config;
    for (const [file, count] of allowCounts) {
      const baseline = Object.hasOwn(overrides, file) ? overrides[file] : 0;
      if (count > baseline) {
        errors.push(`${file}: ${count} #[allow] attribute(s) exceeds ratchet baseline ${baseline}`);
      }
    }
    for (const [file, baseline] of Object.entries(overrides)) {
      if (!Number.isInteger(baseline) || baseline <= 0) {
        errors.push(`${file}: invalid #[allow] ratchet baseline ${JSON.stringify(baseline)} (expected positive integer)`);
      } else if (!allowCounts.has(file)) {
        errors.push(`${file}: remove stale #[allow] override (${baseline}; file missing)`);
      } else {
        const count = allowCounts.get(file);
        if (count === 0) {
          errors.push(`${file}: remove stale #[allow] override (${baseline}; count is now 0)`);
        } else if (count < baseline) {
          errors.push(`${file}: lower #[allow] override from ${baseline} to ${count}`);
        }
      }
    }
  }
}

if (errors.length) {
  console.error(errors.join('\n'));
  process.exitCode = 1;
} else {
  console.log(
    `${rsFiles.length} tracked Rust files, ${totalAllows} ratcheted #[allow] across ${ratchetedEntries.length} file(s), 0 violations.`
  );
}
