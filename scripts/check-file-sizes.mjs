#!/usr/bin/env node
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { matchesGlob } from 'node:path';

const ratchet = new URL('./file-size-ratchet.json', import.meta.url);
const write = process.argv.includes('--write-ratchet');
const config = JSON.parse(readFileSync(ratchet, 'utf8'));
const { default_max_prod_loc: limit, overrides, exclude_globs: exclusions } = config;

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

function delimiters(code) {
  const stack = [];
  const pairs = new Map();
  const closing = { '(': ')', '[': ']', '{': '}' };
  for (const match of code.matchAll(/[()[\]{}]/g)) {
    if (closing[match[0]]) {
      stack.push(match.index);
    } else {
      const open = stack.pop();
      if (closing[code[open]] !== match[0]) throw new Error('unmatched ' + match[0] + ' at offset ' + match.index);
      pairs.set(open, match.index);
    }
  }
  if (stack.length) throw new Error('unclosed delimiter at offset ' + stack.at(-1));
  return pairs;
}

// Skip attributes, parameters and tuple variants before locating the body or terminator.
function itemEnd(code, pairs, start) {
  let angles = 0;
  for (let i = start; i < code.length; i++) {
    const c = code[i];
    if (c === '(' || c === '[') i = pairs.get(i);
    else if (c === '<') angles++;
    else if (c === '>' && angles && code[i - 1] !== '-') angles--;
    else if (c === '{') {
      i = pairs.get(i);
      if (!angles) return /[,;]/.test(code[i + 1]) ? i + 2 : i + 1;
    } else if (c === ';' || (c === ',' && !angles)) return i + 1;
    else if (c === '}' || c === ')' || c === ']') return i;
  }
  throw new Error('unterminated cfg item at offset ' + start);
}

function productionLines(source) {
  const code = lex(source);
  const pairs = delimiters(code);
  const cfg = /#\s*\[\s*cfg\s*\(\s*(?:test\s*,?\s*\)|(?:all|any)\s*\(\s*test\s*[,)])/g;
  const parts = [];
  let start = 0;
  for (let match; (match = cfg.exec(code));) {
    const attrEnd = pairs.get(code.indexOf('[', match.index));
    const end = itemEnd(code, pairs, attrEnd + 1);
    // Mark every line of the test span, including empty lines inside a body.
    const markers = source.slice(match.index, end).split('\n').fill('\0');
    parts.push(source.slice(start, match.index), markers.join('\n'));
    start = cfg.lastIndex = end;
  }
  parts.push(source.slice(start));
  // Count physical lines, including comments and blanks. Keep mixed lines once.
  const lines = parts.join('').split('\n');
  if (lines.at(-1) === '') lines.pop();
  return lines.filter(line => !line.includes('\0') || line.replaceAll('\0', '').trim()).length;
}

const files = execFileSync('git', ['ls-files', '-z', '*.rs'], { encoding: 'utf8' })
  .split('\0').filter(Boolean).sort();
const sizes = new Map();
const errors = [];
for (const file of files) {
  try {
    const size = productionLines(readFileSync(file, 'utf8'));
    if (!exclusions.some(glob => matchesGlob(file, glob))) sizes.set(file, size);
  } catch (error) {
    errors.push(file + ': ' + error.message);
  }
}
if (!errors.length) console.log(files.length + ' tracked Rust files, 0 unbalanced, ' + sizes.size + ' size-checked.');

if (write && !errors.length) {
  config.overrides = Object.fromEntries([...sizes].filter(([, size]) => size > limit));
  writeFileSync(ratchet, JSON.stringify(config, null, 2) + '\n');
} else if (!write) {
  for (const [file, size] of sizes) {
    const max = overrides[file] ?? limit;
    if (size > max) errors.push(file + ': ' + size + ' production lines exceeds ' + max);
  }
  for (const file of Object.keys(overrides)) {
    if (!sizes.has(file) || sizes.get(file) <= limit) errors.push(file + ': remove stale override');
  }
}
if (errors.length) {
  console.error(errors.join('\n'));
  process.exitCode = 1;
}
