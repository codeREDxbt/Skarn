// Skarn — Live Browser & Inspector store.
//
// Enforces:
// - `local_only` loopback restriction (`localhost`, `127.0.0.1`, `[::1]` only when enabled);
// - Strict per-origin + per-port approval isolation (approving `http://localhost:5173`
//   never auto-approves `http://localhost:8080`, `http://127.0.0.1:5173`, or `https://...`);
// - Safe `http:` / `https:` scheme allowlist (rejects `javascript:`, `data:`, `file:`, etc.).
import type { ContextMentionDto } from '../../bridge/bridge';

export type BrowserViewportPreset = 'desktop' | 'tablet' | 'mobile';

export const VIEWPORT_PRESETS: Record<
  BrowserViewportPreset,
  { id: BrowserViewportPreset; label: string; widthPx: number | null; dimsLabel: string }
> = {
  desktop: { id: 'desktop', label: 'Desktop', widthPx: null, dimsLabel: '100%' },
  tablet: { id: 'tablet', label: 'Tablet', widthPx: 768, dimsLabel: '768px' },
  mobile: { id: 'mobile', label: 'Mobile', widthPx: 390, dimsLabel: '390px' },
};

export const QUICK_LOCALHOST_PRESETS = [
  'http://localhost:5173',
  'http://localhost:3000',
  'http://localhost:8080',
  'http://localhost:1420',
] as const;

export type BrowserConsoleEntry = {
  id: string;
  level: 'error' | 'warn' | 'info';
  message: string;
  source?: string;
  line?: number;
  origin: string;
  timestamp: number;
};

export type BrowserBlockedReason = {
  url: string;
  origin: string | null;
  reason: 'local_only' | 'invalid_url';
  message: string;
};

export type LiveBrowserState = {
  open: boolean;
  currentUrl: string | null;
  currentOrigin: string | null;
  inputUrl: string;
  history: string[];
  historyIndex: number;
  viewport: BrowserViewportPreset;
  approvedOrigins: string[];
  pendingUrl: string | null;
  pendingOrigin: string | null;
  blocked: BrowserBlockedReason | null;
  consoleOpen: boolean;
  consoleEntries: BrowserConsoleEntry[];
  domSummary: string | null;
  pageTitle: string | null;
  reloadNonce: number;
};

export type ParsedBrowserTarget =
  | {
      ok: true;
      url: string;
      originKey: string;
      hostname: string;
      port: string;
      isLoopback: boolean;
    }
  | {
      ok: false;
      message: string;
    };

export function isLoopbackHostname(hostname: string): boolean {
  const bare = hostname.trim().toLowerCase().replace(/^\[|\]$/g, '');
  return bare === 'localhost' || bare === '127.0.0.1' || bare === '::1';
}

function normalizeCandidateInput(raw: string): string {
  const trimmed = raw.trim();
  if (!trimmed) return '';
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed)) return trimmed;
  if (/^(?:localhost|127\.0\.0\.1|\[::1\])(?::\d+)?(?:[/?#]|$)/i.test(trimmed)) {
    return `http://${trimmed}`;
  }
  return `https://${trimmed}`;
}

/**
 * Parse and canonicalize a Live Browser target URL.
 * Produces an explicit scheme + hostname + effective port `originKey`
 * so `http://localhost:5173` and `http://localhost:8080` never collide.
 */
export function parseBrowserTarget(rawInput: string): ParsedBrowserTarget {
  const normalized = normalizeCandidateInput(rawInput);
  if (!normalized) {
    return { ok: false, message: 'Enter a URL (for example http://localhost:5173).' };
  }
  if (/[\x00-\x1f\x7f]/.test(normalized)) {
    return { ok: false, message: 'URL contains invalid control characters.' };
  }
  let parsed: URL;
  try {
    parsed = new URL(normalized);
  } catch {
    return { ok: false, message: `Invalid URL "${rawInput.trim()}".` };
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') {
    return {
      ok: false,
      message: `Unsupported protocol "${parsed.protocol}". Only http:// and https:// URLs are allowed.`,
    };
  }
  if (!parsed.hostname) {
    return { ok: false, message: 'URL must include a hostname.' };
  }
  if (parsed.username || parsed.password) {
    return { ok: false, message: 'Embedded credentials in URLs are not permitted.' };
  }
  const hostname = parsed.hostname.toLowerCase();
  const effectivePort = parsed.port || (parsed.protocol === 'https:' ? '443' : '80');
  const originKey = `${parsed.protocol}//${hostname}:${effectivePort}`;
  return {
    ok: true,
    url: parsed.toString(),
    originKey,
    hostname,
    port: effectivePort,
    isLoopback: isLoopbackHostname(hostname),
  };
}

const INITIAL_STATE: LiveBrowserState = {
  open: false,
  currentUrl: null,
  currentOrigin: null,
  inputUrl: 'http://localhost:5173',
  history: [],
  historyIndex: -1,
  viewport: 'desktop',
  approvedOrigins: [],
  pendingUrl: null,
  pendingOrigin: null,
  blocked: null,
  consoleOpen: false,
  consoleEntries: [],
  domSummary: null,
  pageTitle: null,
  reloadNonce: 0,
};

let state: LiveBrowserState = INITIAL_STATE;
const listeners = new Set<() => void>();

function notify(): void {
  for (const listener of listeners) listener();
}

function commitApprovedLoad(url: string, originKey: string, pushHistory = true): void {
  let history = state.history;
  let historyIndex = state.historyIndex;
  if (pushHistory && state.currentUrl !== url) {
    history = [...state.history.slice(0, state.historyIndex + 1), url];
    historyIndex = history.length - 1;
  }
  state = {
    ...state,
    open: true,
    currentUrl: url,
    currentOrigin: originKey,
    inputUrl: url,
    history,
    historyIndex,
    pendingUrl: null,
    pendingOrigin: null,
    blocked: null,
  };
  notify();
}

export const liveBrowserStore = {
  subscribe(listener: () => void): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  },

  getSnapshot(): LiveBrowserState {
    return state;
  },

  setOpen(open: boolean): void {
    if (state.open === open) return;
    state = { ...state, open };
    notify();
  },

  toggleOpen(): void {
    state = { ...state, open: !state.open };
    notify();
  },

  setInputUrl(inputUrl: string): void {
    state = { ...state, inputUrl };
    notify();
  },

  setViewport(viewport: BrowserViewportPreset): void {
    if (state.viewport === viewport) return;
    state = { ...state, viewport };
    notify();
  },

  setConsoleOpen(consoleOpen: boolean): void {
    if (state.consoleOpen === consoleOpen) return;
    state = { ...state, consoleOpen };
    notify();
  },

  toggleConsole(): void {
    state = { ...state, consoleOpen: !state.consoleOpen };
    notify();
  },

  navigate(rawUrl: string, localOnly: boolean, options?: { pushHistory?: boolean }): boolean {
    const pushHistory = options?.pushHistory ?? true;
    const parsed = parseBrowserTarget(rawUrl);
    if (!parsed.ok) {
      state = {
        ...state,
        open: true,
        inputUrl: rawUrl,
        pendingUrl: null,
        pendingOrigin: null,
        blocked: {
          url: rawUrl,
          origin: null,
          reason: 'invalid_url',
          message: parsed.message,
        },
      };
      notify();
      return false;
    }

    if (localOnly && !parsed.isLoopback) {
      state = {
        ...state,
        open: true,
        inputUrl: parsed.url,
        pendingUrl: null,
        pendingOrigin: null,
        blocked: {
          url: parsed.url,
          origin: parsed.originKey,
          reason: 'local_only',
          message:
            'Local-only mode is active. Remote URLs are blocked; only loopback addresses (localhost, 127.0.0.1, [::1]) can load.',
        },
      };
      notify();
      return false;
    }

    if (!state.approvedOrigins.includes(parsed.originKey)) {
      state = {
        ...state,
        open: true,
        inputUrl: parsed.url,
        pendingUrl: parsed.url,
        pendingOrigin: parsed.originKey,
        blocked: null,
      };
      notify();
      return false;
    }

    commitApprovedLoad(parsed.url, parsed.originKey, pushHistory);
    return true;
  },

  openWithUrl(rawUrl: string | undefined, localOnly: boolean): void {
    if (!rawUrl || !rawUrl.trim()) {
      state = { ...state, open: true };
      notify();
      return;
    }
    this.navigate(rawUrl, localOnly);
  },

  approvePending(localOnly: boolean): boolean {
    if (!state.pendingUrl || !state.pendingOrigin) return false;
    const parsed = parseBrowserTarget(state.pendingUrl);
    if (!parsed.ok) return false;
    if (localOnly && !parsed.isLoopback) {
      state = {
        ...state,
        pendingUrl: null,
        pendingOrigin: null,
        blocked: {
          url: parsed.url,
          origin: parsed.originKey,
          reason: 'local_only',
          message:
            'Local-only mode is active. Remote URLs are blocked; only loopback addresses (localhost, 127.0.0.1, [::1]) can load.',
        },
      };
      notify();
      return false;
    }
    const nextApproved = state.approvedOrigins.includes(parsed.originKey)
      ? state.approvedOrigins
      : [...state.approvedOrigins, parsed.originKey];
    state = { ...state, approvedOrigins: nextApproved };
    commitApprovedLoad(parsed.url, parsed.originKey, true);
    return true;
  },

  cancelPending(): void {
    if (!state.pendingUrl && !state.pendingOrigin) return;
    state = {
      ...state,
      pendingUrl: null,
      pendingOrigin: null,
      inputUrl: state.currentUrl ?? state.inputUrl,
    };
    notify();
  },

  dismissBlocked(): void {
    if (!state.blocked) return;
    state = { ...state, blocked: null };
    notify();
  },

  /** Re-enforce `local_only` immediately if settings flip while viewing a remote URL. */
  enforceLocalOnly(localOnly: boolean): void {
    if (!localOnly || !state.currentUrl) return;
    const parsed = parseBrowserTarget(state.currentUrl);
    if (!parsed.ok || !parsed.isLoopback) {
      state = {
        ...state,
        currentUrl: null,
        currentOrigin: null,
        pendingUrl: null,
        pendingOrigin: null,
        blocked: {
          url: state.inputUrl,
          origin: parsed.ok ? parsed.originKey : null,
          reason: 'local_only',
          message:
            'Local-only mode is active. Remote preview was unloaded; only loopback addresses (localhost, 127.0.0.1, [::1]) are permitted.',
        },
      };
      notify();
    }
  },

  goBack(localOnly: boolean): void {
    if (state.historyIndex <= 0) return;
    const nextIdx = state.historyIndex - 1;
    const target = state.history[nextIdx];
    if (!target) return;
    state = { ...state, historyIndex: nextIdx };
    this.navigate(target, localOnly, { pushHistory: false });
  },

  goForward(localOnly: boolean): void {
    if (state.historyIndex < 0 || state.historyIndex >= state.history.length - 1) return;
    const nextIdx = state.historyIndex + 1;
    const target = state.history[nextIdx];
    if (!target) return;
    state = { ...state, historyIndex: nextIdx };
    this.navigate(target, localOnly, { pushHistory: false });
  },

  reload(): void {
    if (!state.currentUrl) return;
    state = { ...state, reloadNonce: state.reloadNonce + 1 };
    notify();
  },

  pushConsoleEntry(entry: Omit<BrowserConsoleEntry, 'id' | 'timestamp'>): void {
    const next: BrowserConsoleEntry = {
      ...entry,
      id: `con_${Date.now().toString(36)}_${Math.random().toString(36).slice(2, 6)}`,
      timestamp: Date.now(),
    };
    state = {
      ...state,
      consoleEntries: [...state.consoleEntries.slice(-99), next],
    };
    notify();
  },

  clearConsole(): void {
    if (state.consoleEntries.length === 0) return;
    state = { ...state, consoleEntries: [] };
    notify();
  },

  setPageSnapshot(title: string | null, domSummary: string | null): void {
    state = { ...state, pageTitle: title, domSummary };
    notify();
  },

  buildBrowserContextMention(): ContextMentionDto {
    const preset = VIEWPORT_PRESETS[state.viewport];
    const url = state.currentUrl ?? state.pendingUrl ?? state.inputUrl;
    const errorCount = state.consoleEntries.filter((e) => e.level === 'error').length;
    const warnCount = state.consoleEntries.filter((e) => e.level === 'warn').length;
    const lines = [
      `Live Browser URL: ${url || 'none'}`,
      `Viewport: ${preset.label} (${preset.dimsLabel})`,
      ...(state.pageTitle ? [`Page title: ${state.pageTitle}`] : []),
      ...(state.domSummary ? [`DOM snapshot:\n${state.domSummary}`] : []),
      ...(state.consoleEntries.length > 0
        ? [
            `Captured console (${errorCount} errors, ${warnCount} warnings):`,
            ...state.consoleEntries
              .slice(-10)
              .map(
                (e) =>
                  `[${e.level.toUpperCase()}] ${e.message}${e.source ? ` (${e.source}${e.line ? `:${e.line}` : ''})` : ''}`,
              ),
          ]
        : ['Captured console: no warnings or errors']),
    ];
    let label = 'browser';
    try {
      if (url) label = new URL(url).host || 'browser';
    } catch {
      label = 'browser';
    }
    return {
      kind: 'browser',
      label,
      path: url || undefined,
      metadata: `${preset.label} ${preset.dimsLabel}`,
      content: lines.join('\n'),
    };
  },

  buildConsoleContextMention(): ContextMentionDto {
    const url = state.currentUrl ?? state.inputUrl;
    const errors = state.consoleEntries.filter((e) => e.level === 'error' || e.level === 'warn');
    const errorCount = errors.filter((e) => e.level === 'error').length;
    const warnCount = errors.filter((e) => e.level === 'warn').length;
    const content =
      errors.length === 0
        ? `No console errors or warnings captured for ${url || 'Live Browser'}.`
        : [
            `Console diagnostics for ${url || 'Live Browser'} (${errorCount} errors, ${warnCount} warnings):`,
            ...errors
              .slice(-25)
              .map(
                (e) =>
                  `[${e.level.toUpperCase()}] ${e.message}${e.source ? ` (${e.source}${e.line ? `:${e.line}` : ''})` : ''}`,
              ),
          ].join('\n');
    return {
      kind: 'console',
      label: errorCount > 0 ? `console (${errorCount} err)` : 'console',
      path: url || undefined,
      metadata: `${errorCount} errors · ${warnCount} warnings`,
      content,
    };
  },

  attachToChat(): void {
    const mentions: ContextMentionDto[] = [this.buildBrowserContextMention()];
    if (state.consoleEntries.some((e) => e.level === 'error' || e.level === 'warn')) {
      mentions.push(this.buildConsoleContextMention());
    }
    window.dispatchEvent(
      new CustomEvent('skarn:attach-agent-mentions', {
        detail: { mentions },
      }),
    );
  },

  sendErrorsToAgent(): void {
    const mention = this.buildConsoleContextMention();
    const errorCount = state.consoleEntries.filter((e) => e.level === 'error').length;
    const promptHint =
      errorCount > 0
        ? `Diagnose and fix the ${errorCount} runtime console error${errorCount === 1 ? '' : 's'} from Live Browser.`
        : 'Inspect the Live Browser console warnings/errors.';
    window.dispatchEvent(
      new CustomEvent('skarn:attach-agent-mentions', {
        detail: {
          mentions: [mention],
          suggestedPromptIfEmpty: promptHint,
        },
      }),
    );
  },

  reset(): void {
    state = INITIAL_STATE;
    notify();
  },
};
