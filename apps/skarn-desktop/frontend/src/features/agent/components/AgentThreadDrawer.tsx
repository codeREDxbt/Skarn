// Skarn — Code-Editor Chat Thread History Drawer (Card W2).
// In-dock drawer for searching, filtering, pinning, renaming, deleting, and
// switching live & durable agent threads inside the Code Editor dock.
import React, { useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import {
  Edit,
  GitBranch,
  HistoryGlyph,
  PinGlyph,
  Plus,
  Search,
  Trash2,
  X,
} from '../../../components/icons';
import { agentStore } from '../agent-store';
import './agent-thread-drawer.css';

export type ThreadFilter = 'all' | 'running' | 'attention' | 'pinned';

export type AgentThreadDrawerProps = {
  open: boolean;
  onClose: () => void;
};

type ThreadItem = {
  id: string;
  title: string;
  updatedAt: number | null;
  model: string | null;
  branchName: string | null;
  isRunning: boolean;
  needsAttention: boolean;
  hasError: boolean;
  isPinned: boolean;
  messageCount: number | null;
};

function formatRelativeTime(timestamp: number | null): string {
  if (!timestamp || !Number.isFinite(timestamp)) return '';
  const diffMs = Math.max(0, Date.now() - timestamp);
  const seconds = Math.floor(diffMs / 1000);
  if (seconds < 60) return 'just now';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m ago`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  return `${days}d ago`;
}

function shortModelLabel(modelId: string | null): string | null {
  if (!modelId) return null;
  const parts = modelId.split('/');
  return parts[parts.length - 1] || modelId;
}

export const AgentThreadDrawer: React.FC<AgentThreadDrawerProps> = ({ open, onClose }) => {
  const state = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<ThreadFilter>('all');
  const [renamingId, setRenamingId] = useState<string | null>(null);
  const [renameDraft, setRenameDraft] = useState('');
  const searchInputRef = useRef<HTMLInputElement>(null);

  useEffect(() => {
    if (!open) {
      setRenamingId(null);
      return;
    }
    const timer = window.setTimeout(() => {
      searchInputRef.current?.focus();
    }, 20);
    return () => window.clearTimeout(timer);
  }, [open]);

  const threads = useMemo<ThreadItem[]>(() => {
    const byId = new Map<string, ThreadItem>();
    const pinnedSet = new Set(state.pinnedSessionIds);

    for (const session of state.sessions) {
      const transcript =
        session.id === state.activeSessionId
          ? state.messages
          : (state.transcripts[session.id] ?? []);
      const needsApproval = transcript.some((msg) =>
        msg.toolCalls?.some((call) => call.status === 'needs_approval'),
      );
      const lastMsg = transcript[transcript.length - 1];
      const hasError = lastMsg?.status === 'error';
      byId.set(session.id, {
        id: session.id,
        title: session.title || 'Untitled thread',
        updatedAt: session.updatedAt ?? session.createdAt ?? null,
        model: session.modelId ?? null,
        branchName: session.branchName ?? null,
        isRunning: Boolean(session.isRunning),
        needsAttention: needsApproval,
        hasError,
        isPinned: pinnedSet.has(session.id) || Boolean(session.pinned),
        messageCount: transcript.length > 0 ? transcript.length : null,
      });
    }

    for (const durable of state.resumableSessions) {
      const existing = byId.get(durable.id);
      if (existing) {
        if (!existing.model && durable.model) existing.model = durable.model;
        if (!existing.branchName && durable.branchName) existing.branchName = durable.branchName;
        if (!existing.updatedAt && durable.updatedAt) existing.updatedAt = durable.updatedAt;
        if (durable.pending) existing.needsAttention = true;
        if (durable.pinned) existing.isPinned = true;
        if (existing.messageCount === null) existing.messageCount = durable.messageCount;
        continue;
      }
      byId.set(durable.id, {
        id: durable.id,
        title: durable.title || 'Untitled thread',
        updatedAt: durable.updatedAt ?? durable.createdAt ?? null,
        model: durable.model ?? null,
        branchName: durable.branchName ?? null,
        isRunning: false,
        needsAttention: Boolean(durable.pending),
        hasError: false,
        isPinned: pinnedSet.has(durable.id) || Boolean(durable.pinned),
        messageCount: durable.messageCount,
      });
    }

    return [...byId.values()].sort((a, b) => {
      const pinDiff = Number(b.isPinned) - Number(a.isPinned);
      if (pinDiff !== 0) return pinDiff;
      const runDiff = Number(b.isRunning) - Number(a.isRunning);
      if (runDiff !== 0) return runDiff;
      return (b.updatedAt ?? 0) - (a.updatedAt ?? 0);
    });
  }, [
    state.sessions,
    state.resumableSessions,
    state.pinnedSessionIds,
    state.activeSessionId,
    state.messages,
    state.transcripts,
  ]);

  const counts = useMemo(() => ({
    all: threads.length,
    running: threads.filter((t) => t.isRunning).length,
    attention: threads.filter((t) => t.needsAttention || t.hasError).length,
    pinned: threads.filter((t) => t.isPinned).length,
  }), [threads]);

  const filteredThreads = useMemo(() => {
    const q = query.trim().toLowerCase();
    return threads.filter((thread) => {
      if (filter === 'running' && !thread.isRunning) return false;
      if (filter === 'attention' && !thread.needsAttention && !thread.hasError) return false;
      if (filter === 'pinned' && !thread.isPinned) return false;
      if (!q) return true;
      return (
        thread.title.toLowerCase().includes(q) ||
        thread.id.toLowerCase().includes(q) ||
        (thread.model?.toLowerCase().includes(q) ?? false) ||
        (thread.branchName?.toLowerCase().includes(q) ?? false)
      );
    });
  }, [threads, filter, query]);

  if (!open) return null;

  const handleDrawerKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    if (event.key !== 'Escape') return;
    event.preventDefault();
    event.stopPropagation();
    if (renamingId) {
      setRenamingId(null);
      return;
    }
    onClose();
  };

  const commitRename = async (threadId: string) => {
    const trimmed = renameDraft.trim();
    setRenamingId(null);
    if (!trimmed) return;
    await agentStore.renameSession(threadId, trimmed);
  };

  return (
    <aside
      id="agent-thread-drawer"
      className="agent-thread-drawer"
      role="dialog"
      aria-label="Thread history"
      onKeyDown={handleDrawerKeyDown}
    >
      <div className="agent-thread-drawer-header">
        <div className="agent-thread-drawer-title-wrap">
          <HistoryGlyph size={14} className="agent-thread-drawer-icon" aria-hidden="true" />
          <h3 className="agent-thread-drawer-title">Threads</h3>
          <span className="agent-thread-drawer-count tabular-nums">{threads.length}</span>
        </div>

        <div className="agent-thread-drawer-header-actions">
          <button
            type="button"
            className="agent-thread-new-btn"
            disabled={state.sessionBusy}
            onClick={() => {
              void agentStore.requestNewSession().then((ok) => {
                if (ok) onClose();
              });
            }}
          >
            <Plus size={11} aria-hidden="true" />
            <span>New thread</span>
          </button>
          <button
            type="button"
            className="agent-thread-close-btn"
            aria-label="Close thread history"
            onClick={onClose}
          >
            <X size={13} aria-hidden="true" />
          </button>
        </div>
      </div>

      <div className="agent-thread-search-wrap">
        <Search size={12} className="agent-thread-search-icon" aria-hidden="true" />
        <input
          ref={searchInputRef}
          type="text"
          className="agent-thread-search-input"
          value={query}
          onChange={(event) => setQuery(event.target.value)}
          placeholder="Search threads…"
          aria-label="Search threads"
        />
        {query && (
          <button
            type="button"
            className="agent-thread-search-clear"
            aria-label="Clear thread search"
            onClick={() => setQuery('')}
          >
            <X size={11} aria-hidden="true" />
          </button>
        )}
      </div>

      <div className="agent-thread-filters" role="tablist" aria-label="Filter threads">
        {(
          [
            { id: 'all', label: 'All', count: counts.all },
            { id: 'running', label: 'Running', count: counts.running },
            { id: 'attention', label: 'Needs Attention', count: counts.attention },
            { id: 'pinned', label: 'Pinned', count: counts.pinned },
          ] as const
        ).map((pill) => {
          const active = filter === pill.id;
          return (
            <button
              key={pill.id}
              type="button"
              role="tab"
              aria-selected={active}
              className={`agent-thread-filter-pill${active ? ' is-active' : ''}`}
              onClick={() => setFilter(pill.id)}
            >
              <span>{pill.label}</span>
              <span className="agent-thread-filter-count tabular-nums">{pill.count}</span>
            </button>
          );
        })}
      </div>

      <div className="agent-thread-list" role="list" aria-label="Agent threads">
        {filteredThreads.length === 0 ? (
          <p className="agent-thread-empty">
            {threads.length === 0
              ? 'No agent threads yet. Start a new thread above.'
              : 'No threads match this filter.'}
          </p>
        ) : (
          filteredThreads.map((thread) => {
            const isActive = thread.id === state.activeSessionId;
            const isRenaming = renamingId === thread.id;
            const statusClass = thread.isRunning
              ? 'is-running'
              : thread.needsAttention
              ? 'is-attention'
              : thread.hasError
              ? 'is-error'
              : 'is-idle';
            const statusLabel = thread.isRunning
              ? 'Running'
              : thread.needsAttention
              ? 'Needs Approval'
              : thread.hasError
              ? 'Error'
              : null;
            const relTime = formatRelativeTime(thread.updatedAt);
            const modelTag = shortModelLabel(thread.model);

            return (
              <div
                key={thread.id}
                role="listitem"
                className={`agent-thread-row${isActive ? ' is-active' : ''}${
                  thread.isPinned ? ' is-pinned' : ''
                }`}
              >
                {isRenaming ? (
                  <form
                    className="agent-thread-rename-form"
                    onSubmit={(event) => {
                      event.preventDefault();
                      void commitRename(thread.id);
                    }}
                  >
                    <input
                      type="text"
                      className="agent-thread-rename-input"
                      value={renameDraft}
                      onChange={(event) => setRenameDraft(event.target.value)}
                      aria-label="Rename thread title"
                      autoFocus
                      onKeyDown={(event) => {
                        if (event.key === 'Escape') {
                          event.preventDefault();
                          event.stopPropagation();
                          setRenamingId(null);
                        }
                      }}
                    />
                    <button type="submit" className="agent-thread-rename-save">
                      Save
                    </button>
                  </form>
                ) : (
                  <button
                    type="button"
                    className="agent-thread-select"
                    onClick={() => {
                      void agentStore.requestSwitchSession(thread.id).then((switched) => {
                        if (switched) onClose();
                      });
                    }}
                  >
                    <div className="agent-thread-row-top">
                      <span
                        className={`agent-thread-status-pip ${statusClass}`}
                        aria-hidden="true"
                      />
                      <span className="agent-thread-row-title">{thread.title}</span>
                      {relTime && (
                        <span className="agent-thread-time tabular-nums">{relTime}</span>
                      )}
                    </div>
                    <div className="agent-thread-row-meta">
                      {statusLabel && (
                        <span className={`agent-thread-status-badge ${statusClass}`}>
                          {statusLabel}
                        </span>
                      )}
                      {modelTag && <span className="agent-thread-meta-chip">{modelTag}</span>}
                      {thread.branchName && (
                        <span className="agent-thread-meta-chip">
                          <GitBranch size={10} aria-hidden="true" />
                          <span>{thread.branchName}</span>
                        </span>
                      )}
                      {thread.messageCount !== null && (
                        <span className="agent-thread-msg-count tabular-nums">
                          {thread.messageCount}m
                        </span>
                      )}
                    </div>
                  </button>
                )}

                {!isRenaming && (
                  <div className="agent-thread-row-actions">
                    <button
                      type="button"
                      className={`agent-thread-action-btn${thread.isPinned ? ' is-pinned' : ''}`}
                      aria-label={thread.isPinned ? `Unpin ${thread.title}` : `Pin ${thread.title}`}
                      title={thread.isPinned ? 'Unpin thread' : 'Pin thread'}
                      onClick={(event) => {
                        event.stopPropagation();
                        agentStore.toggleSessionPinned(thread.id);
                      }}
                    >
                      <PinGlyph size={11} aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      className="agent-thread-action-btn"
                      aria-label={`Rename ${thread.title}`}
                      title="Rename thread"
                      onClick={(event) => {
                        event.stopPropagation();
                        setRenamingId(thread.id);
                        setRenameDraft(thread.title);
                      }}
                    >
                      <Edit size={11} aria-hidden="true" />
                    </button>
                    <button
                      type="button"
                      className="agent-thread-action-btn is-danger"
                      aria-label={`Delete ${thread.title}`}
                      title={
                        thread.isRunning
                          ? 'Stop running turn before deleting'
                          : 'Delete thread'
                      }
                      disabled={thread.isRunning || state.sessionBusy}
                      onClick={(event) => {
                        event.stopPropagation();
                        void agentStore.requestDeleteSession(thread.id);
                      }}
                    >
                      <Trash2 size={11} aria-hidden="true" />
                    </button>
                  </div>
                )}
              </div>
            );
          })
        )}
      </div>
    </aside>
  );
};
