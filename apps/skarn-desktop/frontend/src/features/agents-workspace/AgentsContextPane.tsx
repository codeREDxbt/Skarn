import { useEffect, useRef, useState, type FormEvent, type KeyboardEvent } from 'react';
import { refreshTree, revealInExplorer, type BootstrapState, type FileTreeNode } from '../../bridge/bridge';
import {
  BlockedShieldGlyph,
  ChevronRight,
  Copy,
  FolderOpen,
  Paperclip,
  Plus,
  ProblemsDiagGlyph,
  RefreshCw,
  TaskChecklistGlyph,
  VerifiedCheckGlyph,
} from '../../components/icons';
import { StudioCallout, StudioEmptyState } from '../../components/StudioCallout';
import { agentStore } from '../agent/agent-store';
import type { AgentTodo, ChatMessage, TodoStatus } from '../agent/types';
import { FileTypeIcon } from '../sidebar/FileTreeView';
import { AgentsFilePreview, attachAgentFile } from './AgentsFilePreview';
import { AgentsChangesView } from './AgentsChangesView';
import './agents-context.css';

type Tab = 'changes' | 'tasks' | 'files' | 'rules';
const TAB_KEY = 'skarn:agents-last-context-tab';
function initialTab(): Tab {
  try {
    const saved = localStorage.getItem(TAB_KEY);
    if (saved === 'changes' || saved === 'tasks' || saved === 'files' || saved === 'rules') {
      return saved;
    }
    return 'files';
  } catch {
    return 'files';
  }
}

function AgentsTasksTabView({ todos }: { todos: AgentTodo[] }) {
  const [newTitle, setNewTitle] = useState('');
  const completedCount = todos.filter((todo) => todo.status === 'completed').length;
  const inProgressCount = todos.filter((todo) => todo.status === 'in_progress').length;
  const blockedCount = todos.filter((todo) => todo.status === 'blocked').length;

  const handleToggle = (todo: AgentTodo) => {
    const nextStatus: TodoStatus = todo.status === 'completed' ? 'pending' : 'completed';
    if (typeof agentStore.toggleSessionTask === 'function') {
      void agentStore.toggleSessionTask(todo.id, nextStatus);
    }
  };

  const handleAdd = (event: FormEvent) => {
    event.preventDefault();
    const trimmed = newTitle.trim();
    if (!trimmed) return;
    setNewTitle('');
    if (typeof agentStore.addSessionTask === 'function') {
      void agentStore.addSessionTask(trimmed);
    }
  };

  return (
    <div className="agents-tasks-view" data-testid="agents-tasks-view">
      <div className="agents-tasks-summary">
        <div className="agents-tasks-summary-head">
          <span className="agents-tasks-summary-title">
            <TaskChecklistGlyph size={13} aria-hidden="true" />
            <span>Session Tasks</span>
          </span>
          <span className="agents-tasks-summary-count tabular-nums">
            {completedCount} / {todos.length}
          </span>
        </div>
        <div className="agents-tasks-summary-meta tabular-nums">
          <span>{inProgressCount} active</span>
          <span>·</span>
          <span>{blockedCount} blocked</span>
          <span>·</span>
          <span>{todos.length - completedCount} remaining</span>
        </div>
        <div className="agents-tasks-bulk-actions">
          <button
            type="button"
            className="agents-tasks-bulk-btn"
            disabled={completedCount === 0}
            onClick={() => {
              if (typeof agentStore.clearCompletedSessionTasks === 'function') {
                void agentStore.clearCompletedSessionTasks();
              }
            }}
          >
            Clear completed
          </button>
          <button
            type="button"
            className="agents-tasks-bulk-btn is-danger"
            disabled={todos.length === 0}
            onClick={() => {
              if (typeof agentStore.clearAllSessionTasks === 'function') {
                void agentStore.clearAllSessionTasks();
              }
            }}
          >
            Clear all
          </button>
        </div>
      </div>

      <form className="agents-tasks-add-form" onSubmit={handleAdd}>
        <input
          type="text"
          className="agents-tasks-add-input"
          value={newTitle}
          onChange={(event) => setNewTitle(event.target.value)}
          placeholder="+ Add task…"
          aria-label="New task title"
        />
        <button
          type="submit"
          className="agents-tasks-add-btn"
          disabled={!newTitle.trim()}
          aria-label="Add task"
        >
          <Plus size={11} aria-hidden="true" />
          <span>Add</span>
        </button>
      </form>

      {todos.length === 0 ? (
        <p className="agents-context-muted">No tasks in this session yet.</p>
      ) : (
        <ul className="agents-tasks-list" role="list">
          {todos.map((todo) => {
            const isDone = todo.status === 'completed';
            return (
              <li
                key={todo.id}
                className={`agents-tasks-row is-${todo.status}`}
                data-status={todo.status}
              >
                <button
                  type="button"
                  className="agents-tasks-toggle"
                  aria-label={isDone ? `Mark "${todo.text}" pending` : `Mark "${todo.text}" completed`}
                  aria-pressed={isDone}
                  onClick={() => handleToggle(todo)}
                >
                  {todo.status === 'completed' ? (
                    <VerifiedCheckGlyph size={12} className="agent-task-icon-completed" />
                  ) : todo.status === 'blocked' ? (
                    <BlockedShieldGlyph size={12} className="agent-task-icon-blocked" />
                  ) : todo.status === 'in_progress' ? (
                    <svg
                      width="14"
                      height="14"
                      viewBox="0 0 14 14"
                      className="agent-task-icon-active"
                      aria-hidden="true"
                    >
                      <circle cx="7" cy="7" r="4.5" className="agent-task-ring-track" />
                      <path d="M 7 2.5 A 4.5 4.5 0 0 1 11.5 7" className="agent-task-active-arc" />
                    </svg>
                  ) : (
                    <svg
                      width="14"
                      height="14"
                      viewBox="0 0 14 14"
                      className="agent-task-icon-pending"
                      aria-hidden="true"
                    >
                      <circle cx="7" cy="7" r="4.5" />
                    </svg>
                  )}
                </button>
                <div className="agents-tasks-row-body">
                  <span className="agents-tasks-row-title">{todo.text}</span>
                  {todo.status === 'in_progress' && todo.activeForm && todo.activeForm !== todo.text && (
                    <span className="agents-tasks-row-active">{todo.activeForm}</span>
                  )}
                </div>
                {todo.status === 'blocked' && (
                  <span className="agents-tasks-blocked-badge">Blocked</span>
                )}
              </li>
            );
          })}
        </ul>
      )}
    </div>
  );
}

export function AgentsContextPane({ bootstrap }: { bootstrap: BootstrapState }) {
  const [tab, setTab] = useState<Tab>(initialTab);
  const [expanded, setExpanded] = useState<Set<string>>(() => new Set([bootstrap.file_tree.root?.path ?? '']));
  const [selected, setSelected] = useState<{ workspaceId: string; path: string } | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [rulesSnapshot, setRulesSnapshot] = useState<{
    rulesInEffect: BootstrapState['rules_in_effect'];
    workspaceTrusted: boolean;
    todos: AgentTodo[];
    messages: ChatMessage[];
  }>(() => {
    const snap = typeof agentStore.getSnapshot === 'function' ? agentStore.getSnapshot() : undefined;
    return {
      rulesInEffect: snap?.rulesInEffect ?? bootstrap.rules_in_effect ?? [],
      workspaceTrusted: snap?.workspaceTrusted ?? Boolean(bootstrap.settings?.workspace_trusted),
      todos: snap?.todos ?? [],
      messages: snap?.messages ?? [],
    };
  });
  const treeRef = useRef<HTMLDivElement>(null);
  const workspaceId = bootstrap.workspace.id;
  const selectedPath = selected?.workspaceId === workspaceId ? selected.path : null;
  const context = { core_instance_id: bootstrap.core_instance_id, workspace_id: workspaceId, session_id: null };

  useEffect(() => {
    if (typeof agentStore.subscribe !== 'function') return;
    const sync = () => {
      const snap = agentStore.getSnapshot();
      setRulesSnapshot({
        rulesInEffect: snap.rulesInEffect ?? bootstrap.rules_in_effect ?? [],
        workspaceTrusted: snap.workspaceTrusted ?? Boolean(bootstrap.settings?.workspace_trusted),
        todos: snap.todos ?? [],
        messages: snap.messages ?? [],
      });
    };
    sync();
    return agentStore.subscribe(sync);
  }, [bootstrap]);

  useEffect(() => {
    const listener = (event: Event) => {
      const requested = (event as CustomEvent<{ tab?: unknown }>).detail?.tab;
      if (requested === 'changes' || requested === 'tasks' || requested === 'files' || requested === 'rules') {
        setTab(requested);
      }
    };
    window.addEventListener('skarn:agents-context-tab', listener);
    return () => window.removeEventListener('skarn:agents-context-tab', listener);
  }, []);

  // Listen to attachment preview from composer
  useEffect(() => {
    const previewListener = (event: Event) => {
      const detail = (event as CustomEvent<{ path?: string }>).detail;
      if (detail?.path) {
        setTab('files');
        setSelected({ workspaceId, path: detail.path });
        const parts = detail.path.split(/[\\/]/);
        setExpanded((prev) => {
          const next = new Set(prev);
          let curr = '';
          for (let i = 0; i < parts.length - 1; i++) {
            curr = curr ? `${curr}/${parts[i]}` : parts[i];
            next.add(curr);
          }
          return next;
        });
      }
    };
    window.addEventListener('skarn:preview-agent-file', previewListener);
    return () => window.removeEventListener('skarn:preview-agent-file', previewListener);
  }, [workspaceId]);

  useEffect(() => { try { localStorage.setItem(TAB_KEY, tab); } catch { /* Storage may be disabled. */ } }, [tab]);
  useEffect(() => { setExpanded(new Set([bootstrap.file_tree.root?.path ?? ''])); setSelected(null); setError(null); }, [workspaceId, bootstrap.file_tree.root?.path]);

  const perform = (action: () => Promise<unknown>) => {
    setError(null);
    try {
      void Promise.resolve(action()).catch((cause: unknown) => setError(String(cause)));
    } catch (cause) {
      setError(String(cause));
    }
  };
  const toggle = (path: string, force?: boolean) => setExpanded((previous) => {
    const next = new Set(previous);
    if (force ?? !next.has(path)) next.add(path); else next.delete(path);
    return next;
  });
  const onTreeKey = (event: KeyboardEvent<HTMLButtonElement>, node: FileTreeNode) => {
    const rows = Array.from(treeRef.current?.querySelectorAll<HTMLButtonElement>('[role="treeitem"]') ?? []);
    const index = rows.indexOf(event.currentTarget);
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp' || event.key === 'Home' || event.key === 'End') {
      event.preventDefault();
      const target = event.key === 'Home' ? 0 : event.key === 'End' ? rows.length - 1 : index + (event.key === 'ArrowDown' ? 1 : -1);
      rows[Math.max(0, Math.min(rows.length - 1, target))]?.focus();
    } else if (event.key === 'ArrowRight' && node.kind === 'directory') {
      event.preventDefault();
      if (!expanded.has(node.path)) toggle(node.path, true); else rows[index + 1]?.focus();
    } else if (event.key === 'ArrowLeft') {
      event.preventDefault();
      if (node.kind === 'directory' && expanded.has(node.path)) toggle(node.path, false);
      else {
        const parent = node.path.split('/').slice(0, -1).join('/') || bootstrap.file_tree.root?.path;
        rows.find((row) => row.dataset.path === parent)?.focus();
      }
    }
  };
  const renderNode = (node: FileTreeNode, depth: number) => {
    const directory = node.kind === 'directory';
    const open = expanded.has(node.path);
    return <div key={node.path} role="none">
      <button type="button" role="treeitem" data-path={node.path}
        aria-level={depth + 1} aria-expanded={directory ? open : undefined} aria-selected={!directory && selectedPath === node.path}
        className="agents-tree-row" style={{ paddingInlineStart: `${depth * 14 + 6}px` }} title={node.path || node.name}
        onKeyDown={(event) => onTreeKey(event, node)}
        onClick={() => directory ? toggle(node.path) : setSelected({ workspaceId, path: node.path })}>
        {directory ? (
          <>
            <span className="agents-tree-chevron" aria-hidden="true" style={{ transform: open ? 'rotate(90deg)' : 'none' }}>
              <ChevronRight size={13} />
            </span>
            <FileTypeIcon name={node.name} isFolder isOpen={open} />
          </>
        ) : (
          <>
            <span className="agents-tree-spacer" aria-hidden="true" />
            <FileTypeIcon name={node.name} />
          </>
        )}
        <span>{node.name}</span>
      </button>
      {directory && open && <div role="group">{node.children.map((child) => renderNode(child, depth + 1))}</div>}
    </div>;
  };

  const totalChanges = (bootstrap.git.files?.length ?? 0) || (bootstrap.git.changed_paths.length + bootstrap.git.staged_paths.length);
  const rules = rulesSnapshot.rulesInEffect ?? [];
  const activeRulesCount = rules.filter((rule) => rule.active).length;
  const todos = rulesSnapshot.todos;
  const completedTodos = todos.filter((todo) => todo.status === 'completed').length;
  const contextFiles = Array.from(
    new Map(
      [
        ...(bootstrap.git.files ?? []).map((file) => [
          file.path,
          { path: file.path, status: file.staged ? 'A' : 'M' },
        ]),
        ...(bootstrap.git.changed_paths ?? []).map((path) => [path, { path, status: 'M' }]),
        ...(bootstrap.buffers ?? [])
          .filter((buf) => buf.dirty)
          .map((buf) => [buf.path, { path: buf.path, status: 'M' }]),
      ] as Array<[string, { path: string; status: string }]>,
    ).values(),
  );

  return <aside className="agents-context-pane" aria-label="Agent workspace context">
    <div className="agents-context-tabs" role="tablist" aria-label="Workspace context">
      <button id="agents-changes-tab" role="tab" aria-selected={tab === 'changes'} aria-controls="agents-context-content" onClick={() => setTab('changes')}>
        <span>Changes</span>
        {totalChanges > 0 && <span className="agents-context-tab-counter tabular-nums" aria-hidden="true">{totalChanges}</span>}
      </button>
      <button id="agents-tasks-tab" role="tab" aria-selected={tab === 'tasks'} aria-controls="agents-context-content" onClick={() => setTab('tasks')}>
        <span>Tasks</span>
        {todos.length > 0 && (
          <span className="agents-context-tab-counter tabular-nums" aria-hidden="true">
            {completedTodos}/{todos.length}
          </span>
        )}
      </button>
      <button id="agents-files-tab" role="tab" aria-selected={tab === 'files'} aria-controls="agents-context-content" onClick={() => setTab('files')}>Files</button>
      <button id="agents-rules-tab" role="tab" aria-selected={tab === 'rules'} aria-controls="agents-context-content" onClick={() => setTab('rules')}>
        <span>Rules</span>
        {rules.length > 0 && (
          <span className="agents-context-tab-counter tabular-nums" aria-hidden="true">
            {activeRulesCount}/{rules.length}
          </span>
        )}
      </button>
      <button type="button" className="agents-context-refresh-btn" title="Refresh workspace tree" aria-label="Refresh workspace tree"
        onClick={() => perform(() => refreshTree(context))}><RefreshCw size={14} /></button>
    </div>
    {error && <StudioCallout tone="danger" compact role="alert" headline={error} />}
    <div
      id="agents-context-content"
      role="tabpanel"
      aria-labelledby={
        tab === 'changes'
          ? 'agents-changes-tab'
          : tab === 'tasks'
          ? 'agents-tasks-tab'
          : tab === 'files'
          ? 'agents-files-tab'
          : 'agents-rules-tab'
      }
    >
      {tab === 'tasks' ? (
        <AgentsTasksTabView todos={todos} />
      ) : tab === 'rules' ? (
        <div className="agents-rules-view" data-testid="agents-rules-view">
          <StudioCallout
            tone={rulesSnapshot.workspaceTrusted ? 'ok' : 'warning'}
            compact
            role="status"
            icon={
              rulesSnapshot.workspaceTrusted ? (
                <VerifiedCheckGlyph size={13} />
              ) : (
                <ProblemsDiagGlyph size={13} />
              )
            }
            headline={
              rulesSnapshot.workspaceTrusted
                ? 'Trusted workspace boundary'
                : 'Untrusted workspace boundary'
            }
            detail={
              rulesSnapshot.workspaceTrusted
                ? 'Workspace and global instruction sources are active.'
                : 'Workspace rules are skipped until trusted.'
            }
          />

          <h3 className="agents-rules-heading">Loaded Instruction Sources</h3>
          {rules.length === 0 ? (
            <StudioEmptyState compact title="No instruction sources loaded" detail="Add AGENTS.md or .skarn/rules to customize behavior." />
          ) : (
            <ul className="agents-rules-cards">
              {rules.map((rule) => {
                const untrustedSkip =
                  !rule.active &&
                  (rule.inactive_reason === 'workspace_untrusted' || !rulesSnapshot.workspaceTrusted);
                return (
                  <li
                    key={`${rule.scope}:${rule.path}`}
                    className={`agents-rule-card ${rule.active ? 'is-active' : 'is-skipped'}`}
                  >
                    <div className="agents-rule-card-head">
                      <span className="agents-rule-scope">{rule.scope}</span>
                      <span className={`agents-rule-status ${rule.active ? 'is-active' : 'is-skipped'}`}>
                        {rule.active ? (
                          <VerifiedCheckGlyph size={10} aria-hidden="true" />
                        ) : (
                          <ProblemsDiagGlyph size={10} aria-hidden="true" />
                        )}
                        <span>
                          {rule.active
                            ? 'Active'
                            : untrustedSkip
                            ? 'Skipped (untrusted)'
                            : rule.inactive_reason ?? 'Skipped'}
                        </span>
                      </span>
                    </div>
                    <div className="agents-rule-path" title={rule.path}>{rule.path}</div>
                    {rule.digest && (
                      <div className="agents-rule-meta tabular-nums">
                        sha256: {rule.digest.slice(0, 12)}
                        {rule.scope === 'global' && rule.active ? ' · trusted user profile' : ''}
                      </div>
                    )}
                    {untrustedSkip && (
                      <div className="agents-rule-note">Cannot widen mode or override local_only</div>
                    )}
                  </li>
                );
              })}
            </ul>
          )}

          {contextFiles.length > 0 && (
            <>
              <h3 className="agents-rules-heading">Workspace Context Files</h3>
              <ul className="agents-rules-files">
                {contextFiles.slice(0, 12).map((file) => (
                  <li key={file.path} className="agents-rules-file-row">
                    <FileTypeIcon name={file.path.split(/[\\/]/).pop() || file.path} />
                    <span className="agents-rules-file-path" title={file.path}>{file.path}</span>
                    <span className={`agents-rules-file-badge status-${file.status.toLowerCase()}`}>
                      {file.status}
                    </span>
                  </li>
                ))}
              </ul>
            </>
          )}
        </div>
      ) : !bootstrap.workspace.root ? <div className="agents-context-empty">No project selected. Open a folder or pick a project to browse files and changes.</div>
        : tab === 'changes' ? <AgentsChangesView key={workspaceId} bootstrap={bootstrap} sessionMessages={rulesSnapshot.messages} />
        : <>
          <div ref={treeRef} className="agents-context-tree" role="tree" aria-label="Workspace files">
            {bootstrap.file_tree.root ? renderNode(bootstrap.file_tree.root, 0) : <p>No file tree available. Refresh to retry.</p>}
          </div>
          {selectedPath && <div className="agents-context-actions">
            <button type="button" onClick={() => perform(() => revealInExplorer(selectedPath, context))}>
              <FolderOpen size={13} aria-hidden="true" />
              Reveal in Explorer
            </button>
            <button type="button" onClick={() => perform(() => navigator.clipboard.writeText(selectedPath))}>
              <Copy size={13} aria-hidden="true" />
              Copy path
            </button>
            <button type="button" onClick={() => attachAgentFile(selectedPath, workspaceId)}>
              <Paperclip size={13} aria-hidden="true" />
              Attach file
            </button>
          </div>}
          <AgentsFilePreview key={workspaceId} bootstrap={bootstrap} path={selectedPath} />
        </>}
    </div>
  </aside>;
}
