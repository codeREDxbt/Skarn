// Skarn — Studio v3 Live Browser & Inspector Panel.
//
// Machined preview surface with:
// - Back / Forward / Reload, CommitMono URL bar, quick localhost presets & auto-detected terminal dev URLs
// - Viewport switcher (Desktop | Tablet 768px | Mobile 390px) with .tabular-nums dimensions
// - Explicit per-origin / per-port confirmation gate & local_only loopback guard
// - Collapsible runtime Console & Error Drawer with 1-click "Send errors to Agent" & "Attach to Chat"
import React, { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import {
  AttachPinGlyph,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronUp,
  GlobeGlyph,
  LocalOnlyLockGlyph,
  ProblemsDiagGlyph,
  RefreshCw,
  SendArrowGlyph,
  Terminal,
  X,
} from '../../components/icons';
import { getAppSnapshot, subscribeApp } from '../../app/app-store';
import { terminalStore } from '../dock/terminal-store';
import { layoutStore } from '../layout/layout-store';
import {
  liveBrowserStore,
  QUICK_LOCALHOST_PRESETS,
  VIEWPORT_PRESETS,
  type BrowserViewportPreset,
} from './live-browser-store';
import './live-browser.css';

function effectiveLocalOnlyFromApp(bootstrap: ReturnType<typeof getAppSnapshot>['bootstrap']): boolean {
  if (!bootstrap) return false;
  const s = bootstrap.settings;
  return Boolean(s.effective_local_only ?? s.workspace_local_only ?? s.local_only);
}

function summarizeDom(doc: Document): string {
  const title = doc.title?.trim() || '(untitled)';
  const h1 = doc.querySelector('h1')?.textContent?.trim();
  const bodyLen = doc.body?.innerText?.trim().length ?? 0;
  const parts = [`title="${title}"`];
  if (h1) parts.push(`h1="${h1.slice(0, 80)}"`);
  parts.push(`textChars=${bodyLen}`);
  return parts.join(' · ');
}

export interface LiveBrowserPanelProps {
  onClose?: () => void;
}

export const LiveBrowserPanel: React.FC<LiveBrowserPanelProps> = ({ onClose }) => {
  const browser = useSyncExternalStore(liveBrowserStore.subscribe, liveBrowserStore.getSnapshot);
  const app = useSyncExternalStore(subscribeApp, getAppSnapshot);
  const terminal = useSyncExternalStore(terminalStore.subscribe, terminalStore.getSnapshot);

  const localOnly = effectiveLocalOnlyFromApp(app.bootstrap);
  const iframeRef = useRef<HTMLIFrameElement>(null);
  const [presetsOpen, setPresetsOpen] = useState(false);

  // Enforce local_only immediately whenever privacy setting changes while open.
  useEffect(() => {
    liveBrowserStore.enforceLocalOnly(localOnly);
  }, [localOnly]);

  // Listen for structured console messages posted by instrumented local dev pages.
  useEffect(() => {
    const onMessage = (event: MessageEvent) => {
      if (!browser.currentUrl) return;
      let expectedOrigin: string;
      try {
        expectedOrigin = new URL(browser.currentUrl).origin;
      } catch {
        return;
      }
      if (event.origin !== expectedOrigin) return;
      const data = event.data as {
        type?: unknown;
        level?: unknown;
        message?: unknown;
        source?: unknown;
        line?: unknown;
      } | null;
      if (!data || typeof data !== 'object') return;
      if (data.type !== 'skarn:browser-console' && data.type !== 'skarn:console') return;
      const level = data.level === 'warn' ? 'warn' : data.level === 'info' ? 'info' : 'error';
      const message = typeof data.message === 'string' ? data.message.trim() : '';
      if (!message) return;
      liveBrowserStore.pushConsoleEntry({
        level,
        message,
        source: typeof data.source === 'string' ? data.source : undefined,
        line: typeof data.line === 'number' ? data.line : undefined,
        origin: expectedOrigin,
      });
    };
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  }, [browser.currentUrl]);

  const quickPresets = useMemo(() => {
    const combined = [...terminal.detectedUrls, ...QUICK_LOCALHOST_PRESETS];
    const seen = new Set<string>();
    const result: Array<{ url: string; detected: boolean }> = [];
    for (const url of combined) {
      if (seen.has(url)) continue;
      seen.add(url);
      result.push({ url, detected: terminal.detectedUrls.includes(url) });
    }
    return result;
  }, [terminal.detectedUrls]);

  const errorCount = browser.consoleEntries.filter((e) => e.level === 'error').length;
  const warnCount = browser.consoleEntries.filter((e) => e.level === 'warn').length;
  const canBack = browser.historyIndex > 0;
  const canForward = browser.historyIndex >= 0 && browser.historyIndex < browser.history.length - 1;
  const activePreset = VIEWPORT_PRESETS[browser.viewport];

  const handleUrlSubmit = (event: React.FormEvent) => {
    event.preventDefault();
    setPresetsOpen(false);
    liveBrowserStore.navigate(browser.inputUrl, localOnly);
  };

  const handleAttachToChat = () => {
    const layout = layoutStore.getSnapshot().layout;
    if (layout && !layout.agent_dock_open) {
      void layoutStore.toggle('agent');
    }
    liveBrowserStore.attachToChat();
  };

  const handleSendErrorsToAgent = () => {
    const layout = layoutStore.getSnapshot().layout;
    if (layout && !layout.agent_dock_open) {
      void layoutStore.toggle('agent');
    }
    liveBrowserStore.sendErrorsToAgent();
  };

  const handleIframeLoad = () => {
    const frame = iframeRef.current;
    if (!frame || !browser.currentUrl) return;
    const currentUrl = browser.currentUrl;
    try {
      const win = frame.contentWindow as (Window & typeof globalThis) | null;
      const doc = frame.contentDocument;
      if (!win || !doc) return;
      liveBrowserStore.setPageSnapshot(doc.title?.trim() || null, summarizeDom(doc));
      const origError = win.console.error.bind(win.console);
      const origWarn = win.console.warn.bind(win.console);
      win.console.error = (...args: unknown[]) => {
        liveBrowserStore.pushConsoleEntry({
          level: 'error',
          message: args.map((a) => String(a)).join(' '),
          origin: currentUrl,
        });
        origError(...args);
      };
      win.console.warn = (...args: unknown[]) => {
        liveBrowserStore.pushConsoleEntry({
          level: 'warn',
          message: args.map((a) => String(a)).join(' '),
          origin: currentUrl,
        });
        origWarn(...args);
      };
      win.addEventListener('error', (ev) => {
        liveBrowserStore.pushConsoleEntry({
          level: 'error',
          message: ev.message || 'Uncaught script error',
          source: ev.filename || undefined,
          line: ev.lineno || undefined,
          origin: currentUrl,
        });
      });
      win.addEventListener('unhandledrejection', (ev) => {
        liveBrowserStore.pushConsoleEntry({
          level: 'error',
          message: `Unhandled rejection: ${String(ev.reason)}`,
          origin: currentUrl,
        });
      });
    } catch {
      // Cross-origin frame: postMessage bridge remains active when supported by the page.
    }
  };

  const handleIframeError = () => {
    if (!browser.currentUrl) return;
    liveBrowserStore.pushConsoleEntry({
      level: 'error',
      message: `Failed to load preview for ${browser.currentUrl}`,
      origin: browser.currentUrl,
    });
  };

  return (
    <section className="live-browser-panel" aria-label="Skarn Live Browser">
      {/* 1. Machined Header & URL Bar */}
      <header className="live-browser-toolbar">
        <div className="live-browser-nav" role="group" aria-label="Browser navigation">
          <button
            type="button"
            className="live-browser-icon-btn"
            aria-label="Back"
            title="Back"
            disabled={!canBack}
            onClick={() => liveBrowserStore.goBack(localOnly)}
          >
            <ChevronLeft size={14} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="live-browser-icon-btn"
            aria-label="Forward"
            title="Forward"
            disabled={!canForward}
            onClick={() => liveBrowserStore.goForward(localOnly)}
          >
            <ChevronRight size={14} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="live-browser-icon-btn"
            aria-label="Reload"
            title="Reload preview"
            disabled={!browser.currentUrl}
            onClick={() => liveBrowserStore.reload()}
          >
            <RefreshCw size={13} aria-hidden="true" />
          </button>
        </div>

        <form className="live-browser-url-form" onSubmit={handleUrlSubmit}>
          <div className="live-browser-url-well">
            {localOnly ? (
              <LocalOnlyLockGlyph
                size={13}
                className="live-browser-url-lock"
                aria-label="Local-only mode active"
              />
            ) : (
              <GlobeGlyph size={13} className="live-browser-url-globe" aria-hidden="true" />
            )}
            <input
              type="text"
              className="live-browser-url-input"
              value={browser.inputUrl}
              onChange={(event) => liveBrowserStore.setInputUrl(event.target.value)}
              placeholder="http://localhost:5173"
              aria-label="Preview URL"
              spellCheck={false}
            />
            <button
              type="button"
              className={`live-browser-presets-toggle${presetsOpen ? ' is-open' : ''}`}
              aria-label="Localhost presets"
              aria-expanded={presetsOpen}
              title="Quick localhost dev-server presets"
              onClick={() => setPresetsOpen((prev) => !prev)}
            >
              <ChevronDown size={12} aria-hidden="true" />
            </button>
          </div>
        </form>

        {/* Viewport Switcher */}
        <div className="live-browser-viewport-group" role="group" aria-label="Viewport size">
          {(Object.keys(VIEWPORT_PRESETS) as BrowserViewportPreset[]).map((key) => {
            const preset = VIEWPORT_PRESETS[key];
            const active = browser.viewport === key;
            return (
              <button
                key={key}
                type="button"
                className={`live-browser-viewport-btn${active ? ' is-active' : ''}`}
                aria-pressed={active}
                onClick={() => liveBrowserStore.setViewport(key)}
                title={`${preset.label} (${preset.dimsLabel})`}
              >
                <span>{preset.label}</span>
                {preset.widthPx !== null && (
                  <span className="live-browser-viewport-dim tabular-nums">{preset.dimsLabel}</span>
                )}
              </button>
            );
          })}
        </div>

        {/* Send-to-Agent Bridge & Close */}
        <div className="live-browser-actions">
          <button
            type="button"
            className="live-browser-bridge-btn"
            onClick={handleAttachToChat}
            title="Attach live @browser context to Agent Composer"
          >
            <AttachPinGlyph size={12} aria-hidden="true" />
            <span>Attach to Chat</span>
          </button>
          <button
            type="button"
            className="live-browser-icon-btn"
            aria-label="Close Live Browser"
            title="Close Live Browser"
            onClick={() => {
              liveBrowserStore.setOpen(false);
              onClose?.();
            }}
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      </header>

      {/* Quick Localhost Presets Popover */}
      {presetsOpen && (
        <div className="live-browser-presets-bar" role="region" aria-label="Localhost dev servers">
          <span className="live-browser-presets-label">Dev servers</span>
          <div className="live-browser-presets-list">
            {quickPresets.map((item) => (
              <button
                key={item.url}
                type="button"
                className={`live-browser-preset-chip${item.detected ? ' is-detected' : ''}`}
                onClick={() => {
                  setPresetsOpen(false);
                  liveBrowserStore.navigate(item.url, localOnly);
                }}
              >
                {item.detected && <Terminal size={11} aria-hidden="true" />}
                <span>{item.url.replace(/^https?:\/\//, '')}</span>
              </button>
            ))}
          </div>
        </div>
      )}

      {/* 2. Security Guardrail Banners */}
      {browser.blocked && (
        <div
          className={`live-browser-banner ${
            browser.blocked.reason === 'local_only' ? 'is-local-only' : 'is-error'
          }`}
          role="alert"
        >
          <div className="live-browser-banner-main">
            <LocalOnlyLockGlyph size={14} aria-hidden="true" />
            <div className="live-browser-banner-copy">
              <strong className="live-browser-banner-title">
                {browser.blocked.reason === 'local_only'
                  ? 'Local-only mode'
                  : 'Blocked URL'}
              </strong>
              <span className="live-browser-banner-desc">{browser.blocked.message}</span>
            </div>
          </div>
          <button
            type="button"
            className="live-browser-banner-btn"
            onClick={() => liveBrowserStore.dismissBlocked()}
          >
            Dismiss
          </button>
        </div>
      )}

      {browser.pendingUrl && browser.pendingOrigin && !browser.blocked && (
        <div className="live-browser-banner is-approval" role="region" aria-label="Approve preview origin">
          <div className="live-browser-banner-main">
            <ProblemsDiagGlyph size={14} aria-hidden="true" />
            <div className="live-browser-banner-copy">
              <strong className="live-browser-banner-title">
                Approve origin <code className="live-browser-code">{browser.pendingOrigin}</code>
              </strong>
              <span className="live-browser-banner-desc">
                Confirm before loading {browser.pendingUrl}. Approval is scoped strictly to this exact origin and port.
              </span>
            </div>
          </div>
          <div className="live-browser-banner-actions">
            <button
              type="button"
              className="live-browser-banner-btn"
              onClick={() => liveBrowserStore.cancelPending()}
            >
              Cancel
            </button>
            <button
              type="button"
              className="live-browser-banner-btn is-primary"
              onClick={() => liveBrowserStore.approvePending(localOnly)}
            >
              Approve &amp; Load
            </button>
          </div>
        </div>
      )}

      {/* 3. Preview Stage */}
      <div className="live-browser-stage" data-viewport={browser.viewport}>
        {browser.currentUrl && !browser.blocked ? (
          <div
            className={`live-browser-frame-shell viewport-${browser.viewport}`}
            style={
              activePreset.widthPx !== null
                ? { width: `${activePreset.widthPx}px`, maxWidth: '100%' }
                : undefined
            }
          >
            <div className="live-browser-frame-meta">
              <span className="live-browser-frame-origin">{browser.currentOrigin}</span>
              <span className="live-browser-frame-dims tabular-nums">
                {activePreset.label} · {activePreset.dimsLabel}
              </span>
            </div>
            <iframe
              key={`${browser.currentUrl}:${browser.reloadNonce}`}
              ref={iframeRef}
              className="live-browser-iframe"
              title={`Live Browser Preview (${browser.currentUrl})`}
              src={browser.currentUrl}
              sandbox="allow-scripts allow-forms allow-same-origin allow-popups"
              onLoad={handleIframeLoad}
              onError={handleIframeError}
            />
          </div>
        ) : (
          <div className="live-browser-empty">
            <div className="live-browser-empty-icon">
              <GlobeGlyph size={20} aria-hidden="true" />
            </div>
            <h3 className="live-browser-empty-title">Skarn Live Browser</h3>
            <p className="live-browser-empty-desc">
              Enter a local dev-server URL above or pick a preset below to preview and inspect runtime errors.
            </p>
            <div className="live-browser-empty-presets">
              {quickPresets.slice(0, 4).map((item) => (
                <button
                  key={item.url}
                  type="button"
                  className="live-browser-preset-chip"
                  onClick={() => liveBrowserStore.navigate(item.url, localOnly)}
                >
                  <span>{item.url}</span>
                </button>
              ))}
            </div>
          </div>
        )}
      </div>

      {/* 4. Collapsible Console & Error Drawer */}
      <div className={`live-browser-console${browser.consoleOpen ? ' is-open' : ''}`}>
        <div className="live-browser-console-bar">
          <button
            type="button"
            className="live-browser-console-toggle"
            aria-expanded={browser.consoleOpen}
            onClick={() => liveBrowserStore.toggleConsole()}
          >
            {browser.consoleOpen ? (
              <ChevronDown size={12} aria-hidden="true" />
            ) : (
              <ChevronUp size={12} aria-hidden="true" />
            )}
            <span>Console</span>
            <span className="live-browser-console-badge is-err tabular-nums">{errorCount} err</span>
            <span className="live-browser-console-badge is-warn tabular-nums">{warnCount} warn</span>
          </button>
          <div className="live-browser-console-actions">
            {browser.consoleEntries.length > 0 && (
              <button
                type="button"
                className="live-browser-console-clear"
                onClick={() => liveBrowserStore.clearConsole()}
              >
                Clear
              </button>
            )}
            <button
              type="button"
              className="live-browser-send-errors-btn"
              onClick={handleSendErrorsToAgent}
              title="Send captured console errors to Agent Composer"
            >
              <SendArrowGlyph size={11} aria-hidden="true" />
              <span>Send errors to Agent</span>
            </button>
          </div>
        </div>

        {browser.consoleOpen && (
          <div className="live-browser-console-body" role="log" aria-label="Browser console output">
            {browser.consoleEntries.length === 0 ? (
              <p className="live-browser-console-empty">
                No console warnings or errors captured for the current preview session.
              </p>
            ) : (
              <ul className="live-browser-console-list">
                {browser.consoleEntries.map((entry) => (
                  <li key={entry.id} className={`live-browser-console-row level-${entry.level}`}>
                    <span className="live-browser-console-level">{entry.level}</span>
                    <span className="live-browser-console-msg">{entry.message}</span>
                    {entry.source && (
                      <span className="live-browser-console-src tabular-nums">
                        {entry.source}
                        {entry.line ? `:${entry.line}` : ''}
                      </span>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>
        )}
      </div>
    </section>
  );
};
