import type { ProtocolErrorDto } from '../../bridge/bridge';
import type { AgentSession, ChatMessage, ResumableAgentSession } from '../agent/types';

export type SessionRowStatus = 'needs_approval' | 'working' | 'error' | 'unread' | 'idle';

export type SessionRowLiveState = {
  transcript?: readonly ChatMessage[];
  lastError?: ProtocolErrorDto | null;
  hasUnread?: boolean;
};

export type NavigationSession = {
  id: string;
  title: string;
  isRunning: boolean;
  isLive: boolean;
  pinned: boolean;
  needsAttention: boolean;
  hasUnread?: boolean;
  lastError?: ProtocolErrorDto | null;
  updatedAt?: number;
  model?: string;
  branchName?: string;
  messageCount?: number;
  subagentCount?: number;
  pending?: ResumableAgentSession['pending'];
  projectPath?: string | null;
  projectName?: string | null;
};

export type SessionFilter = 'all' | 'running' | 'pinned' | 'attention';
export type ProjectScopeFilter = 'current' | 'all' | 'scratch';

export type ProjectSessionGroup = {
  key: string;
  label: string;
  projectPath: string | null;
  isActiveProject: boolean;
  isScratch: boolean;
  sessions: NavigationSession[];
  latestUpdatedAt: number;
};

export function normalizeProjectPath(path: string | null | undefined): string | null {
  if (!path) return null;
  const trimmed = path.trim();
  if (!trimmed) return null;
  // Preserve Windows drive/UNC or POSIX slashes consistently for comparison while keeping readable label.
  return trimmed.replace(/\\/g, '/').replace(/\/+$/, '') || trimmed;
}

function projectKey(path: string | null | undefined): string {
  const norm = normalizeProjectPath(path);
  return norm ? norm.toLowerCase() : '__no_project__';
}

function projectLabelFromPath(path: string | null | undefined, explicitName?: string | null): string {
  if (explicitName && explicitName.trim() && explicitName !== 'No workspace open') {
    return explicitName.trim();
  }
  const norm = normalizeProjectPath(path);
  if (!norm) return 'No Project';
  const parts = norm.split('/').filter(Boolean);
  return parts[parts.length - 1] || norm;
}

/**
 * Derive ONE mutually exclusive session status in strict priority order:
 * needs_approval > working > error > unread > idle.
 *
 * Tool-level failures inside a turn that subsequently completed are NOT session
 * failures; session `error` is reserved strictly for unhandled turn/provider
 * errors (active `lastError` or the latest turn terminating with `status === 'error'`).
 */
export function deriveSessionRowStatus(
  session: {
    isRunning?: boolean;
    pending?: ResumableAgentSession['pending'];
    hasUnread?: boolean;
    lastError?: ProtocolErrorDto | null;
  },
  liveState?: SessionRowLiveState,
): SessionRowStatus {
  const transcript = liveState?.transcript ?? [];
  const hasPendingApprovalTool = transcript.some((message) =>
    message.toolCalls?.some(
      (tool) => tool.status === 'needs_approval' || String(tool.status) === 'awaiting_approval',
    ),
  );
  if (hasPendingApprovalTool || Boolean(session.pending)) {
    return 'needs_approval';
  }
  if (Boolean(session.isRunning)) {
    return 'working';
  }
  const latestMessage = transcript[transcript.length - 1];
  const activeError = liveState?.lastError ?? session.lastError ?? null;
  if (activeError || latestMessage?.status === 'error') {
    return 'error';
  }
  if (Boolean(liveState?.hasUnread ?? session.hasUnread)) {
    return 'unread';
  }
  return 'idle';
}

export function sessionAttention(transcripts: Record<string, ChatMessage[]>) {
  const attention = new Map<string, 'error' | 'approval'>();
  for (const [id, messages] of Object.entries(transcripts)) {
    if (
      messages.some((message) =>
        message.toolCalls?.some(
          (tool) => tool.status === 'needs_approval' || String(tool.status) === 'awaiting_approval',
        ),
      )
    ) {
      attention.set(id, 'approval');
      continue;
    }
    const latestMessage = messages[messages.length - 1];
    if (latestMessage?.status === 'error') {
      attention.set(id, 'error');
    }
  }
  return attention;
}

function validDate(value: number | null | undefined): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) && value > 0 &&
    !Number.isNaN(new Date(value).getTime()) ? value : undefined;
}

export function formatSessionDate(timestamp: number) {
  const date = new Date(timestamp);
  return {
    dateTime: date.toISOString(),
    label: date.toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' }),
    tooltip: date.toLocaleString(undefined, { dateStyle: 'full', timeStyle: 'long' }),
  };
}

export function formatCompactRelativeTime(timestamp: number, nowMs = Date.now()): string {
  const diffMs = Math.max(0, nowMs - timestamp);
  const seconds = Math.floor(diffMs / 1000);
  if (seconds < 60) return 'now';
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) return `${minutes}m`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours}h`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d`;
  const months = Math.floor(days / 30);
  if (months < 12) return `${months}mo`;
  return `${Math.floor(days / 365)}y`;
}

/** Legacy hydrate invents dates; snapshot metadata marks authoritative live dates. */
export function mergeNavigationSessions(
  live: AgentSession[],
  durable: ResumableAgentSession[],
  pinnedIds: string[],
  attentionIds: readonly string[] = [],
): NavigationSession[] {
  const pinned = new Set(pinnedIds);
  const attention = new Set(attentionIds);
  const rows = new Map<string, NavigationSession>();
  for (const session of durable) {
    rows.set(session.id, {
      id: session.id,
      title: session.title || session.id,
      isRunning: false,
      isLive: false,
      pinned: pinned.has(session.id) || Boolean(session.pinned),
      needsAttention: attention.has(session.id) || Boolean(session.pending),
      updatedAt: validDate(session.updatedAt),
      model: session.model,
      branchName: session.branchName ?? undefined,
      messageCount: session.messageCount,
      pending: session.pending,
      projectPath: session.projectPath ?? null,
      projectName: session.projectName ?? null,
    });
  }
  for (const session of live) {
    const previous = rows.get(session.id);
    const authoritative = session.durable !== undefined || session.modelId !== undefined;
    rows.set(session.id, {
      ...previous,
      id: session.id,
      title: session.title || rows.get(session.id)?.title || session.id,
      isRunning: Boolean(session.isRunning),
      isLive: true,
      pinned: pinned.has(session.id) || Boolean(session.pinned),
      needsAttention: attention.has(session.id) || Boolean(previous?.pending),
      hasUnread: Boolean(session.hasUnread),
      lastError: session.lastError ?? null,
      updatedAt: (authoritative ? validDate(session.updatedAt) ?? validDate(session.createdAt) : undefined)
        ?? previous?.updatedAt,
      model: session.modelId ?? previous?.model,
      branchName: session.branchName ?? previous?.branchName,
      messageCount: previous?.messageCount,
      projectPath: session.projectPath !== undefined ? session.projectPath : previous?.projectPath ?? null,
      projectName: session.projectName !== undefined ? session.projectName : previous?.projectName ?? null,
    });
  }
  return [...rows.values()].sort((a, b) =>
    Number(b.pinned) - Number(a.pinned) || (b.updatedAt ?? 0) - (a.updatedAt ?? 0),
  );
}

export function filterNavigationSessions(rows: NavigationSession[], query: string, filter: SessionFilter) {
  const needle = query.trim().toLocaleLowerCase();
  return rows.filter((row) =>
    (filter !== 'running' || row.isRunning) &&
    (filter !== 'pinned' || row.pinned) &&
    (filter !== 'attention' || row.needsAttention) &&
    (!needle || [row.title, row.id, row.model ?? '', row.branchName ?? ''].some((value) =>
      value.toLocaleLowerCase().includes(needle))),
  );
}

export function cycleNavigationSession(
  rows: readonly NavigationSession[],
  activeSessionId: string,
  delta: 1 | -1,
): string | null {
  if (rows.length === 0) return null;
  const index = rows.findIndex((row) => row.id === activeSessionId);
  if (index < 0) return rows[delta > 0 ? 0 : rows.length - 1]!.id;
  if (rows.length === 1) return null;
  const nextIndex = (index + delta + rows.length) % rows.length;
  return rows[nextIndex]?.id ?? null;
}

export function groupNavigationSessions(rows: NavigationSession[], now = new Date()) {
  const today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
  const yesterday = new Date(now.getFullYear(), now.getMonth(), now.getDate() - 1).getTime();
  const groups = new Map<string, NavigationSession[]>();
  for (const row of rows) {
    const label = row.pinned ? 'Pinned' : row.updatedAt === undefined ? 'Undated'
      : row.updatedAt >= today ? 'Today' : row.updatedAt >= yesterday ? 'Yesterday' : 'Earlier';
    const group = groups.get(label) ?? [];
    group.push(row);
    groups.set(label, group);
  }
  return ['Pinned', 'Today', 'Yesterday', 'Earlier', 'Undated']
    .filter((label) => groups.has(label))
    .map((label) => ({ label, sessions: groups.get(label)! }));
}

export function filterSessionsByProjectScope(
  rows: readonly NavigationSession[],
  scope: ProjectScopeFilter,
  activeProjectPath: string | null | undefined,
): NavigationSession[] {
  if (scope === 'all') return [...rows];
  if (scope === 'scratch') {
    return rows.filter((row) => !normalizeProjectPath(row.projectPath));
  }
  const activeKey = projectKey(activeProjectPath);
  if (activeKey === '__no_project__') {
    return rows.filter((row) => !normalizeProjectPath(row.projectPath));
  }
  return rows.filter((row) => projectKey(row.projectPath) === activeKey);
}

export function projectScopeCounts(
  rows: readonly NavigationSession[],
  activeProjectPath: string | null | undefined,
): { current: number; all: number; scratch: number } {
  const activeKey = projectKey(activeProjectPath);
  let current = 0;
  let scratch = 0;
  for (const row of rows) {
    const key = projectKey(row.projectPath);
    if (key === '__no_project__') scratch += 1;
    if (key === activeKey) current += 1;
  }
  return { current, all: rows.length, scratch };
}

export function groupNavigationSessionsByProject(
  rows: readonly NavigationSession[],
  activeProjectPath: string | null | undefined,
  activeProjectName?: string | null,
): ProjectSessionGroup[] {
  const activeNorm = normalizeProjectPath(activeProjectPath);
  const activeKey = projectKey(activeNorm);
  const grouped = new Map<string, ProjectSessionGroup>();

  for (const row of rows) {
    const normPath = normalizeProjectPath(row.projectPath);
    const isScratch = !normPath;
    const key = projectKey(normPath);
    const isActiveProject = !isScratch && activeKey !== '__no_project__' && key === activeKey;
    const existing = grouped.get(key);
    const updated = row.updatedAt ?? 0;

    if (existing) {
      existing.sessions.push(row);
      if (updated > existing.latestUpdatedAt) existing.latestUpdatedAt = updated;
      if ((!existing.projectPath && row.projectPath) || (existing.label === 'No Project' && row.projectName)) {
        existing.projectPath = row.projectPath ?? existing.projectPath;
        existing.label = isScratch
          ? 'No Project'
          : projectLabelFromPath(row.projectPath, isActiveProject ? activeProjectName ?? row.projectName : row.projectName);
      }
    } else {
      grouped.set(key, {
        key,
        label: isScratch
          ? 'No Project'
          : projectLabelFromPath(row.projectPath, isActiveProject ? activeProjectName ?? row.projectName : row.projectName),
        projectPath: row.projectPath ?? null,
        isActiveProject,
        isScratch,
        sessions: [row],
        latestUpdatedAt: updated,
      });
    }
  }

  return [...grouped.values()].sort((a, b) => {
    if (a.isActiveProject !== b.isActiveProject) return a.isActiveProject ? -1 : 1;
    if (a.isScratch !== b.isScratch) return a.isScratch ? 1 : -1;
    if (b.latestUpdatedAt !== a.latestUpdatedAt) return b.latestUpdatedAt - a.latestUpdatedAt;
    return a.label.localeCompare(b.label);
  });
}
