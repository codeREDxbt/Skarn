// Skarn — Phase Z2 shell grid (DESIGN §1).
//
// The seven-region workbench: `grid-template-rows: titlebar 1fr statusbar`;
// the middle row is the six-column workbench grid (activity bar | sidebar |
// handle track | center column | handle track | agent dock); the center
// column stacks editor | handle track | bottom dock. Region sizes are NOT
// tokens — they arrive from Rust (bootstrap.layout / layout_constraints)
// and reach CSS as inline custom properties on this container; the drag
// preview writes the same properties through `el.style.setProperty`
// (ARCHITECTURE §6.2's CSP-safe path). Handle tracks collapse to 0
// together with their region.
import {
  lazy,
  Suspense,
  useEffect,
  useRef,
  useState,
  useSyncExternalStore,
  type CSSProperties,
} from 'react';
import type { BootstrapState, RegionId } from '../bridge/bridge';
import {
  displayedSize,
  getLayoutSnapshot,
  layoutStore,
  regionOpen,
  subscribeLayout,
  type LayoutState,
} from '../features/layout/layout-store';
import { getAppSnapshot, subscribeApp } from '../app/app-store';
import { liveBrowserStore } from '../features/browser/live-browser-store';
import type { CommandSpec } from '../features/keymap/commands';
import { TitleBar } from './TitleBar';
import { ActivityBar } from './ActivityBar';
import { EditorRegion } from './EditorRegion';
import { StatusBar } from './StatusBar';
import { ResizeHandle } from './ResizeHandle';

// P1 startup split: the sidebar carries four view graphs (files/search/git/
// settings) plus the agent rail, and the dock carries three panels — both keep
// their JS *and* CSS out of first paint. Each is only rendered while its region
// is open, so a closed region never requests its chunk. Phase 8's Workflows
// panel (8d) adds a fifth route; it is itself a nested lazy chunk inside this
// one, so opening the sidebar on another activity never downloads it.
const PrimarySidebar = lazy(async () => {
  const module = await import('./PrimarySidebar');
  return { default: module.PrimarySidebar };
});
// The agent dock carries the agent transcript, presence orbs and card library —
// a second large graph. Keep it out of the shell's first paint (Z6 split).
const AgentDock = lazy(async () => {
  const module = await import('./AgentDock');
  return { default: module.AgentDock };
});
const BottomDock = lazy(async () => {
  const module = await import('./BottomDock');
  return { default: module.BottomDock };
});
const LiveBrowserPanel = lazy(async () => {
  const module = await import('../features/browser/LiveBrowserPanel');
  return { default: module.LiveBrowserPanel };
});

const REGION_PROPERTY: Record<RegionId, string> = {
  primary_sidebar: '--sidebar-w',
  agent_dock: '--agent-w',
  bottom_dock: '--bottom-h',
};

function px(value: number): string {
  return `${value}px`;
}

export type ShellGridProps = {
  bootstrap: BootstrapState;
  commands: CommandSpec[];
  onRunCommand: (id: CommandSpec['id']) => void;
  onOpenConnect?: () => void;
  settingsOpen?: boolean;
  onOpenSettings?: () => void;
};

export function ShellGrid({
  bootstrap,
  commands,
  onRunCommand,
  onOpenConnect,
  settingsOpen = false,
  onOpenSettings,
}: ShellGridProps) {
  const state: LayoutState = useSyncExternalStore(subscribeLayout, getLayoutSnapshot);
  const shellRef = useRef<HTMLDivElement>(null);
  const workbenchRef = useRef<HTMLDivElement>(null);
  const activityBarRef = useRef<HTMLDivElement>(null);
  const [viewMode, setViewMode] = useState<'agent' | 'split' | 'editor'>('split');
  const browserState = useSyncExternalStore(
    liveBrowserStore.subscribe,
    liveBrowserStore.getSnapshot,
  );
  const browserOpen = browserState.open;
  const appState = useSyncExternalStore(subscribeApp, getAppSnapshot);
  const localOnly = Boolean(
    appState.bootstrap?.settings.effective_local_only ??
      appState.bootstrap?.settings.workspace_local_only ??
      appState.bootstrap?.settings.local_only ??
      false,
  );

  useEffect(() => {
    liveBrowserStore.enforceLocalOnly(localOnly);
  }, [localOnly]);

  // Measured geometry feeds the clamping math (the editor-floor and the
  // 50%-of-workbench ceiling). The activity bar width is measured from the
  // real element — never a literal.
  useEffect(() => {
    const workbench = workbenchRef.current;
    const activityBar = activityBarRef.current;
    if (!workbench || !activityBar) return;
    const measure = () => {
      layoutStore.setWorkbenchBox({
        width: workbench.getBoundingClientRect().width,
        height: workbench.getBoundingClientRect().height,
        activityBarWidth: activityBar.getBoundingClientRect().width,
      });
      // Re-clamp open regions after measuring so an OS window resize cannot
      // crush the editor column or overflow the docks (no IPC, local only).
      layoutStore.reclampToWorkbench();
    };
    measure();
    if (typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(measure);
    observer.observe(workbench);
    observer.observe(activityBar);
    return () => observer.disconnect();
  }, []);

  // The dedicated agent window exposes its own exit switch; route it back into
  // the same view-mode state the title bar and activity bar own.
  useEffect(() => {
    const onSetViewMode = (event: Event) => {
      const mode = (event as CustomEvent<{ mode?: unknown }>).detail?.mode;
      if (mode === 'agent' || mode === 'split' || mode === 'editor') {
        setViewMode(mode);
        const layout = layoutStore.getSnapshot().layout;
        if ((mode === 'agent' || mode === 'split') && layout && !regionOpen(layout, 'agent_dock')) {
          void layoutStore.toggle('agent');
        }
      }
    };
    window.addEventListener('skarn:set-view-mode', onSetViewMode);
    return () => window.removeEventListener('skarn:set-view-mode', onSetViewMode);
  }, []);

  // The drag preview: a direct CSSOM write, zero IPC, zero re-render
  // (ARCHITECTURE §3.1/§6.2).
  const onPreview = (region: RegionId, sizePx: number) => {
    shellRef.current?.style.setProperty(REGION_PROPERTY[region], px(sizePx));
  };

  const { layout, constraints } = state;
  if (!layout || !constraints) return null;

  const hitZone = constraints.resize_hit_zone_min_px;
  const sidebarOpen = regionOpen(layout, 'primary_sidebar');
  const agentOpen = regionOpen(layout, 'agent_dock');
  const bottomOpen = regionOpen(layout, 'bottom_dock');

  const style = {
    '--sidebar-w': px(displayedSize(state, 'primary_sidebar')),
    '--agent-w': px(displayedSize(state, 'agent_dock')),
    '--bottom-h': px(displayedSize(state, 'bottom_dock')),
    '--hit-zone-sidebar': sidebarOpen ? px(hitZone) : '0px',
    '--hit-zone-agent': agentOpen ? px(hitZone) : '0px',
    '--hit-zone-bottom': bottomOpen ? px(hitZone) : '0px',
  } as CSSProperties;

  return (
    <div ref={shellRef} className={`shell${state.dragging !== null ? ' is-dragging' : ''}`} style={style}>
      <TitleBar
        commands={commands}
        onRunCommand={onRunCommand}
        bootstrap={bootstrap}
        viewMode={agentOpen ? viewMode : 'editor'}
        onToggleBrowser={() => liveBrowserStore.toggleOpen()}
        onSelectViewMode={(mode) => {
          setViewMode(mode);
          if ((mode === 'agent' || mode === 'split') && !agentOpen) {
            void layoutStore.toggle('agent');
          }
        }}
      />
      <div
        className="workbench"
        ref={workbenchRef}
        data-view-mode={agentOpen ? viewMode : 'editor'}
        data-sidebar-open={sidebarOpen ? 'true' : 'false'}
        data-bottom-open={bottomOpen ? 'true' : 'false'}
        data-agent-open={agentOpen ? 'true' : 'false'}
        data-browser-open={browserOpen ? 'true' : 'false'}
      >
        <nav className="activitybar" aria-label="Activity bar" ref={activityBarRef}>
          <ActivityBar
            bootstrap={bootstrap}
            settingsOpen={settingsOpen}
            onOpenSettings={onOpenSettings}
            viewMode={agentOpen ? viewMode : 'editor'}
            onSelectViewMode={(mode) => {
              setViewMode(mode);
              if ((mode === 'agent' || mode === 'split') && !agentOpen) {
                void layoutStore.toggle('agent');
              }
            }}
          />
        </nav>
        {sidebarOpen ? (
          <aside className="primary-sidebar-slot" aria-label="Primary sidebar">
            <Suspense fallback={<div className="primary-sidebar-loading" aria-busy="true" />}>
              <PrimarySidebar bootstrap={bootstrap} />
            </Suspense>
          </aside>
        ) : null}
        {sidebarOpen ? (
          <div className="handle-track handle-track-sidebar">
            <ResizeHandle region="primary_sidebar" onPreview={onPreview} />
          </div>
        ) : null}
        <div className="center" role="presentation">
          <div className="center-panes">
            <main className="editor-region-slot" aria-label="Editor">
              <EditorRegion />
            </main>
            {browserOpen ? (
              <aside className="live-browser-slot" aria-label="Live Browser">
                <Suspense fallback={<div className="live-browser-loading" aria-busy="true" />}>
                  <LiveBrowserPanel onClose={() => liveBrowserStore.setOpen(false)} />
                </Suspense>
              </aside>
            ) : null}
          </div>
          {bottomOpen ? (
            <div className="handle-track handle-track-bottom">
              <ResizeHandle region="bottom_dock" onPreview={onPreview} />
            </div>
          ) : null}
          {bottomOpen ? (
            <section className="bottom-dock-slot" aria-label="Bottom dock">
              <Suspense fallback={<div className="bottom-dock-loading" aria-busy="true" />}>
                <BottomDock />
              </Suspense>
            </section>
          ) : null}
        </div>
        {agentOpen ? (
          <div className="handle-track handle-track-agent">
            <ResizeHandle region="agent_dock" onPreview={onPreview} />
          </div>
        ) : null}
        {agentOpen ? (
          <aside className="agent-dock-slot" aria-label="Agent dock">
            <Suspense fallback={<div className="agent-dock-loading" aria-busy="true" />}>
              <AgentDock bootstrap={bootstrap} onExit={(mode) => setViewMode(mode)} />
            </Suspense>
          </aside>
        ) : null}
      </div>
      <StatusBar bootstrap={bootstrap} onOpenConnect={onOpenConnect} />
    </div>
  );
}
