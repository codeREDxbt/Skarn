import { useEffect, useState } from 'react';
import { agentsReadGitDiff, revealInExplorer, type BootstrapState } from '../../bridge/bridge';
import type { ChatMessage } from '../agent/types';
import { attachAgentFile, openAgentFileInEditor } from './AgentsFilePreview';
import { Copy, ExternalLink, FolderOpen, Paperclip, RefreshCw } from '../../components/icons';
import { StudioCallout, StudioEmptyState } from '../../components/StudioCallout';

type Baseline = 'index' | 'working_tree';
type Diff = Awaited<ReturnType<typeof agentsReadGitDiff>>;
type Selection = { path: string; baseline: Baseline };
const normalize = (path: string) => path.replace(/\\/g, '/');

type SessionFileChange = {
  path: string;
  added: number;
  removed: number;
  hunks?: string[];
};

function countUnifiedDiffLines(unifiedDiff: string): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const line of unifiedDiff.split('\n')) {
    if (line.startsWith('+') && !line.startsWith('+++')) added += 1;
    else if (line.startsWith('-') && !line.startsWith('---')) removed += 1;
  }
  return { added, removed };
}

function collectSessionTouchedFiles(messages: ChatMessage[] = []): Map<string, SessionFileChange> {
  const map = new Map<string, SessionFileChange>();
  for (const msg of messages) {
    for (const tool of msg.toolCalls ?? []) {
      const isEdit = tool.toolName === 'edit_file' || tool.toolName === 'write_file' || tool.toolName === 'apply_patch';
      if (!isEdit && !tool.diff) continue;
      const rawPath = tool.argsRaw?.path ?? tool.argsRaw?.filePath;
      const path = typeof rawPath === 'string' && rawPath.trim() ? normalize(rawPath.trim()) : null;
      if (!path) continue;
      const prev = map.get(path);
      map.set(path, {
        path,
        added: (prev?.added ?? 0) + (tool.diff?.added ?? 0),
        removed: (prev?.removed ?? 0) + (tool.diff?.removed ?? 0),
        hunks: tool.diff?.hunks ?? prev?.hunks,
      });
    }
  }
  return map;
}

function renderDiffLines(diffText: string) {
  if (!diffText.includes('\n')) return diffText;
  const lines = diffText.split('\n');
  return lines.map((line, idx) => {
    let cls = 'agents-diff-line';
    if (line.startsWith('+') && !line.startsWith('+++')) cls += ' agents-diff-line--add';
    else if (line.startsWith('-') && !line.startsWith('---')) cls += ' agents-diff-line--del';
    else if (line.startsWith('@@')) cls += ' agents-diff-line--hunk';
    else if (line.startsWith('diff ') || line.startsWith('index ') || line.startsWith('---') || line.startsWith('+++')) cls += ' agents-diff-line--meta';
    return <span key={idx} className={cls}>{line}{idx < lines.length - 1 ? '\n' : ''}</span>;
  });
}

export function AgentsChangesView({
  bootstrap,
  sessionMessages = [],
}: {
  bootstrap: BootstrapState;
  sessionMessages?: ChatMessage[];
}) {
  const [selection, setSelection] = useState<Selection | null>(null);
  const [result, setResult] = useState<{ key: string; diff?: Diff; error?: string } | null>(null);
  const [revision, setRevision] = useState(0);
  const [actionError, setActionError] = useState<string | null>(null);
  const workspaceId = bootstrap.workspace.id;
  const key = `${workspaceId}\0${selection?.path}\0${selection?.baseline}\0${revision}`;
  const files = bootstrap.git.files ?? [...new Set([...bootstrap.git.changed_paths, ...bootstrap.git.staged_paths])].map((path) => ({
    path, staged: bootstrap.git.staged_paths.includes(path), worktree: bootstrap.git.changed_paths.includes(path),
  }));
  const staged = files.filter((file) => file.staged);
  const working = files.filter((file) => file.worktree);
  const dirty = bootstrap.buffers.filter((buffer) => buffer.dirty);
  const conflicts = bootstrap.git.conflicts ?? [];
  const sessionTouched = collectSessionTouchedFiles(sessionMessages);

  useEffect(() => { setSelection(null); setResult(null); setActionError(null); }, [workspaceId]);
  useEffect(() => {
    let current = true;
    if (!selection) return () => { current = false; };
    void agentsReadGitDiff(workspaceId, selection.path, selection.baseline).then((diff) => {
      if (current && diff.workspace_id === workspaceId && diff.path === selection.path && diff.baseline === selection.baseline) {
        setResult({ key, diff });
      }
    }).catch((error: unknown) => { if (current) setResult({ key, error: String(error) }); });
    return () => { current = false; };
  }, [workspaceId, selection, key, bootstrap.git]);

  const group = (title: string, entries: { path: string }[], baseline: Baseline) => <section aria-label={title}>
    <h3>{title} <span className="tabular-nums">{entries.length}</span></h3>
    {entries.length === 0 ? <StudioEmptyState compact title="No files" /> : entries.map(({ path }) => {
      const fileName = path.split('/').pop() ?? path;
      const dirName = path.includes('/') ? path.split('/').slice(0, -1).join('/') : '';
      const touched = sessionTouched.get(normalize(path));
      return (
        <div className="agents-change-row-wrap" key={path}>
          <button className="agents-change-row" type="button" title={path}
            aria-label={path}
            aria-pressed={selection?.path === path && selection.baseline === baseline}
            onClick={() => setSelection({ path, baseline })}>
            <span className={`agents-change-status-badge ${baseline === 'index' ? 'is-added' : 'is-modified'}`}>
              {baseline === 'index' ? 'A' : 'M'}
            </span>
            <span className="agents-change-filename">{fileName}</span>
            {dirName && <span className="agents-change-dir">{dirName}</span>}
            {touched && (touched.added > 0 || touched.removed > 0) && (
              <span className="agents-change-diff-counts tabular-nums">
                <span className="diff-add">+{touched.added}</span>
                <span className="diff-remove">-{touched.removed}</span>
              </span>
            )}
          </button>
          <button
            type="button"
            className="agents-change-open-btn"
            aria-label={`Open ${path} in Editor`}
            title="Open in Editor"
            onClick={() => {
              setActionError(null);
              void openAgentFileInEditor(path, bootstrap).catch((error: unknown) => setActionError(String(error)));
            }}
          >
            <ExternalLink size={12} aria-hidden="true" />
          </button>
        </div>
      );
    })}
  </section>;
  const reply = result?.key === key ? result : null;
  const selectedDirty = dirty.some((buffer) => normalize(buffer.path) === normalize(selection?.path ?? ''));
  const selectedSessionDiff = selection ? sessionTouched.get(normalize(selection.path)) : undefined;
  const loadedCounts = reply?.diff?.unified_diff ? countUnifiedDiffLines(reply.diff.unified_diff) : null;

  return <div className="agents-changes-view">
    <p className="agents-context-muted">{bootstrap.git.branch ? `Branch: ${bootstrap.git.branch}` : 'No branch reported'}</p>
    {sessionTouched.size > 0 && (
      <section aria-label="Session touched files">
        <h3>Session touched <span className="tabular-nums">{sessionTouched.size}</span></h3>
        {[...sessionTouched.values()].map((entry) => {
          const fileName = entry.path.split('/').pop() ?? entry.path;
          return (
            <div className="agents-change-row-wrap" key={`session-${entry.path}`}>
              <button
                type="button"
                className="agents-change-row"
                title={entry.path}
                aria-label={`Session change ${entry.path}`}
                aria-pressed={selection?.path === entry.path && selection.baseline === 'working_tree'}
                onClick={() => setSelection({ path: entry.path, baseline: 'working_tree' })}
              >
                <span className="agents-change-status-badge is-modified">M</span>
                <span className="agents-change-filename">{fileName}</span>
                <span className="agents-change-diff-counts tabular-nums">
                  <span className="diff-add">+{entry.added}</span>
                  <span className="diff-remove">-{entry.removed}</span>
                </span>
              </button>
              <button
                type="button"
                className="agents-change-open-btn"
                aria-label={`Open ${entry.path} in Editor`}
                title="Open in Editor"
                onClick={() => {
                  setActionError(null);
                  void openAgentFileInEditor(entry.path, bootstrap).catch((error: unknown) => setActionError(String(error)));
                }}
              >
                <ExternalLink size={12} aria-hidden="true" />
              </button>
            </div>
          );
        })}
      </section>
    )}
    {group('Staged · HEAD to index', staged, 'index')}
    {group('Working tree · index to disk', working, 'working_tree')}
    <section aria-label="Conflicts">
      <h3>Conflicts <span className="tabular-nums">{conflicts.length}</span></h3>
      {conflicts.length === 0 ? <StudioEmptyState compact title="No conflicts" /> : conflicts.map((path) => (
        <div className="agents-change-row-wrap" key={path}>
          <button type="button" className="agents-change-row" aria-label={path} onClick={() => setSelection({ path, baseline: 'working_tree' })}>
            <span className="agents-change-status-badge is-conflict">!</span>
            <span className="agents-change-filename">{path.split('/').pop() ?? path}</span>
          </button>
          <button
            type="button"
            className="agents-change-open-btn"
            aria-label={`Open ${path} in Editor`}
            title="Open in Editor"
            onClick={() => {
              setActionError(null);
              void openAgentFileInEditor(path, bootstrap).catch((error: unknown) => setActionError(String(error)));
            }}
          >
            <ExternalLink size={12} aria-hidden="true" />
          </button>
        </div>
      ))}
    </section>
    <section aria-label="Unsaved buffers">
      <h3>Unsaved buffers <span className="tabular-nums">{dirty.length}</span></h3>
      {dirty.length === 0 ? (
        <StudioEmptyState compact title="No unsaved buffers" />
      ) : (
        <p className="agents-context-muted">Unsaved edits are excluded from disk diffs.</p>
      )}
      {dirty.map((buffer) => <div key={buffer.buffer_id} className="agents-context-unsaved">{buffer.path}</div>)}
    </section>
    {selection && <section className="agents-diff-preview" aria-label={`Diff ${selection.path}`}>
      <header>
        <h3>{selection.path}</h3>
        <span className={`agents-preview-baseline-badge agents-preview-baseline-badge--${selection.baseline === 'index' ? 'index' : 'worktree'}`}>
          {selection.baseline === 'index' ? 'STAGED · HEAD → Index' : 'WORKING TREE · Index → Disk'}
        </span>
        {(loadedCounts || selectedSessionDiff) && (
          <span className="agents-change-diff-counts tabular-nums">
            <span className="diff-add">+{(loadedCounts ?? selectedSessionDiff)!.added}</span>
            <span className="diff-remove">-{(loadedCounts ?? selectedSessionDiff)!.removed}</span>
          </span>
        )}
      </header>
      <p>{selection.baseline === 'index' ? 'Staged: HEAD to index' : 'Working tree: index to disk'}</p>
      {selectedDirty && (
        <StudioCallout
          tone="warning"
          compact
          role="status"
          headline="Unsaved edits are not included in this diff."
        />
      )}
      <div className="agents-context-actions">
        <button type="button" onClick={() => {
          setActionError(null);
          void openAgentFileInEditor(selection.path, bootstrap).catch((error: unknown) => setActionError(String(error)));
        }}>
          <ExternalLink size={14} aria-hidden="true" />
          Open in Editor
        </button>
        <button type="button" onClick={() => attachAgentFile(selection.path, workspaceId)}>
          <Paperclip size={14} aria-hidden="true" />
          Attach
        </button>
        <button type="button" onClick={() => {
          setActionError(null);
          void Promise.resolve().then(() => revealInExplorer(selection.path, {
            core_instance_id: bootstrap.core_instance_id,
            workspace_id: workspaceId,
            session_id: null,
          })).catch((error: unknown) => setActionError(String(error)));
        }}>
          <FolderOpen size={14} aria-hidden="true" />
          Reveal in Explorer
        </button>
        <button type="button" onClick={() => {
          setActionError(null);
          void Promise.resolve().then(() => navigator.clipboard.writeText(selection.path))
            .catch((error: unknown) => setActionError(String(error)));
        }}>
          <Copy size={14} aria-hidden="true" />
          Copy path
        </button>
        <button type="button" onClick={() => setRevision((value) => value + 1)}>
          <RefreshCw size={14} aria-hidden="true" />
          Reload diff
        </button>
      </div>
      {actionError && <StudioCallout tone="danger" compact role="alert" headline={actionError} />}
      {reply?.error ? <StudioCallout tone="danger" compact role="alert" headline={reply.error} /> : !reply?.diff ? <p role="status">Loading diff…</p>
        : <><pre tabIndex={0} className="agents-diff-pre">{reply.diff.unified_diff ? renderDiffLines(reply.diff.unified_diff) : selectedSessionDiff?.hunks?.length ? renderDiffLines(selectedSessionDiff.hunks.join('\n')) : 'No text diff available for this baseline.'}</pre>
          {reply.diff.truncated && (
            <StudioCallout
              tone="neutral"
              compact
              role="status"
              headline="Diff is partial: truncated at 256 KiB."
            />
          )}</>}
    </section>}
  </div>;
}
