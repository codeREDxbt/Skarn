import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../../testing/fixtures';
import {
  filterSessionsByProjectScope,
  groupNavigationSessionsByProject,
  type NavigationSession,
} from '../../agents-workspace/session-navigation';
import { agentStore } from '../agent-store';
import { AgentThreadDrawer } from './AgentThreadDrawer';
import { ProjectSwitcherPopover } from './ProjectSwitcherPopover';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

function setupProjectsState() {
  const now = Date.now();
  agentStore.reset();
  agentStore.hydrate(
    makeBootstrap({
      workspace: {
        id: 'ws-alpha',
        core_instance_id: 'core-h2',
        root: 'C:/work/alpha',
        display_name: 'alpha',
      },
      active_project_path: 'C:/work/alpha',
      recent_projects: [
        { path: 'C:/work/alpha', name: 'alpha', last_opened_at: now - 1000 },
        { path: 'C:/work/beta', name: 'beta', last_opened_at: now - 5000 },
      ],
      models: [{ id: 'gpt-5.2', display_name: 'GPT-5.2', available: true, tool_capability: 'supported' }],
      active_model_id: 'gpt-5.2',
      chat: {
        sessions: [
          {
            session_id: 'sess-alpha',
            title: 'Alpha task',
            active: true,
            message_ids: [],
            created_at: now - 10_000,
            updated_at: now - 2000,
            project_path: 'C:/work/alpha',
            project_name: 'alpha',
          },
          {
            session_id: 'sess-scratch',
            title: 'Scratch note',
            active: false,
            message_ids: [],
            created_at: now - 20_000,
            updated_at: now - 3000,
          },
        ],
        messages: [],
        active_session_id: 'sess-alpha',
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
      agent_sessions: [
        {
          session_id: 'sess-beta',
          title: 'Beta investigation',
          updated_at: now - 1000,
          model: 'gpt-5.2',
          mode: 'ask_before_changes',
          compacted: false,
          message_count: 3,
          project_path: 'C:/work/beta',
          project_name: 'beta',
        },
      ],
    }),
  );
}

describe('ProjectSwitcherPopover & project-wise session grouping', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    localStorage.clear();
    setupProjectsState();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('pins the active project first, orders other projects by recency, and puts scratch chats under No Project', () => {
    const rows: NavigationSession[] = [
      { id: 'b', title: 'Beta old', isRunning: false, isLive: false, pinned: false, needsAttention: false, updatedAt: 5000, projectPath: 'C:/work/beta', projectName: 'beta' },
      { id: 's', title: 'Scratch', isRunning: false, isLive: true, pinned: false, needsAttention: false, updatedAt: 9000, projectPath: null, projectName: null },
      { id: 'a', title: 'Alpha older', isRunning: false, isLive: true, pinned: false, needsAttention: false, updatedAt: 2000, projectPath: 'C:/work/alpha', projectName: 'alpha' },
      { id: 'g', title: 'Gamma newer', isRunning: false, isLive: false, pinned: false, needsAttention: false, updatedAt: 8000, projectPath: 'C:/work/gamma', projectName: 'gamma' },
    ];

    const groups = groupNavigationSessionsByProject(rows, 'C:/work/alpha', 'alpha');
    expect(groups.map((g) => g.label)).toEqual(['alpha', 'gamma', 'beta', 'No Project']);
    expect(groups[0]!.isActiveProject).toBe(true);
    expect(groups[3]!.isScratch).toBe(true);

    expect(filterSessionsByProjectScope(rows, 'current', 'C:/work/alpha').map((r) => r.id)).toEqual(['a']);
    expect(filterSessionsByProjectScope(rows, 'scratch', 'C:/work/alpha').map((r) => r.id)).toEqual(['s']);
    expect(filterSessionsByProjectScope(rows, 'all', 'C:/work/alpha')).toHaveLength(4);
  });

  it('dispatches clear_active_project for Work without a project and select_project for a recent project', async () => {
    render(<ProjectSwitcherPopover />);

    fireEvent.click(screen.getByRole('button', { name: /Active project:/i }));
    const dialog = screen.getByRole('dialog', { name: 'Switch project' });

    fireEvent.click(within(dialog).getByRole('button', { name: /Work without a project/i }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: null,
          payload: { type: 'clear_active_project' },
        }),
      });
    });

    fireEvent.click(screen.getByRole('button', { name: 'No Project' }));
    const reopened = screen.getByRole('dialog', { name: 'Switch project' });
    fireEvent.click(within(reopened).getByText('beta'));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: null,
          payload: {
            type: 'select_project',
            payload: { path: 'C:/work/beta' },
          },
        }),
      });
    });
  });

  it('groups drawer threads by project, filters by scope, and creates a new chat directly inside any project group', async () => {
    const onClose = vi.fn();
    render(<AgentThreadDrawer open onClose={onClose} />);

    const drawer = screen.getByRole('dialog', { name: 'Thread history' });
    expect(within(drawer).getByRole('region', { name: 'alpha' })).toBeTruthy();
    expect(within(drawer).getByRole('region', { name: 'beta' })).toBeTruthy();
    expect(within(drawer).getByRole('region', { name: 'No Project' })).toBeTruthy();

    // Filter to No Project
    const scopeGroup = within(drawer).getByRole('group', { name: 'Filter by project' });
    fireEvent.click(within(scopeGroup).getByRole('button', { name: /No Project\s*1/i }));
    expect(within(drawer).getByText('Scratch note')).toBeTruthy();
    expect(within(drawer).queryByText('Alpha task')).toBeNull();
    expect(within(drawer).queryByText('Beta investigation')).toBeNull();

    // Restore All Projects
    fireEvent.click(within(scopeGroup).getByRole('button', { name: /All Projects\s*3/i }));

    // Click inline "+ New chat in beta"
    fireEvent.click(within(drawer).getByRole('button', { name: 'New chat in beta' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: {
            type: 'select_project',
            payload: { path: 'C:/work/beta' },
          },
        }),
      });
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: { type: 'new_session' },
        }),
      });
    });
  });

  it('clamps the portaled popover within >= 8px of every viewport edge even near x=0 in a narrow sidebar', () => {
    const prevWidth = window.innerWidth;
    const prevHeight = window.innerHeight;
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 260 });
    Object.defineProperty(window, 'innerHeight', { configurable: true, value: 420 });

    try {
      render(<ProjectSwitcherPopover compact placement="down" align="right" />);
      const trigger = screen.getByRole('button', { name: /Active project:/i });
      vi.spyOn(trigger, 'getBoundingClientRect').mockReturnValue({
        left: 2,
        right: 210,
        top: 120,
        bottom: 142,
        width: 208,
        height: 22,
        x: 2,
        y: 120,
        toJSON: () => ({}),
      });

      fireEvent.click(trigger);
      const dialog = screen.getByRole('dialog', { name: 'Switch project' });
      expect(dialog.parentElement).toBe(document.body);
      const leftPx = Number.parseFloat(dialog.style.left);
      const maxWidthPx = Number.parseFloat(dialog.style.maxWidth);
      expect(leftPx).toBeGreaterThanOrEqual(8);
      expect(maxWidthPx).toBeLessThanOrEqual(Math.min(300, 260 - 16));
      expect(leftPx + maxWidthPx).toBeLessThanOrEqual(260 - 8);
    } finally {
      Object.defineProperty(window, 'innerWidth', { configurable: true, value: prevWidth });
      Object.defineProperty(window, 'innerHeight', { configurable: true, value: prevHeight });
    }
  });
});
