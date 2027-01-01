#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';

const repoRoot = fileURLToPath(new URL('..', import.meta.url));
const ratchetPath = new URL('./allow-ratchet.json', import.meta.url);
const writeRatchet = process.argv.includes('--write-ratchet');

const INCLUDE_MACRO_RE = /\binclude!\s*\(/g;
const ALLOW_ATTR_RE = /#!?\s*\[\s*(?:cfg_attr\s*\([^)]*,\s*)?allow\s*\(/g;
const CRATE_CARGO_TOML_RE = /^crates\/(?:.*\/)?Cargo\.toml$/;
const CRATE_RS_RE = /^crates\/.*\.rs$/;
const GPUI_TOML_DEP_RE = /^\s*gpui\s*=/;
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

  // 2. Count #[allow] / #![allow] / cfg_attr(..., allow(...))
  const allows = code.match(ALLOW_ATTR_RE);
  allowCounts.set(file, allows ? allows.length : 0);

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
