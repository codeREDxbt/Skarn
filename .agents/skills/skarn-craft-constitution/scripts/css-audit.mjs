#!/usr/bin/env node
/**
 * Audits Skarn frontend CSS against the Craft Constitution v2:
 * - transition: all (banned)
 * - *-polish.css files (banned)
 * - banned --glow-*, --glass-*, --grad-* tokens, backdrop-filter
 * - linear-gradient / radial-gradient (banned except approved --surface-* / --bevel-* tokens in token sheets)
 * - raw box-shadow literals (banned outside --elev-* / --bevel-* definitions in token sheets)
 * - raw border-radius px values bypassing tokens
 * - var(--c-*) legacy color tokens (telemetry; strict failure with --strict-no-legacy-c)
 * - !important count
 *
 * Usage:
 *   node css-audit.mjs                        # full audit (exits 0 with summary)
 *   node css-audit.mjs --file <path>          # single-file check
 *   node css-audit.mjs --strict               # CI gate mode (exits 1 on any constitution violation)
 *   node css-audit.mjs --strict --strict-no-legacy-c
 */
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const strict = args.includes('--strict');
const strictNoLegacyC = args.includes('--strict-no-legacy-c');
const fileIdx = args.indexOf('--file');
const singleFile = fileIdx !== -1 ? args[fileIdx + 1] : null;

const TOKEN_SHEETS = new Set([
  'styles/tokens.css',
  'styles/palette.css',
  'styles/theme-galaxy.css',
]);

function walkCss(dir, out = []) {
  if (!fs.existsSync(dir)) return out;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (['node_modules', 'dist', 'target', '.git'].includes(entry.name)) continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) walkCss(full, out);
    else if (entry.name.endsWith('.css')) out.push(full);
  }
  return out;
}

/** Strip block comments while preserving line count so line numbers remain exact. */
function stripCommentsByLine(text) {
  const rawLines = text.split(/\r?\n/);
  let inBlock = false;
  return rawLines.map((line) => {
    let out = '';
    let i = 0;
    while (i < line.length) {
      if (inBlock) {
        const end = line.indexOf('*/', i);
        if (end === -1) {
          i = line.length;
        } else {
          inBlock = false;
          i = end + 2;
        }
      } else {
        const start = line.indexOf('/*', i);
        if (start === -1) {
          out += line.slice(i);
          i = line.length;
        } else {
          out += line.slice(i, start);
          inBlock = true;
          i = start + 2;
        }
      }
    }
    return out;
  });
}

function normalizeRelToRoot(filePath, root) {
  const relRoot = path.relative(root, filePath).replace(/\\/g, '/');
  if (!relRoot.startsWith('..')) return relRoot;
  const normalized = filePath.replace(/\\/g, '/');
  const idx = normalized.indexOf('styles/');
  return idx !== -1 ? normalized.slice(idx) : path.basename(filePath);
}

function auditFile(filePath, root = process.cwd()) {
  const relCwd = path.relative(process.cwd(), filePath).replace(/\\/g, '/');
  const relRoot = normalizeRelToRoot(filePath, root);
  const isTokenSheet = TOKEN_SHEETS.has(relRoot);
  const text = fs.readFileSync(filePath, 'utf8');
  const codeLines = stripCommentsByLine(text);

  const findings = {
    rel: relCwd,
    lines: codeLines.length,
    isPolish: /-polish\.css$/i.test(relCwd),
    transitionAll: [],
    bannedEffects: [],
    rawBoxShadow: [],
    rawRadius: [],
    legacyCTokens: 0,
    important: 0,
  };

  codeLines.forEach((line, i) => {
    const ln = i + 1;
    const trimmed = line.trim();
    if (!trimmed) return;

    if (/transition\s*:\s*all\b/i.test(line)) {
      findings.transitionAll.push(ln);
    }

    // Unconditionally banned effects everywhere
    if (/(--glow-|--glass-|--grad-|backdrop-filter)/i.test(line)) {
      findings.bannedEffects.push(ln);
    }

    // Gradients banned everywhere EXCEPT approved --surface-* / --bevel-* tokens in token sheets
    if (/(linear-gradient|radial-gradient)/i.test(line)) {
      const approvedSurfaceToken =
        isTokenSheet && /^\s*--(surface|bevel)-[a-z0-9-]+\s*:/.test(line);
      if (!approvedSurfaceToken) findings.bannedEffects.push(ln);
    }

    // Elevation Token Firewall: box-shadow must use none or var(--elev-* / --bevel-*)
    if (/box-shadow\s*:/i.test(line)) {
      const usesToken =
        /box-shadow\s*:\s*(none|var\(--(elev|bevel)-[a-z0-9-]+\))\s*;?$/i.test(trimmed);
      if (!usesToken) findings.rawBoxShadow.push(ln);
    }

    // Token sheets may only define shadow primitives under --elev-* or --bevel-*
    if (isTokenSheet && /^\s*--[a-z0-9-]+\s*:.*\b\d+px\b.*\brgba?\(/i.test(line)) {
      const approvedShadowToken = /^\s*--(elev|bevel)-[a-z0-9-]+\s*:/.test(line);
      if (!approvedShadowToken) findings.rawBoxShadow.push(ln);
    }

    if (/border-radius\s*:\s*[1-9]\d*px\b/i.test(line) && !line.includes('var(--')) {
      findings.rawRadius.push(ln);
    }

    const legacyMatches = line.match(/var\(--c-/gi);
    if (legacyMatches) findings.legacyCTokens += legacyMatches.length;

    if (/!important\b/i.test(line)) findings.important += 1;
  });

  return findings;
}

function main() {
  const root =
    ['apps/skarn-desktop/frontend/src', 'apps/selora-desktop/frontend/src'].find((d) =>
      fs.existsSync(d),
    ) || process.cwd();

  if (singleFile) {
    if (!fs.existsSync(singleFile)) process.exit(0);
    const f = auditFile(singleFile, root);
    const errs = [];
    if (f.isPolish) errs.push(`${f.rel}: *-polish.css files are banned.`);
    if (f.transitionAll.length) errs.push(`${f.rel}: \`transition: all\` at line(s) ${f.transitionAll.join(', ')}`);
    if (f.bannedEffects.length) errs.push(`${f.rel}: banned glow/glass/grad at line(s) ${f.bannedEffects.slice(0, 8).join(', ')}`);
    if (f.rawBoxShadow.length) errs.push(`${f.rel}: raw box-shadow bypass at line(s) ${f.rawBoxShadow.slice(0, 8).join(', ')}`);
    if (f.rawRadius.length) errs.push(`${f.rel}: raw px border-radius bypass at line(s) ${f.rawRadius.slice(0, 8).join(', ')}`);
    if (errs.length > 0) {
      console.error('CSS Constitution findings:\n' + errs.map((e) => `  - ${e}`).join('\n'));
      process.exit(1);
    }
    process.exit(0);
  }

  if (!fs.existsSync(root) || root === process.cwd()) {
    console.log('CSS audit: frontend/src not found in cwd.');
    process.exit(0);
  }

  const files = walkCss(root);
  let totalLines = 0;
  let totalTransAll = 0;
  let totalEffects = 0;
  let totalRawBoxShadow = 0;
  let totalRawRadius = 0;
  let totalLegacyCTokens = 0;
  let totalImportant = 0;
  const polishFiles = [];
  const detailErrs = [];

  for (const f of files) {
    const r = auditFile(f, root);
    totalLines += r.lines;
    totalTransAll += r.transitionAll.length;
    totalEffects += r.bannedEffects.length;
    totalRawBoxShadow += r.rawBoxShadow.length;
    totalRawRadius += r.rawRadius.length;
    totalLegacyCTokens += r.legacyCTokens;
    totalImportant += r.important;
    if (r.isPolish) polishFiles.push(r.rel);
    if (r.transitionAll.length) detailErrs.push(`${r.rel} transition:all @ ${r.transitionAll.join(',')}`);
    if (r.bannedEffects.length) detailErrs.push(`${r.rel} bannedEffects @ ${r.bannedEffects.join(',')}`);
    if (r.rawBoxShadow.length) detailErrs.push(`${r.rel} rawBoxShadow @ ${r.rawBoxShadow.join(',')}`);
    if (r.rawRadius.length) detailErrs.push(`${r.rel} rawRadius @ ${r.rawRadius.join(',')}`);
  }

  console.log(
    [
      `Skarn CSS Audit v2 (${files.length} files, ${totalLines} total lines):`,
      `  - *-polish.css files : ${polishFiles.length}${polishFiles.length ? ' (' + polishFiles.join(', ') + ')' : ''}`,
      `  - transition: all    : ${totalTransAll}`,
      `  - glow/glass/grad    : ${totalEffects}`,
      `  - raw box-shadow     : ${totalRawBoxShadow}`,
      `  - raw px radius      : ${totalRawRadius}`,
      `  - legacy var(--c-*)  : ${totalLegacyCTokens}`,
      `  - !important         : ${totalImportant}`,
    ].join('\n'),
  );

  if (detailErrs.length > 0) {
    console.error('Violations:\n' + detailErrs.map((d) => `  - ${d}`).join('\n'));
  }

  if (
    strict &&
    (polishFiles.length > 0 ||
      totalTransAll > 0 ||
      totalRawRadius > 0 ||
      totalEffects > 0 ||
      totalRawBoxShadow > 0 ||
      (strictNoLegacyC && totalLegacyCTokens > 0))
  ) {
    console.error('CSS Audit STRICT gate failed.');
    process.exit(1);
  }
}

main();
