// Skarn — Studio v3 xterm theme derived from the live mineral design tokens.
//
// The terminal reads the same CSS custom properties as the rest of the shell,
// so Basalt Dark, Alabaster Daylight (`data-theme="light"`), and Cordierite
// Galaxy (`data-theme="galaxy"`) swap the terminal palette with no duplicated
// runtime table. Literal fallbacks only cover tests or pre-CSS first paint.
import type { ITheme } from '@xterm/xterm';

const DARK_FALLBACK = {
  background: '#131210',
  foreground: '#ddd8ce',
  muted: '#a49e93',
  faint: '#8f897e',
  cursor: '#d99b52',
  selection: '#36322d',
  inactiveSelection: '#262320',
  ok: '#4ebf8b',
  warn: '#e0a64b',
  err: '#e06c65',
  info: '#6fa6d9',
} as const;

const GALAXY_FALLBACK = {
  background: '#0d0d16',
  foreground: '#cecce2',
  muted: '#9694b2',
  faint: '#8381a2',
  cursor: '#d4a359',
  selection: '#2a2a44',
  inactiveSelection: '#302f4c',
  ok: '#56c28f',
  warn: '#dfaa53',
  err: '#e2737d',
  info: '#7baee3',
} as const;

const LIGHT_FALLBACK = {
  background: '#faf8f4',
  foreground: '#26231e',
  muted: '#575147',
  faint: '#686156',
  cursor: '#8f5b14',
  selection: '#dfd8cb',
  inactiveSelection: '#c9c2b5',
  ok: '#1b6e47',
  warn: '#8a5600',
  err: '#a82a24',
  info: '#255e8f',
} as const;

function token(styles: CSSStyleDeclaration, name: string, fallback: string): string {
  const value = styles.getPropertyValue(name).trim();
  return value === '' ? fallback : value;
}

/** True when the shell is currently on the light palette. */
export function isLightTerminalTheme(root: HTMLElement = document.documentElement): boolean {
  return root.dataset.theme === 'light';
}

/**
 * Build the xterm ITheme from the current mineral tokens. ANSI slots read
 * from the Basalt / Alabaster / Galaxy ramps; green/yellow/red/blue carry
 * semantic status and diagnostic meaning.
 */
export function readTerminalTheme(root: HTMLElement = document.documentElement): ITheme {
  const light = isLightTerminalTheme(root);
  const fallback = light
    ? LIGHT_FALLBACK
    : root.dataset.theme === 'galaxy'
      ? GALAXY_FALLBACK
      : DARK_FALLBACK;
  const styles = getComputedStyle(root);
  const foreground = token(styles, '--fg-default', fallback.foreground);
  const muted = token(styles, '--fg-muted', fallback.muted);
  const faint = token(styles, '--fg-faint', fallback.faint);
  const ok = token(styles, '--ok', fallback.ok);
  const warn = token(styles, '--warn', fallback.warn);
  const err = token(styles, '--err', fallback.err);
  const info = token(styles, '--info', fallback.info);
  return {
    background: token(styles, '--ink-canvas', fallback.background),
    foreground,
    cursor: token(styles, '--accent', fallback.cursor),
    cursorAccent: token(styles, '--ink-canvas', fallback.background),
    selectionBackground: token(styles, '--selection-bg', fallback.selection),
    selectionInactiveBackground: token(styles, '--grid-major', fallback.inactiveSelection),
    black: token(styles, '--ink-well', fallback.background),
    red: err,
    green: ok,
    yellow: warn,
    blue: info,
    magenta: token(styles, '--syn-attr', muted),
    cyan: token(styles, '--syn-type', faint),
    white: foreground,
    brightBlack: faint,
    brightRed: err,
    brightGreen: ok,
    brightYellow: warn,
    brightBlue: info,
    brightMagenta: token(styles, '--syn-keyword', muted),
    brightCyan: token(styles, '--syn-string', muted),
    brightWhite: token(styles, '--fg-bright', foreground),
  };
}

/** DESIGN_TOKENS §7.4: the in-app flag is `<html data-reduced-motion="true">`. */
export function prefersReducedMotion(root: HTMLElement = document.documentElement): boolean {
  return root.dataset.reducedMotion === 'true';
}

/** Terminal font size in px from the type scale, clamped to a readable range. */
export function terminalFontSize(root: HTMLElement = document.documentElement): number {
  const raw = getComputedStyle(root).getPropertyValue('--type-sm').trim();
  const parsed = Number.parseFloat(raw);
  return Number.isFinite(parsed) && parsed >= 11 ? parsed : 12;
}

/** xterm wants a concrete family; the CSS stack is already font-mono. */
export function terminalFontFamily(root: HTMLElement = document.documentElement): string {
  return token(getComputedStyle(root), '--font-mono', 'CommitMono, monospace');
}
