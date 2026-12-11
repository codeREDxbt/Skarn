// Skarn Studio v3 — Clean Project / "No Project" (Scratch) Switcher Popover.
//
// Lets the user inspect the active project, toggle into "Work without a project"
// (`clear_active_project`), 1-click switch to any recent project (`select_project`),
// or open a new folder via the native picker.
import React, { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { createPortal } from 'react-dom';
import type { RecentProjectDto } from '../../../bridge/bridge';
import {
  ChevronDown,
  CloseIcon,
  ExplorerFilesGlyph,
  Folder,
  FolderOpen,
  Plus,
  SearchIcon,
  VerifiedCheckGlyph,
} from '../../../components/icons';
import { agentStore } from '../agent-store';
import { computeClampedPopoverPosition, type ClampedPopoverStyle } from './popover-clamp';
import './project-switcher.css';

export function projectDisplayName(path: string | null | undefined, explicitName?: string | null): string {
  if (explicitName && explicitName.trim() && explicitName !== 'No workspace open') {
    return explicitName.trim();
  }
  if (!path) return 'No Project';
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] || path;
}

function normalizePathKey(path: string | null | undefined): string {
  if (!path) return '';
  return path.replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
}

export type ProjectSwitcherPopoverProps = {
  activeProjectPath?: string | null;
  activeProjectName?: string | null;
  recentProjects?: readonly RecentProjectDto[];
  placement?: 'up' | 'down';
  align?: 'left' | 'right';
  compact?: boolean;
  className?: string;
  onSelectProject?: (path: string) => Promise<boolean | void> | void;
  onClearProject?: () => Promise<boolean | void> | void;
  onOpenFolder?: () => Promise<boolean | void> | void;
};

export const ProjectSwitcherPopover: React.FC<ProjectSwitcherPopoverProps> = ({
  activeProjectPath: propProjectPath,
  activeProjectName: propProjectName,
  recentProjects: propRecentProjects,
  placement = 'down',
  align = 'left',
  compact = false,
  className = '',
  onSelectProject,
  onClearProject,
  onOpenFolder,
}) => {
  const storeState = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState('');
  const [busy, setBusy] = useState(false);

  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [popoverPos, setPopoverPos] = useState<ClampedPopoverStyle | null>(null);

  const activeProjectPath =
    propProjectPath !== undefined
      ? propProjectPath
      : (storeState.activeProjectPath ?? storeState.workspace?.root ?? null);
  const activeProjectName =
    propProjectName !== undefined
      ? propProjectName
      : activeProjectPath
      ? projectDisplayName(activeProjectPath, storeState.workspace?.displayName)
      : 'No Project';
  const recentProjects = propRecentProjects ?? storeState.recentProjects ?? [];

  const updatePosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === 'undefined') return;
    const triggerRect = triggerEl.getBoundingClientRect();
    const popRect = popoverRef.current?.getBoundingClientRect();
    const maxW = Math.min(300, Math.max(0, window.innerWidth - 16));
    const popWidth =
      popRect && popRect.width > 0 ? Math.min(popRect.width, maxW) : maxW;
    const popHeight =
      popRect && popRect.height > 0 ? popRect.height : 300;
    const next = computeClampedPopoverPosition(
      triggerRect,
      { width: popWidth, height: popHeight },
      { width: window.innerWidth, height: window.innerHeight },
      {
        preferredPlacement: placement,
        align,
        maxWidthCap: 300,
        margin: 8,
        gap: 6,
      },
    );
    setPopoverPos(next);
  }, [align, placement]);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      const inRoot = rootRef.current?.contains(target) ?? false;
      const inPopover = popoverRef.current?.contains(target) ?? false;
      if (!inRoot && !inPopover) {
        setOpen(false);
      }
    };
    window.addEventListener('pointerdown', handlePointerDown);
    return () => window.removeEventListener('pointerdown', handlePointerDown);
  }, [open]);

  useLayoutEffect(() => {
    if (!open) {
      setPopoverPos(null);
      return;
    }
    updatePosition();
    const handleReclamp = () => updatePosition();
    window.addEventListener('resize', handleReclamp);
    window.addEventListener('scroll', handleReclamp, true);
    return () => {
      window.removeEventListener('resize', handleReclamp);
      window.removeEventListener('scroll', handleReclamp, true);
    };
  }, [open, updatePosition, search, recentProjects.length]);

  useEffect(() => {
    if (!open) {
      setSearch('');
      return;
    }
    const timer = window.setTimeout(() => {
      searchInputRef.current?.focus();
    }, 10);
    return () => window.clearTimeout(timer);
  }, [open]);

  const closeAndRestoreFocus = useCallback(() => {
    setOpen(false);
    triggerRef.current?.focus();
  }, []);

  const activeKey = normalizePathKey(activeProjectPath);
  const filteredRecent = useMemo(() => {
    const q = search.trim().toLowerCase();
    return recentProjects.filter((proj) => {
      if (!q) return true;
      return (
        proj.name.toLowerCase().includes(q) ||
        proj.path.toLowerCase().includes(q)
      );
    });
  }, [recentProjects, search]);

  const handleSelect = async (path: string) => {
    if (busy) return;
    setBusy(true);
    try {
      if (onSelectProject) await onSelectProject(path);
      else await agentStore.selectProject(path);
      setOpen(false);
    } finally {
      setBusy(false);
    }
  };

  const handleClear = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (onClearProject) await onClearProject();
      else await agentStore.clearActiveProject();
      setOpen(false);
    } finally {
      setBusy(false);
    }
  };

  const handleOpenFolder = async () => {
    if (busy) return;
    setBusy(true);
    try {
      if (onOpenFolder) await onOpenFolder();
      else await agentStore.openProjectFolder();
      setOpen(false);
    } finally {
      setBusy(false);
    }
  };

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAndRestoreFocus();
    }
  };

  const hasProject = Boolean(activeProjectPath);

  const activePlacement = popoverPos?.placement ?? placement;
  const fallbackMaxW =
    typeof window !== 'undefined' ? Math.min(300, Math.max(0, window.innerWidth - 16)) : 300;
  const popoverStyle: React.CSSProperties = popoverPos
    ? {
        position: 'fixed',
        left: `${popoverPos.left}px`,
        top: `${popoverPos.top}px`,
        maxWidth: `${popoverPos.maxWidth}px`,
        maxHeight: `${popoverPos.maxHeight}px`,
      }
    : {
        position: 'fixed',
        left: '8px',
        top: '8px',
        maxWidth: `${fallbackMaxW}px`,
      };

  const popoverNode = open ? (
    <div
      ref={popoverRef}
      style={popoverStyle}
      className={`project-switcher-popover is-placement-${activePlacement} is-align-${align}`}
      role="dialog"
      aria-label="Switch project"
      onKeyDown={handleKeyDown}
    >
      <div className="project-switcher-search-box">
        <SearchIcon size={12} className="project-switcher-search-icon" aria-hidden="true" />
        <input
          ref={searchInputRef}
          type="text"
          className="project-switcher-search-input"
          value={search}
          onChange={(event) => setSearch(event.target.value)}
          placeholder="Filter projects…"
          aria-label="Search projects"
        />
        {search && (
          <button
            type="button"
            className="project-switcher-search-clear"
            aria-label="Clear project search"
            onClick={() => setSearch('')}
          >
            <CloseIcon size={11} aria-hidden="true" />
          </button>
        )}
      </div>

      {/* 1. Current Active Project */}
      {hasProject && activeProjectPath && (
        <div className="project-switcher-section">
          <div className="project-switcher-section-label">Active Project</div>
          <div className="project-switcher-item is-active" title={activeProjectPath}>
            <span className="project-switcher-item-icon is-active" aria-hidden="true">
              <FolderOpen size={13} />
            </span>
            <div className="project-switcher-item-text">
              <span className="project-switcher-item-name">{activeProjectName}</span>
              <span className="project-switcher-item-path">{activeProjectPath}</span>
            </div>
            <VerifiedCheckGlyph size={13} className="project-switcher-check" aria-hidden="true" />
          </div>
        </div>
      )}

      {/* 2. Work without a project toggle */}
      <div className="project-switcher-section">
        <button
          type="button"
          className={`project-switcher-item project-switcher-scratch-btn${!hasProject ? ' is-active' : ''}`}
          disabled={busy}
          aria-pressed={!hasProject}
          onClick={() => void handleClear()}
        >
          <span className="project-switcher-item-icon" aria-hidden="true">
            <ExplorerFilesGlyph size={13} />
          </span>
          <div className="project-switcher-item-text">
            <span className="project-switcher-item-name">Work without a project</span>
            <span className="project-switcher-item-sub">General chat, research &amp; snippets</span>
          </div>
          {!hasProject && (
            <VerifiedCheckGlyph size={13} className="project-switcher-check" aria-hidden="true" />
          )}
        </button>
      </div>

      {/* 3. Recent Projects */}
      <div className="project-switcher-section project-switcher-recent-section">
        <div className="project-switcher-section-label">
          <span>Recent Projects</span>
          <span className="project-switcher-section-count tabular-nums">{filteredRecent.length}</span>
        </div>
        {filteredRecent.length === 0 ? (
          <div className="project-switcher-empty">
            {recentProjects.length === 0
              ? 'No recent project folders yet.'
              : `No projects match “${search.trim()}”.`}
          </div>
        ) : (
          <div className="project-switcher-list" role="list" aria-label="Recent projects">
            {filteredRecent.map((proj) => {
              const isCurrent = activeKey !== '' && normalizePathKey(proj.path) === activeKey;
              return (
                <button
                  key={proj.path}
                  type="button"
                  role="listitem"
                  className={`project-switcher-item${isCurrent ? ' is-active' : ''}`}
                  disabled={busy}
                  title={proj.path}
                  onClick={() => void handleSelect(proj.path)}
                >
                  <span className="project-switcher-item-icon" aria-hidden="true">
                    {isCurrent ? <FolderOpen size={13} /> : <Folder size={13} />}
                  </span>
                  <div className="project-switcher-item-text">
                    <span className="project-switcher-item-name">{proj.name}</span>
                    <span className="project-switcher-item-path">{proj.path}</span>
                  </div>
                  {isCurrent && (
                    <VerifiedCheckGlyph size={13} className="project-switcher-check" aria-hidden="true" />
                  )}
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* 4. Primary Footer Action */}
      <div className="project-switcher-footer">
        <button
          type="button"
          className="project-switcher-open-btn"
          disabled={busy}
          onClick={() => void handleOpenFolder()}
        >
          <Plus size={12} aria-hidden="true" />
          <span>Open Project Folder…</span>
        </button>
      </div>
    </div>
  ) : null;

  return (
    <div
      ref={rootRef}
      className={`project-switcher${compact ? ' is-compact' : ''}${className ? ` ${className}` : ''}`}
      onKeyDown={handleKeyDown}
    >
      <button
        ref={triggerRef}
        type="button"
        className={`project-switcher-trigger${open ? ' is-open' : ''}${!hasProject ? ' is-scratch' : ''}`}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-label={hasProject ? `Active project: ${activeProjectName}` : 'No Project'}
        title={activeProjectPath ?? 'No Project · Work without a project or switch folder'}
        onClick={() => setOpen((cur) => !cur)}
      >
        <span className="project-switcher-trigger-glyph" aria-hidden="true">
          {hasProject ? <FolderOpen size={12} /> : <ExplorerFilesGlyph size={12} />}
        </span>
        <span className="project-switcher-trigger-label">
          {hasProject ? activeProjectName : 'No Project'}
        </span>
        <ChevronDown size={11} className="project-switcher-trigger-chevron" aria-hidden="true" />
      </button>

      {popoverNode && (typeof document !== 'undefined' ? createPortal(popoverNode, document.body) : popoverNode)}
    </div>
  );
};
