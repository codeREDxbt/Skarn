// Skarn — Phase Z2/Z3 bottom dock (DESIGN §3.6, ARCHITECTURE §8.1).
//
// Spans the editor column only. Tab strip: PROBLEMS / TERMINAL plus the close ×.
// Every tab click and the × dispatch ToggleSurface per the routing table.
// The active view comes from the live layout store.
import { lazy, Suspense, useEffect, useState, useSyncExternalStore, type KeyboardEvent } from 'react';
import type { SurfaceId } from '../bridge/bridge';
import { getAppSnapshot, subscribeApp } from '../app/app-store';
import { agentStore } from '../features/agent/agent-store';
import { editorStore } from '../features/editor/editor-store';
import { getLayoutSnapshot, subscribeLayout, type LayoutState } from '../features/layout/layout-store';
import { layoutStore } from '../features/layout/layout-store';
import { Icon } from '../components/Icon';
import { ProblemsPanel } from '../features/dock/ProblemsPanel';
import { DecisionInspectorPanel } from '../features/dock/DecisionInspectorPanel';
// xterm is a substantial dependency; keep it out of the dock chunk until the
// terminal view is actually selected.
const TerminalPanel = lazy(async () => {
  const module = await import('../features/dock/TerminalPanel');
  return { default: module.TerminalPanel };
});
// CSS ownership follows the component (P1 startup split): ShellGrid loads this
// module lazily, so a closed dock never downloads dock.css. The slot skeleton
// in shell.css keeps the region laid out until the chunk arrives.
import '../styles/dock.css';

const BOTTOM_TABS: Array<{ surface: SurfaceId; label: string }> = [
  { surface: 'problems', label: 'Problems' },
  { surface: 'terminal', label: 'Terminal' },
  { surface: 'decisions', label: 'Decisions' },
];

function BottomDockContent({ view }: { view: SurfaceId }) {
  const isTerminal = view === 'terminal';
  // Once the terminal view is opened, keep it mounted while the dock shows
  // another view. Unmounting would dispose xterm and lose the scrollback;
  // TerminalCreated/TerminalOutput carry no replay, so the buffer cannot be
  // rebuilt from the backend.
  const [terminalMounted, setTerminalMounted] = useState(isTerminal);
  useEffect(() => {
    if (isTerminal) setTerminalMounted(true);
  }, [isTerminal]);

  return (
    <>
      {view === 'problems' ? <ProblemsPanel /> : null}
      {view === 'decisions' ? <DecisionInspectorPanel /> : null}
      {terminalMounted || isTerminal ? (
        <div className="terminal-host" hidden={!isTerminal}>
          <Suspense
            fallback={
              <div className="dock-panel terminal-panel" data-testid="terminal-panel" role="status">
                <span className="terminal-loading">Loading terminal…</span>
              </div>
            }
          >
            <TerminalPanel />
          </Suspense>
        </div>
      ) : null}
    </>
  );
}

const NO_ISSUES: readonly unknown[] = [];
const subscribeEditor = (listener: () => void) =>
  typeof editorStore.subscribe === 'function' ? editorStore.subscribe(listener) : () => undefined;
const subscribeAgent = (listener: () => void) =>
  typeof agentStore.subscribe === 'function' ? agentStore.subscribe(listener) : () => undefined;
const getBlockingIssuesCount = () =>
  typeof editorStore.getSnapshot === 'function'
    ? editorStore.getSnapshot().blockingIssues.length
    : NO_ISSUES.length;
const getDecisionTracesCount = () =>
  typeof agentStore.getSnapshot === 'function'
    ? agentStore.getSnapshot().allDecisionTraces.length
    : 0;

export function BottomDock() {
  const state: LayoutState = useSyncExternalStore(subscribeLayout, getLayoutSnapshot);
  const appState = useSyncExternalStore(subscribeApp, getAppSnapshot);
  const blockingIssuesCount = useSyncExternalStore(subscribeEditor, getBlockingIssuesCount);
  const decisionsCount = useSyncExternalStore(subscribeAgent, getDecisionTracesCount);
  const layout = state.layout;
  if (!layout) return null;
  const view = layout.bottom_view;

  const problemsCount = (appState.bootstrap?.diagnostics?.length ?? 0) + blockingIssuesCount;
  const tabCountFor = (surface: SurfaceId): number => {
    if (surface === 'problems') return problemsCount;
    if (surface === 'decisions') return decisionsCount;
    return 0;
  };

  const focusTab = (surface: SurfaceId) => {
    document.getElementById(`bottom-tab-${surface}`)?.focus();
  };

  // Roving tabindex + automatic activation (WAI-ARIA tabs pattern): moving to
  // another tab selects it, matching the pointer click handler. Moving onto the
  // already-selected tab only focuses it so Home/End never toggle the dock shut.
  const selectTab = (surface: SurfaceId) => {
    if (surface !== view) {
      void layoutStore.toggle(surface);
    }
    focusTab(surface);
  };

  const handleTabKeyDown = (event: KeyboardEvent<HTMLButtonElement>, index: number) => {
    const lastIndex = BOTTOM_TABS.length - 1;
    let nextIndex: number;
    if (event.key === 'ArrowRight') {
      nextIndex = (index + 1) % BOTTOM_TABS.length;
    } else if (event.key === 'ArrowLeft') {
      nextIndex = (index - 1 + BOTTOM_TABS.length) % BOTTOM_TABS.length;
    } else if (event.key === 'Home') {
      nextIndex = 0;
    } else if (event.key === 'End') {
      nextIndex = lastIndex;
    } else if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      void layoutStore.toggle(BOTTOM_TABS[index].surface);
      return;
    } else {
      return;
    }
    event.preventDefault();
    const next = BOTTOM_TABS[nextIndex];
    if (next) selectTab(next.surface);
  };

  return (
    <div className="bottom-dock">
      <div className="bottom-tabstrip" role="tablist" aria-label="Bottom dock views">
        {BOTTOM_TABS.map((tab, index) => {
          const count = tabCountFor(tab.surface);
          return (
            <button
              key={tab.surface}
              id={`bottom-tab-${tab.surface}`}
              type="button"
              role="tab"
              className={`bottom-tab${view === tab.surface ? ' is-active' : ''}`}
              aria-selected={view === tab.surface}
              aria-controls="bottom-dock-panel"
              tabIndex={view === tab.surface ? 0 : -1}
              onClick={() => void layoutStore.toggle(tab.surface)}
              onKeyDown={(event) => handleTabKeyDown(event, index)}
            >
              <span>{tab.label}</span>
              {count > 0 ? (
                <span className="bottom-tab-count tabular-nums" aria-hidden="true">
                  {count}
                </span>
              ) : null}
            </button>
          );
        })}
        <button
          type="button"
          className="bottom-close"
          aria-label="Close bottom dock"
          onClick={() => void layoutStore.toggle(layout.bottom_view)}
        >
          <Icon name="win-close" size={12} />
        </button>
      </div>
      <div
        id="bottom-dock-panel"
        className="bottom-content"
        role="tabpanel"
        aria-label={BOTTOM_TABS.find((tab) => tab.surface === view)?.label}
      >
        <BottomDockContent view={view} />
      </div>
    </div>
  );
}
