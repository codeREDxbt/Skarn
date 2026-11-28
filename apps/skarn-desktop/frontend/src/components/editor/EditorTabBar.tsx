// Skarn — Editor Tab Bar (DESIGN §3.4, ARCHITECTURE §8.1)
//
// Multi-file tabs with filetype icons, dirty-state indicators, close buttons,
// and the active tab's bottom hairline. Tabs mirror the protocol's open buffer
// list; creation and splitting stay out of the chrome until the core supports
// them.
import { useEffect, useRef, useState, type KeyboardEvent, type MouseEvent as ReactMouseEvent } from 'react';
import { Icon } from '../Icon';
import { TabContextMenu, type TabMenuAction } from './TabContextMenu';

export type EditorTabView = {
  id: string;
  filename: string;
  path: string;
  language: string;
  isDirty: boolean;
/** Local "Keep Open" pin; bulk closes spare pinned tabs. */
  isPinned?: boolean;
  /** Single-click preview tab: the next single click replaces it. */
  isPreview?: boolean;
  /** P2 gap 3: the file changed on disk while this tab held unsaved edits. */
  externallyChanged?: boolean;
  /** Persistent blocking issue surfaced on tab, Problems, and StatusBar. */
  blockingIssue?: { summary: string; detail: string; actionLabel: string } | null;
};

export type EditorTabBarProps = {
  tabs: EditorTabView[];
  activeTabId: string | null;
  onSelectTab: (id: string) => void;
  onCloseTab: (id: string, discardDirty?: boolean) => void;
  /**
   * Save one buffer and resolve `false` when the save failed. Dirty tabs never
   * close until this resolves successfully.
   */
  onSaveTab: (id: string) => Promise<boolean | void> | boolean | void;
  /** Tab context-menu action, except `close` which routes through the prompt. */
  onTabMenuAction?: (action: TabMenuAction, tab: EditorTabView) => void;
};

type ClosePrompt = {
  id: string;
  top: number;
  left: number;
};

type TabMenuState = {
  id: string;
  x: number;
  y: number;
};

function FileTypeIcon({ language, filename }: { language: string; filename: string }) {
  const lower = filename.toLowerCase();
  if (lower.endsWith('.rs') || language === 'rust') {
    return <Icon name="file-rs" size={14} className="tab-file-icon tab-icon-rust" />;
  }
  if (lower.endsWith('.tsx') || lower.endsWith('.ts') || lower.endsWith('.jsx') || lower.endsWith('.js') || language === 'typescript') {
    return <Icon name="file-ts" size={14} className="tab-file-icon tab-icon-tsx" />;
  }
  if (lower.endsWith('.css') || lower.endsWith('.scss') || language === 'css') {
    return <Icon name="file-css" size={14} className="tab-file-icon tab-icon-css" />;
  }
  if (lower.endsWith('.json') || lower.endsWith('.toml') || lower.endsWith('.yaml') || lower.endsWith('.yml') || language === 'json') {
    return <Icon name="file-json" size={14} className="tab-file-icon tab-icon-json" />;
  }
  if (lower.endsWith('.md') || language === 'markdown') {
    return <Icon name="file-md" size={14} className="tab-file-icon tab-icon-md" />;
  }
  return <Icon name="explorer-files" size={14} className="tab-file-icon" />;
}

export function EditorTabBar({
  tabs,
  activeTabId,
  onSelectTab,
  onCloseTab,
  onSaveTab,
  onTabMenuAction,
}: EditorTabBarProps) {
  const [closePrompt, setClosePrompt] = useState<ClosePrompt | null>(null);
  const [menu, setMenu] = useState<TabMenuState | null>(null);
  const [saving, setSaving] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const promptRef = useRef<HTMLDivElement>(null);
  const saveButtonRef = useRef<HTMLButtonElement>(null);
  const promptTab = closePrompt ? tabs.find((tab) => tab.id === closePrompt.id) ?? null : null;
  const menuTab = menu ? tabs.find((tab) => tab.id === menu.id) ?? null : null;

  // A bootstrap can drop the menu's buffer (closed elsewhere) — dismiss then.
  useEffect(() => {
    if (menu && !tabs.some((tab) => tab.id === menu.id)) setMenu(null);
  }, [menu, tabs]);

  const openMenu = (event: ReactMouseEvent<HTMLElement>, tab: EditorTabView) => {
    event.preventDefault();
    event.stopPropagation();
    setClosePrompt(null);
    setSaving(false);
    setSaveFailed(false);
    setMenu({ id: tab.id, x: event.clientX, y: event.clientY });
  };

  const selectAndFocus = (id: string) => {
    onSelectTab(id);
    // Roving tabindex: move focus with the selection so the next arrow key
    // is handled by the newly active tab instead of the stale one.
    document.getElementById(`editor-tab-${id}`)?.focus();
  };

  const dismissClosePrompt = (focusTab: boolean) => {
    if (saving) return;
    const tabId = closePrompt?.id;
    setClosePrompt(null);
    setSaving(false);
    setSaveFailed(false);
    if (focusTab && tabId) selectAndFocus(tabId);
  };

  const requestClose = (id: string) => {
    const tab = tabs.find((candidate) => candidate.id === id);
    if (!tab) return;
    if (!tab.isDirty) {
      setClosePrompt(null);
      setSaving(false);
      setSaveFailed(false);
      onCloseTab(id);
      return;
    }

    // Anchor the confirmation under the tab's close target. `fixed` keeps it
    // outside the strip's overflow clipping.
    const anchor = document.getElementById(`editor-tab-${id}`)?.getBoundingClientRect();
    const viewportWidth = typeof window === 'undefined' ? 1024 : window.innerWidth;
    setSaving(false);
    setSaveFailed(false);
    setClosePrompt({
      id,
      top: anchor && anchor.height > 0 ? anchor.bottom + 4 : 40,
      left: anchor && anchor.width > 0 ? Math.max(8, Math.min(anchor.left, viewportWidth - 190)) : 8,
    });
  };

  const handleMenuAction = (action: TabMenuAction, tab: EditorTabView) => {
    if (action === 'close') {
      requestClose(tab.id);
      return;
    }
    onTabMenuAction?.(action, tab);
  };

  const confirmDiscard = () => {
    if (!closePrompt || saving) return;
    const id = closePrompt.id;
    setClosePrompt(null);
    setSaving(false);
    setSaveFailed(false);
    onCloseTab(id, true);
  };

  const confirmSave = async () => {
    if (!closePrompt || saving) return;
    const id = closePrompt.id;
    setSaving(true);
    setSaveFailed(false);
    let saved = false;
    try {
      saved = (await onSaveTab(id)) !== false;
    } catch {
      saved = false;
    }
    if (!saved) {
      setSaving(false);
      setSaveFailed(true);
      return;
    }
    setSaving(false);
    setClosePrompt(null);
    onCloseTab(id);
  };

  // Move focus into the prompt so Escape and the actions are keyboard reachable.
  useEffect(() => {
    if (!closePrompt) return;
    saveButtonRef.current?.focus();
  }, [closePrompt]);

  useEffect(() => {
    if (!closePrompt) return;
    const handleOutsidePointer = (event: MouseEvent) => {
      if (saving) return;
      const target = event.target as Node | null;
      if (!target || promptRef.current?.contains(target)) return;
      setClosePrompt(null);
      setSaving(false);
      setSaveFailed(false);
    };
    window.addEventListener('mousedown', handleOutsidePointer);
    return () => window.removeEventListener('mousedown', handleOutsidePointer);
  }, [closePrompt, saving]);

  const handleKeyDown = (e: KeyboardEvent<HTMLButtonElement>, tabId: string, index: number) => {
    if (e.key === 'ArrowRight') {
      e.preventDefault();
      const nextTab = tabs[(index + 1) % tabs.length];
      if (nextTab) selectAndFocus(nextTab.id);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      const prevTab = tabs[(index - 1 + tabs.length) % tabs.length];
      if (prevTab) selectAndFocus(prevTab.id);
    } else if (e.key === 'w' && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      requestClose(tabId);
    } else if (e.key === 'Enter' || e.key === ' ') {
      e.preventDefault();
      selectAndFocus(tabId);
    } else if (e.key === 'Home') {
      e.preventDefault();
      const first = tabs[0];
      if (first) selectAndFocus(first.id);
    } else if (e.key === 'End') {
      e.preventDefault();
      const last = tabs[tabs.length - 1];
      if (last) selectAndFocus(last.id);
    }
  };

  return (
    <div className="editor-tabbar">
      <div className="editor-tab-strip" role="tablist" aria-label="Editor tabs">
        {tabs.map((tab, idx) => {
          const isActive = tab.id === activeTabId;
          return (
            <div
              key={tab.id}
              className={`editor-tab-shell${isActive ? ' is-active' : ''}${tab.isPinned ? ' is-pinned' : ''}${tab.isPreview ? ' is-preview' : ''}`}
              onContextMenu={(event) => openMenu(event, tab)}
            >
              <button
                id={`editor-tab-${tab.id}`}
                type="button"
                role="tab"
                aria-selected={isActive}
                aria-label={
                  tab.blockingIssue
                    ? `${tab.filename}, ${tab.blockingIssue.summary}`
                    : tab.externallyChanged
                    ? `${tab.filename}, changed on disk`
                    : tab.filename
                }
                aria-description={tab.isPreview ? 'Preview tab' : undefined}
                aria-controls="editor-surface"
                tabIndex={isActive ? 0 : -1}
                className={`editor-tab${isActive ? ' is-active' : ''}${tab.isDirty ? ' is-dirty' : ''}${tab.externallyChanged ? ' is-externally-changed' : ''}${tab.blockingIssue ? ' is-blocking' : ''}`}
                onClick={() => selectAndFocus(tab.id)}
                onKeyDown={(e) => handleKeyDown(e, tab.id, idx)}
              >
                <FileTypeIcon language={tab.language} filename={tab.filename} />
                <span className="tab-title">{tab.filename}</span>
                {tab.blockingIssue ? (
                  <span
                    className="tab-blocking-indicator"
                    title={tab.blockingIssue.detail}
                    aria-hidden="true"
                  >
                    !
                  </span>
                ) : null}
                {tab.externallyChanged ? (
                  <span
                    className="tab-conflict-badge"
                    title="File changed on disk"
                    aria-hidden="true"
                  >
                    Drift conflict
                  </span>
                ) : null}
                {tab.isDirty ? (
                  <span className="tab-dirty-indicator" title="Unsaved changes" aria-hidden="true">
                    ●
                  </span>
                ) : null}
              </button>
              <button
                type="button"
                className="tab-close-btn"
                aria-label={`Close ${tab.filename}`}
                title={`Close ${tab.filename}`}
                onClick={(e) => {
                  e.stopPropagation();
                  requestClose(tab.id);
                }}
              >
                <Icon name="win-close" size={12} />
              </button>
              {isActive && <div className="tab-active-glow" aria-hidden="true" />}
            </div>
          );
        })}
      </div>
      {menu && menuTab ? (
        <TabContextMenu
          tab={menuTab}
          x={menu.x}
          y={menu.y}
          isPinned={Boolean(menuTab.isPinned)}
          onAction={(action) => handleMenuAction(action, menuTab)}
          onClose={() => setMenu(null)}
        />
      ) : null}
      {closePrompt && promptTab ? (
        <div
          ref={promptRef}
          className="tree-context-menu"
          role="dialog"
          aria-label={`Unsaved changes in ${promptTab.filename}`}
          tabIndex={-1}
          style={{ top: closePrompt.top, left: closePrompt.left }}
          onKeyDown={(e) => {
            if (e.key === 'Escape') {
              e.preventDefault();
              e.stopPropagation();
              dismissClosePrompt(true);
            }
          }}
        >
          <div className="breadcrumb-dropdown-title">
            {saveFailed ? `${promptTab.filename} could not be saved` : 'Unsaved changes'}
          </div>
          <button
            ref={saveButtonRef}
            type="button"
            className="context-menu-item"
            onClick={() => void confirmSave()}
            disabled={saving}
          >
            Save
          </button>
          <button
            type="button"
            className="context-menu-item is-danger"
            onClick={confirmDiscard}
            disabled={saving}
          >
            Discard
          </button>
          <button
            type="button"
            className="context-menu-item"
            onClick={() => dismissClosePrompt(true)}
            disabled={saving}
          >
            Cancel
          </button>
        </div>
      ) : null}
    </div>
  );
}
