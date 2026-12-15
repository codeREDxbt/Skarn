// Skarn — Studio v3 Calm 3-Zone Titlebar (40px, matte mineral, 1px bottom hairline).
import { useCallback, useEffect, useLayoutEffect, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Icon } from '../components/Icon';
import {
  AgentsWindowGlyph,
  ChevronDown,
  GlobeGlyph,
  Search,
  Setting2,
  SidebarLeft,
  SidebarRight,
  TerminalPromptGlyph,
  VerifiedCheckGlyph,
} from '../components/icons';
import { NotificationCenter } from '../components/NotificationCenter';
import { SkarnMark } from '../components/SkarnMark';
import {
  MENU_COMMAND_IDS,
  paletteCommands,
  type CommandId,
  type CommandSpec,
} from '../features/keymap/commands';
import type { BootstrapState } from '../bridge/bridge';
import { getAppSnapshot, subscribeApp } from '../app/app-store';
import { agentStore } from '../features/agent/agent-store';
import { liveBrowserStore } from '../features/browser/live-browser-store';
import { getLayoutSnapshot, regionOpen, subscribeLayout } from '../features/layout/layout-store';
import { ProjectSwitcherPopover } from '../features/agent/components/ProjectSwitcherPopover';
import { computeClampedPopoverPosition, type ClampedPopoverStyle } from '../features/agent/components/popover-clamp';
import { SubagentPets } from '../features/agent/components/SubagentPets';

type MenuKind = 'file' | 'edit' | 'view' | 'help';
type ViewMode = 'agent' | 'split' | 'editor';

const MENU_LABEL: Record<MenuKind, string> = {
  file: 'File',
  edit: 'Edit',
  view: 'View',
  help: 'Help',
};

const VIEW_MODE_OPTIONS: Array<{ value: ViewMode; label: string }> = [
  { value: 'agent', label: 'Agent' },
  { value: 'split', label: 'Split' },
  { value: 'editor', label: 'Editor' },
];

function menuCommands(commands: CommandSpec[], kind: MenuKind): CommandSpec[] {
  if (kind === 'view') return paletteCommands(commands);
  const ids: CommandId[] = MENU_COMMAND_IDS[kind];
  return ids
    .map((id) => commands.find((command) => command.id === id))
    .filter((command): command is CommandSpec => command !== undefined);
}

function TitleBarMenu({
  kind,
  commands,
  onRunCommand,
}: {
  kind: MenuKind;
  commands: CommandSpec[];
  onRunCommand: (id: CommandSpec['id']) => void;
}) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const buttonRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      if (rootRef.current && event.target instanceof Node && !rootRef.current.contains(event.target)) {
        setOpen(false);
      }
    };
    window.addEventListener('pointerdown', onPointerDown);
    return () => window.removeEventListener('pointerdown', onPointerDown);
  }, [open]);

  useEffect(() => {
    if (open) {
      const first = rootRef.current?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])');
      first?.focus();
    } else {
      if (rootRef.current && document.activeElement instanceof Node && rootRef.current.contains(document.activeElement)) {
        buttonRef.current?.focus();
      }
    }
  }, [open]);

  const close = () => setOpen(false);
  const items = menuCommands(commands, kind);

  const onMenuKeyDown = (event: React.KeyboardEvent) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      close();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    const menuItems = Array.from(
      rootRef.current?.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])') ?? [],
    );
    if (menuItems.length === 0) return;
    event.preventDefault();
    const current = menuItems.indexOf(document.activeElement as HTMLElement);
    let next = current;
    if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = menuItems.length - 1;
    else if (event.key === 'ArrowDown') next = current < 0 ? 0 : (current + 1) % menuItems.length;
    else if (event.key === 'ArrowUp') next = current < 0 ? menuItems.length - 1 : (current - 1 + menuItems.length) % menuItems.length;
    menuItems[next]?.focus();
  };

  return (
    <div ref={rootRef} className="titlebar-menu" onKeyDown={onMenuKeyDown}>
      <button
        ref={buttonRef}
        type="button"
        className={`titlebar-menu-button${open ? ' is-open' : ''}`}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((value) => !value)}
      >
        {MENU_LABEL[kind]}
      </button>
      {open ? (
        <div className="titlebar-dropdown" role="menu" aria-label={`${MENU_LABEL[kind]} menu`}>
          {items.map((command) => (
            <button
              key={command.id}
              type="button"
              role="menuitem"
              className="titlebar-menu-item"
              onClick={() => {
                close();
                onRunCommand(command.id);
              }}
            >
              <span>{command.title}</span>
              {command.shortcut ? <span className="titlebar-menu-key">{command.shortcut}</span> : null}
            </button>
          ))}
        </div>
      ) : null}
    </div>
  );
}

function ViewModeDropdown({
  viewMode,
  onSelectViewMode,
}: {
  viewMode: ViewMode;
  onSelectViewMode: (mode: ViewMode) => void;
}) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [popoverPos, setPopoverPos] = useState<ClampedPopoverStyle | null>(null);

  const active = VIEW_MODE_OPTIONS.find((opt) => opt.value === viewMode) ?? VIEW_MODE_OPTIONS[1];

  const updatePosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === 'undefined') return;
    const triggerRect = triggerEl.getBoundingClientRect();
    const popRect = menuRef.current?.getBoundingClientRect();
    const popWidth = popRect && popRect.width > 0 ? popRect.width : 144;
    const popHeight = popRect && popRect.height > 0 ? popRect.height : 120;
    setPopoverPos(
      computeClampedPopoverPosition(
        triggerRect,
        { width: popWidth, height: popHeight },
        { width: window.innerWidth, height: window.innerHeight },
        { preferredPlacement: 'down', align: 'right', maxWidthCap: 200, margin: 8, gap: 6 },
      ),
    );
  }, []);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    window.addEventListener('pointerdown', onPointerDown);
    return () => window.removeEventListener('pointerdown', onPointerDown);
  }, [open]);

  useLayoutEffect(() => {
    if (!open) {
      setPopoverPos(null);
      return;
    }
    updatePosition();
    const reclamp = () => updatePosition();
    window.addEventListener('resize', reclamp);
    window.addEventListener('scroll', reclamp, true);
    return () => {
      window.removeEventListener('resize', reclamp);
      window.removeEventListener('scroll', reclamp, true);
    };
  }, [open, updatePosition]);

  const closeAndFocus = () => {
    setOpen(false);
    triggerRef.current?.focus();
  };

  const menuStyle: React.CSSProperties = popoverPos
    ? {
        position: 'fixed',
        left: `${popoverPos.left}px`,
        top: `${popoverPos.top}px`,
        maxWidth: `${popoverPos.maxWidth}px`,
        maxHeight: `${popoverPos.maxHeight}px`,
      }
    : { position: 'fixed', left: '8px', top: '44px' };

  const menuNode = open ? (
    <div
      ref={menuRef}
      style={menuStyle}
      className="studio-menu-popover"
      role="menu"
      aria-label="Workbench view mode"
      onKeyDown={(event) => {
        if (event.key === 'Escape') {
          event.preventDefault();
          event.stopPropagation();
          closeAndFocus();
        }
      }}
    >
      <div className="studio-menu-header">
        <span>Layout</span>
      </div>
      {VIEW_MODE_OPTIONS.map((option) => {
        const selected = option.value === viewMode;
        return (
          <button
            key={option.value}
            type="button"
            role="menuitemradio"
            aria-checked={selected}
            className={`studio-menu-item${selected ? ' is-selected' : ''}`}
            onClick={() => {
              onSelectViewMode(option.value);
              closeAndFocus();
            }}
          >
            <span className="studio-menu-check" aria-hidden="true">
              {selected ? <VerifiedCheckGlyph size={12} /> : null}
            </span>
            <span className="studio-menu-label">{option.label}</span>
          </button>
        );
      })}
    </div>
  ) : null;

  return (
    <div ref={rootRef} className="studio-menu-root">
      <button
        ref={triggerRef}
        type="button"
        className={`studio-menu-trigger${open ? ' is-open' : ''}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Workbench view: ${active.label}`}
        title="Workbench view mode"
        onClick={() => setOpen((value) => !value)}
      >
        <span>{active.label}</span>
        <ChevronDown size={11} aria-hidden="true" />
      </button>
      {menuNode &&
        (typeof document !== 'undefined' ? createPortal(menuNode, document.body) : menuNode)}
    </div>
  );
}

export function WindowControls() {
  const [maximized, setMaximized] = useState(false);

  useEffect(() => {
    let unlisten: (() => void) | undefined;
    let disposed = false;
    withCurrentWindow((win) => {
      const update = () => {
        void win
          .isMaximized()
          .then((value) => { if (!disposed) setMaximized(value); })
          .catch(() => undefined);
      };
      update();
      void win
        .onResized(update)
        .then((stop) => {
          if (disposed) stop();
          else unlisten = stop;
        })
        .catch(() => undefined);
    });
    return () => { disposed = true; unlisten?.(); };
  }, []);

  return (
    <div className="titlebar-window-controls">
      <button
        type="button"
        className="window-control window-control-min"
        aria-label="Minimize window"
        title="Minimize"
        onClick={() => withCurrentWindow((win) => void win.minimize())}
      >
        <Icon name="win-min" />
      </button>
      <button
        type="button"
        className="window-control window-control-max"
        aria-label={maximized ? 'Restore window' : 'Maximize window'}
        title={maximized ? 'Restore' : 'Maximize'}
        onClick={() => withCurrentWindow((win) => void win.toggleMaximize())}
      >
        <Icon name={maximized ? 'win-restore' : 'win-max'} />
      </button>
      <button
        type="button"
        className="window-control window-control-close is-close"
        aria-label="Close window"
        title="Close"
        onClick={() => withCurrentWindow((win) => void win.close())}
      >
        <Icon name="close" />
      </button>
    </div>
  );
}

function withCurrentWindow(action: (win: ReturnType<typeof getCurrentWindow>) => void): void {
  try {
    action(getCurrentWindow());
  } catch {
    // Not running inside the Tauri WebView.
  }
}

export type TitleBarProps = {
  commands: CommandSpec[];
  onRunCommand: (id: CommandSpec['id']) => void;
  viewMode?: ViewMode;
  onSelectViewMode?: (mode: ViewMode) => void;
  onToggleBrowser?: () => void;
  bootstrap?: BootstrapState;
};

export function TitleBar({
  commands,
  onRunCommand,
  viewMode = 'split',
  onSelectViewMode,
  onToggleBrowser,
}: TitleBarProps) {
  useSyncExternalStore(subscribeApp, getAppSnapshot);
  const layoutState = useSyncExternalStore(subscribeLayout, getLayoutSnapshot);
  const agentState = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const browserState = useSyncExternalStore(liveBrowserStore.subscribe, liveBrowserStore.getSnapshot);
  const activeSubagentId =
    (agentState as { activeSubagentId?: string | null }).activeSubagentId ?? null;
  const hasPreviewSession = browserState.open || browserState.currentUrl !== null;

  const sidebarOpen = Boolean(layoutState.layout && regionOpen(layoutState.layout, 'primary_sidebar'));
  const agentOpen = Boolean(layoutState.layout && regionOpen(layoutState.layout, 'agent_dock'));
  const terminalOpen = Boolean(
    layoutState.layout &&
      regionOpen(layoutState.layout, 'bottom_dock') &&
      layoutState.layout.bottom_view === 'terminal',
  );

  return (
    <header className="titlebar" data-tauri-drag-region="">
      {/* Left Zone: Skarn mark + borderless sidebar toggle + File/Edit/View/Help menus */}
      <div className="titlebar-left" data-tauri-drag-region="">
        <span className="titlebar-mark" title="Skarn" data-tauri-drag-region="">
          <SkarnMark size={17} />
        </span>
        <button
          type="button"
          className="studio-icon-btn"
          aria-label="Toggle Primary Sidebar"
          aria-pressed={sidebarOpen}
          title="Toggle Primary Sidebar (Ctrl+B)"
          onClick={() => onRunCommand('skarn.togglePrimarySidebar')}
        >
          <SidebarLeft size={15} aria-hidden="true" />
        </button>
        <nav className="titlebar-menus" aria-label="Window menus">
          <TitleBarMenu kind="file" commands={commands} onRunCommand={onRunCommand} />
          <TitleBarMenu kind="edit" commands={commands} onRunCommand={onRunCommand} />
          <TitleBarMenu kind="view" commands={commands} onRunCommand={onRunCommand} />
          <TitleBarMenu kind="help" commands={commands} onRunCommand={onRunCommand} />
        </nav>
      </div>

      {/* Center Zone: Borderless workspace title + active subagent companions + matte drag space */}
      <div className="titlebar-center" data-tauri-drag-region="">
        <div className="titlebar-drag-spacer" data-tauri-drag-region="" />
        <ProjectSwitcherPopover compact placement="down" align="left" />
        <SubagentPets
          subagents={agentState.subagents}
          activeSessionId={agentState.activeSessionId}
          activeSubagentId={activeSubagentId}
          onSelectViewMode={onSelectViewMode}
        />
        <div className="titlebar-drag-spacer" data-tauri-drag-region="" />
      </div>

      {/* Right Zone: Layout dropdown + uniform 28x28 ghost utility toggles + Agents button + divider + Window controls */}
      <div className="titlebar-right">
        {onSelectViewMode && (
          <ViewModeDropdown viewMode={viewMode} onSelectViewMode={onSelectViewMode} />
        )}
        <button
          type="button"
          className="studio-icon-btn"
          onClick={() => onRunCommand('skarn.openCommandPalette')}
          title="Command Palette (Ctrl+Shift+P)"
          aria-label="Open Command Palette"
        >
          <Search size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="studio-icon-btn"
          onClick={() => onRunCommand('skarn.toggleBottomDock')}
          title="Toggle Terminal (Ctrl+J)"
          aria-label="Toggle Terminal"
          aria-pressed={terminalOpen}
        >
          <TerminalPromptGlyph size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="studio-icon-btn"
          onClick={() => onRunCommand('skarn.toggleAgentDock')}
          title="Toggle Agent Dock (Ctrl+L)"
          aria-label="Toggle Agent Dock"
          aria-pressed={agentOpen}
        >
          <SidebarRight size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className={`studio-icon-btn titlebar-browser-btn${browserState.open ? ' is-open' : ''}${hasPreviewSession ? ' has-session' : ''}`}
          onClick={() => (onToggleBrowser ? onToggleBrowser() : liveBrowserStore.toggleOpen())}
          onPointerDown={(event) => event.stopPropagation()}
          title={browserState.currentUrl ? `Live Browser (${browserState.currentUrl})` : 'Toggle Skarn Live Browser'}
          aria-label="Toggle Live Browser"
          aria-pressed={browserState.open}
        >
          <GlobeGlyph size={15} className="titlebar-browser-glyph" aria-hidden="true" />
          {hasPreviewSession && <span className="titlebar-browser-dot" aria-hidden="true" />}
        </button>
        <NotificationCenter />
        <button
          type="button"
          className="studio-icon-btn"
          onClick={() => onRunCommand('skarn.showSettings')}
          title="Settings (Ctrl+,)"
          aria-label="Open Settings"
        >
          <Setting2 size={14} aria-hidden="true" />
        </button>
        <button
          type="button"
          className="titlebar-agents-btn"
          title="Open Agents Window (Ctrl+Shift+Alt+A)"
          aria-label="Open Agents Window"
          onClick={() => onRunCommand('skarn.openAgentsWindow')}
        >
          <AgentsWindowGlyph size={14} aria-hidden="true" />
          <span className="titlebar-agents-label">Agents</span>
        </button>
        <span className="titlebar-divider" aria-hidden="true" />
        <WindowControls />
      </div>
    </header>
  );
}
