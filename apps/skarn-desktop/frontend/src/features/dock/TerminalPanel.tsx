// Skarn — integrated terminal (terminal slice).
//
// A real xterm.js surface wired to the TerminalCreate / TerminalInput /
// TerminalResize / TerminalClose commands and the TerminalCreated /
// TerminalOutput / TerminalExited events. Every row on screen comes from the
// backend PTY: there is no simulated prompt and no fabricated output. When the
// backend is missing, the panel says so and renders no terminal.
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent,
  type ReactNode,
} from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import '@xterm/xterm/css/xterm.css';
import { Icon } from '../../components/Icon';
import { StudioCallout, StudioEmptyState } from '../../components/StudioCallout';
import { currentEnvelopeContext } from '../../app/app-store';
import { editorStore } from '../editor/editor-store';
import {
  terminalStore,
  terminalTabLabel,
  type TerminalSession,
  type TerminalState,
} from './terminal-store';
import {
  prefersReducedMotion,
  readTerminalTheme,
  terminalFontFamily,
  terminalFontSize,
} from './terminal-theme';
import { findTerminalLinks, resolveWorkspacePath } from './terminal-links';

const INITIAL_COLS = 80;
const INITIAL_ROWS = 24;
const MAX_TERMINAL_COLS = 1000;
const MAX_TERMINAL_ROWS = 1000;

export type TerminalHandle = {
  focus: () => void;
  copySelection: () => Promise<boolean>;
  pasteClipboard: () => Promise<void>;
  find: (query: string, direction: 'next' | 'previous') => boolean;
};

function errorText(cause: unknown): string {
  if (typeof cause === 'object' && cause !== null) {
    const candidate = cause as { message?: unknown };
    if (typeof candidate.message === 'string') return candidate.message;
  }
  return cause instanceof Error ? cause.message : String(cause);
}

/** The first TerminalCreate grid. The view sends TerminalResize after fit. */
export function estimateTerminalGrid(element: HTMLElement | null): { cols: number; rows: number } {
  if (!element) return { cols: INITIAL_COLS, rows: INITIAL_ROWS };
  const rect = element.getBoundingClientRect();
  if (rect.width < 80 || rect.height < 40) {
    return { cols: INITIAL_COLS, rows: INITIAL_ROWS };
  }
  const cols = Math.min(MAX_TERMINAL_COLS, Math.max(20, Math.floor((rect.width - 24) / 7.2)));
  const rows = Math.min(MAX_TERMINAL_ROWS, Math.max(5, Math.floor((rect.height - 24) / 16)));
  return { cols, rows };
}

function TerminalView({
  session,
  active,
  register,
  onNotice,
  onNew,
  onClose,
}: {
  session: TerminalSession;
  active: boolean;
  register: (terminalId: string, handle: TerminalHandle | null) => void;
  onNotice: (message: string) => void;
  onNew: () => void;
  onClose: () => void;
}) {
  const hostRef = useRef<HTMLDivElement | null>(null);
  const terminalRef = useRef<Terminal | null>(null);
  const fitRef = useRef<() => void>(() => undefined);
  const activeRef = useRef(active);
  const [attempt, setAttempt] = useState(0);
  const [failure, setFailure] = useState<string | null>(null);
  activeRef.current = active;

  const copySelection = useCallback(async (): Promise<boolean> => {
    const terminal = terminalRef.current;
    if (!terminal) return false;
    const selection = terminal.getSelection();
    if (selection === '') {
      onNotice('Select terminal text to copy.');
      return false;
    }
    try {
      await navigator.clipboard.writeText(selection);
      onNotice('Copied the terminal selection.');
      return true;
    } catch {
      onNotice('The clipboard is unavailable; the selection was not copied.');
      return false;
    }
  }, [onNotice]);

  const pasteClipboard = useCallback(async (): Promise<void> => {
    const terminal = terminalRef.current;
    if (!terminal) return;
    try {
      const text = await navigator.clipboard.readText();
      if (text === '') {
        onNotice('The clipboard is empty.');
        return;
      }
      terminal.paste(text);
      onNotice('Pasted from the clipboard.');
    } catch {
      onNotice('The clipboard is unavailable; nothing was pasted.');
    }
  }, [onNotice]);

  useEffect(() => {
    const host = hostRef.current;
    if (!host) return;
    const terminalId = session.terminal_id;
    let terminal: Terminal | null = null;
    let fitAddon: FitAddon | null = null;
    let mutationObserver: MutationObserver | null = null;
    let resizeObserver: ResizeObserver | null = null;
    let lastCols = 0;
    let lastRows = 0;

    setFailure(null);
    try {
      terminal = new Terminal({
        allowProposedApi: false,
        allowTransparency: false,
        convertEol: false,
        cursorBlink: !prefersReducedMotion(),
        cursorStyle: 'bar',
        fontFamily: terminalFontFamily(),
        fontSize: terminalFontSize(),
        lineHeight: 1.2,
        minimumContrastRatio: 1,
        rightClickSelectsWord: true,
        scrollback: 5000,
        theme: readTerminalTheme(),
      });
      fitAddon = new FitAddon();
      terminal.loadAddon(fitAddon);
      terminal.open(host);
      terminalRef.current = terminal;
    } catch (cause) {
      setFailure(errorText(cause));
      terminal?.dispose();
      terminalRef.current = null;
      return;
    }

    const live = terminal;
    const fit = fitAddon;

    const safeFit = () => {
      if (host.clientWidth <= 0 || host.clientHeight <= 0) return;
      try {
        fit.fit();
      } catch {
        // A hidden or zero-sized tab cannot be measured; the observer retries.
      }
    };
    fitRef.current = safeFit;

    const sendResize = (cols: number, rows: number) => {
      if (cols <= 0 || rows <= 0) return;
      if (cols === lastCols && rows === lastRows) return;
      lastCols = cols;
      lastRows = rows;
      const ctx = currentEnvelopeContext();
      if (ctx) terminalStore.sendResize(terminalId, cols, rows, ctx);
    };

    const dataDisposable = live.onData((data) => {
      const ctx = currentEnvelopeContext();
      if (ctx) terminalStore.sendInput(terminalId, data, ctx);
    });
    const resizeDisposable = live.onResize(({ cols, rows }) => sendResize(cols, rows));
    const outputUnsubscribe = terminalStore.subscribeOutput(terminalId, (data) => live.write(data));

    const linkProvider = live.registerLinkProvider?.({
      provideLinks: (bufferLineNumber: number, callback: (links: Array<{
        range: { start: { x: number; y: number }; end: { x: number; y: number } };
        text: string;
        activate: () => void;
      }> | undefined) => void) => {
        const line = terminalRef.current?.buffer.active.getLine(bufferLineNumber - 1)?.translateToString() ?? '';
        const links = findTerminalLinks(line);
        callback(links.length === 0 ? undefined : links.map((link) => ({
          range: {
            start: { x: link.start + 1, y: bufferLineNumber },
            end: { x: link.start + link.length, y: bufferLineNumber },
          },
          text: line.slice(link.start, link.start + link.length),
          activate: () => {
            const target = resolveWorkspacePath(link.path, editorStore.getSnapshot().workspaceRoot);
            if (!target) {
              onNotice('That terminal path is outside the open workspace.');
              return;
            }
            void editorStore.openPathAtLine(target, link.line);
          },
        })));
      },
    });

    let previousMatch: { query: string; row: number; column: number } | null = null;
    const find = (query: string, direction: 'next' | 'previous'): boolean => {
      const needle = query.toLocaleLowerCase();
      if (!needle) return false;
      const buffer = live.buffer.active;
      const matches: Array<{ row: number; column: number }> = [];
      for (let row = 0; row < buffer.length; row += 1) {
        const text = buffer.getLine(row)?.translateToString() ?? '';
        const lower = text.toLocaleLowerCase();
        for (let column = lower.indexOf(needle); column >= 0; column = lower.indexOf(needle, column + 1)) {
          matches.push({ row, column });
        }
      }
      if (!matches.length) return false;
      const index = previousMatch?.query === needle
        ? matches.findIndex((match) => match.row === previousMatch?.row && match.column === previousMatch?.column)
        : -1;
      const next = matches[index < 0 ? (direction === 'next' ? 0 : matches.length - 1) : (index + (direction === 'next' ? 1 : -1) + matches.length) % matches.length];
      previousMatch = { query: needle, ...next };
      live.select(next.column, next.row, query.length);
      live.scrollToLine(next.row);
      return true;
    };

    live.attachCustomKeyEventHandler((event) => {
      if (event.type !== 'keydown') return true;
      const modifier = event.ctrlKey || event.metaKey;
      if (modifier && event.shiftKey && event.code === 'KeyC') {
        void copySelection();
        return false;
      }
      if (modifier && event.shiftKey && event.code === 'KeyV') {
        void pasteClipboard();
        return false;
      }
      if (modifier && !event.shiftKey && event.code === 'KeyF') {
        event.preventDefault();
        document.getElementById('terminal-search')?.focus();
        return false;
      }
      if (modifier && !event.shiftKey && event.code === 'KeyC' && live.hasSelection()) {
        void copySelection();
        return false;
      }
      return true;
    });

    const applyTheme = () => {
      live.options.theme = readTerminalTheme();
      live.options.fontFamily = terminalFontFamily();
      live.options.fontSize = terminalFontSize();
      live.options.cursorBlink = !prefersReducedMotion();
      safeFit();
    };

    lastCols = live.cols;
    lastRows = live.rows;
    safeFit();
    if (activeRef.current) live.focus();

    if (typeof MutationObserver !== 'undefined') {
      mutationObserver = new MutationObserver(applyTheme);
      mutationObserver.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ['data-theme', 'data-reduced-motion'],
      });
    }
    if (typeof ResizeObserver !== 'undefined') {
      resizeObserver = new ResizeObserver(() => safeFit());
      resizeObserver.observe(host);
    }

    register(terminalId, {
      focus: () => live.focus(),
      copySelection,
      pasteClipboard,
      find,
    });

    return () => {
      register(terminalId, null);
      dataDisposable.dispose();
      resizeDisposable.dispose();
      outputUnsubscribe();
      linkProvider?.dispose();
      mutationObserver?.disconnect();
      resizeObserver?.disconnect();
      fitRef.current = () => undefined;
      terminalRef.current = null;
      live.dispose();
    };
  }, [session.terminal_id, attempt, copySelection, pasteClipboard, register, onNotice]);

  useEffect(() => {
    if (!active || failure) return;
    fitRef.current();
    terminalRef.current?.focus();
  }, [active, failure]);

  return (
    <div
      className={`terminal-view${active ? ' is-active' : ''}`}
      id={`terminal-panel-${session.terminal_id}`}
      role="tabpanel"
      aria-labelledby={`terminal-tab-${session.terminal_id}`}
      aria-hidden={!active}
      data-terminal-id={session.terminal_id}
    >
      {session.status === 'exited' ? (
        <StudioCallout
          tone="warning"
          compact
          role="status"
          testId="terminal-exit-banner"
          className="terminal-callout"
          headline={`Process exited with code ${session.exit_code ?? 'unknown'}`}
          actions={
            <>
              <button type="button" className="studio-callout-btn" onClick={onNew}>
                New terminal
              </button>
              <button type="button" className="studio-callout-btn" onClick={onClose}>
                Close tab
              </button>
            </>
          }
        />
      ) : null}

      {failure ? (
        <StudioCallout
          tone="danger"
          compact
          role="alert"
          className="terminal-callout"
          headline={`Terminal view failed to start: ${failure}`}
          action={{
            label: 'Retry view',
            onClick: () => {
              setFailure(null);
              setAttempt((value) => value + 1);
            },
          }}
        />
      ) : (
        <div
          ref={hostRef}
          className="terminal-xterm"
          data-testid={`terminal-xterm-${session.terminal_id}`}
          onMouseDown={() => terminalRef.current?.focus()}
        />
      )}
    </div>
  );
}

function ActionButton({
  label,
  icon,
  onClick,
  disabled,
}: {
  label: string;
  icon: 'plus' | 'copy' | 'paste' | 'close';
  onClick: () => void;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      className="terminal-action"
      aria-label={label}
      title={label}
      onClick={onClick}
      disabled={disabled}
    >
      <Icon name={icon} size={12} />
    </button>
  );
}

export function TerminalPanel() {
  const state: TerminalState = useSyncExternalStore(terminalStore.subscribe, terminalStore.getSnapshot);
  const bodyRef = useRef<HTMLDivElement | null>(null);
  const handles = useRef(new Map<string, TerminalHandle>());
  const started = useRef(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [searchQuery, setSearchQuery] = useState('');

  const register = useCallback((terminalId: string, handle: TerminalHandle | null) => {
    if (handle) handles.current.set(terminalId, handle);
    else handles.current.delete(terminalId);
  }, []);

  const startTerminal = useCallback(() => {
    const ctx = currentEnvelopeContext();
    if (!ctx) {
      terminalStore.reportError(
        'Open a folder before starting a terminal. The terminal needs a workspace.',
      );
      return;
    }
    const { cols, rows } = estimateTerminalGrid(bodyRef.current);
    void terminalStore.requestCreate(cols, rows, ctx);
  }, []);

  // Opening the dock starts one shell. A create failure stays visible instead
  // of silently retrying, so a missing backend looks missing.
  useEffect(() => {
    if (started.current) return;
    started.current = true;
    if (terminalStore.getSnapshot().sessions.length > 0) return;
    startTerminal();
  }, [startTerminal]);

  const activeSession = state.sessions.find((session) => session.terminal_id === state.active_id);

  const activate = (terminalId: string) => {
    terminalStore.activate(terminalId);
    handles.current.get(terminalId)?.focus();
  };

  const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const last = state.sessions.length - 1;
    let nextIndex: number;
    if (event.key === 'ArrowRight') nextIndex = (index + 1) % state.sessions.length;
    else if (event.key === 'ArrowLeft') nextIndex = (index - 1 + state.sessions.length) % state.sessions.length;
    else if (event.key === 'Home') nextIndex = 0;
    else if (event.key === 'End') nextIndex = last;
    else return;
    event.preventDefault();
    const next = state.sessions[nextIndex];
    if (next) activate(next.terminal_id);
  };

  const closeSession = (terminalId: string) => {
    const ctx = currentEnvelopeContext();
    if (!ctx) {
      terminalStore.reportError('The terminal cannot be closed without a workspace context.');
      return;
    }
    void terminalStore.close(terminalId, ctx);
  };

  const copy = () => {
    const handle = state.active_id ? handles.current.get(state.active_id) : undefined;
    void (handle?.copySelection() ?? Promise.resolve(false));
  };
  const paste = () => {
    const handle = state.active_id ? handles.current.get(state.active_id) : undefined;
    void handle?.pasteClipboard();
  };
  const searchTerminal = (direction: 'next' | 'previous') => {
    const handle = state.active_id ? handles.current.get(state.active_id) : undefined;
    if (!handle || !handle.find(searchQuery, direction)) setNotice('No terminal match found.');
  };

  let body: ReactNode;
  if (state.sessions.length > 0) {
    body = (
      <>
        {state.sessions.map((session) => (
          <TerminalView
            key={session.terminal_id}
            session={session}
            active={session.terminal_id === state.active_id}
            register={register}
            onNotice={setNotice}
            onNew={startTerminal}
            onClose={() => closeSession(session.terminal_id)}
          />
        ))}
      </>
    );
  } else if (state.error) {
    body = null;
  } else {
    body = (
      <StudioEmptyState
        role="status"
        className="terminal-empty"
        title={state.creating ? 'Starting shell…' : 'No terminal session running'}
        detail={
          state.creating
            ? 'Waiting for the backend to create a real shell.'
            : 'Start a shell to use the integrated terminal.'
        }
        action={
          !state.creating
            ? { label: 'Start terminal', onClick: startTerminal }
            : undefined
        }
      />
    );
  }

  return (
    <div className="dock-panel terminal-panel" data-testid="terminal-panel">
      <div className="terminal-tabstrip">
        <div className="terminal-tabs" role="tablist" aria-label="Terminal sessions">
          {state.sessions.map((session, index) => {
            const label = terminalTabLabel(session, index);
            const selected = session.terminal_id === state.active_id;
            return (
              <div
                key={session.terminal_id}
                className={`terminal-tab${selected ? ' is-active' : ''}`}
              >
                <button
                  type="button"
                  role="tab"
                  id={`terminal-tab-${session.terminal_id}`}
                  className="terminal-tab-select"
                  aria-selected={selected}
                  aria-controls={`terminal-panel-${session.terminal_id}`}
                  tabIndex={selected ? 0 : -1}
                  title={`${session.shell} — ${session.cwd}`}
                  onClick={() => activate(session.terminal_id)}
                  onKeyDown={(event) => handleTabKeyDown(event, index)}
                >
                  {label}
                </button>
                <button
                  type="button"
                  className="terminal-tab-close"
                  aria-label={`Close ${label}`}
                  title={`Close ${label}`}
                  onClick={() => closeSession(session.terminal_id)}
                >
                  <Icon name="close" size={10} />
                </button>
              </div>
            );
          })}
          <ActionButton
            label="New terminal"
            icon="plus"
            onClick={startTerminal}
            disabled={state.creating}
          />
        </div>
        <div className="dock-toolbar-right">
          <label className="terminal-search-label" htmlFor="terminal-search">
            Find
          </label>
          <input
            id="terminal-search"
            className="terminal-search-input"
            type="search"
            value={searchQuery}
            onChange={(event) => setSearchQuery(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                searchTerminal(event.shiftKey ? 'previous' : 'next');
              }
              if (event.key === 'Escape') setSearchQuery('');
            }}
            placeholder="Search terminal"
            aria-label="Search terminal output"
          />
          <button
            type="button"
            className="terminal-action"
            aria-label="Find next terminal match"
            title="Find next terminal match"
            onClick={() => searchTerminal('next')}
            disabled={!activeSession || !searchQuery}
          >
            <span aria-hidden="true">⌕</span>
          </button>
          <ActionButton label="Copy terminal selection" icon="copy" onClick={copy} disabled={!activeSession} />
          <ActionButton label="Paste into terminal" icon="paste" onClick={paste} disabled={!activeSession} />
        </div>
      </div>

      <div ref={bodyRef} className="terminal-body">
        {state.error ? (
          <StudioCallout
            tone="danger"
            compact
            role="alert"
            testId="terminal-error"
            className="terminal-callout"
            headline={state.error}
            actions={
              <>
                {state.sessions.length === 0 ? (
                  <button type="button" className="studio-callout-btn" onClick={startTerminal}>
                    Retry
                  </button>
                ) : null}
                <button
                  type="button"
                  className="studio-callout-btn"
                  onClick={() => terminalStore.dismissError()}
                >
                  Dismiss
                </button>
              </>
            }
          />
        ) : null}
        {body}
        <span className="terminal-notice" role="status" aria-live="polite">
          {notice}
        </span>
      </div>
    </div>
  );
}
