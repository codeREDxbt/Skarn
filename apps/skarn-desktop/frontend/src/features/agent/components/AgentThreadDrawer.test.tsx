import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import { useShortcuts } from '../../keymap/use-shortcuts';
import { runCommandAction, type CommandId } from '../../keymap/commands';
import { AgentConversationSurface } from './AgentConversationSurface';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-drawer';
const SESS_1 = 'sess-1';
const SESS_2 = 'sess-2';
const SESS_3 = 'sess-3';

function setupDrawerState() {
  const now = Date.now();
  agentStore.reset();
  agentStore.hydrate(
    makeBootstrap({
      workspace: {
        id: WORKSPACE_ID,
        core_instance_id: 'core-drawer',
        root: 'C:/repo',
        display_name: 'repo',
      },
      models: [{ id: 'gpt-5.2', display_name: 'GPT-5.2', available: true, tool_capability: 'supported' }],
      active_model_id: 'gpt-5.2',
      chat: {
        sessions: [
          {
            session_id: SESS_1,
            title: 'Auth refactor',
            active: false,
            message_ids: [],
            created_at: now - 3600_000,
            updated_at: now - 60_000,
            model_id: 'openai/gpt-5.2',
            branch_name: 'feat/auth',
            pinned: false,
          },
          {
            session_id: SESS_2,
            title: 'Running migration',
            active: true,
            message_ids: [],
            created_at: now - 1800_000,
            updated_at: now - 10_000,
            model_id: 'anthropic/claude-opus-4-6',
            branch_name: 'main',
            pinned: true,
          },
        ],
        messages: [],
        active_session_id: SESS_1,
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
      agent_sessions: [
        {
          session_id: SESS_3,
          title: 'Pending approval fix',
          updated_at: now - 120_000,
          model: 'google/gemini-2.5-pro',
          mode: 'ask_before_changes',
          pending: { kind: 'approval', summary: 'Run cargo test' },
          compacted: false,
          message_count: 6,
          pinned: false,
        },
      ],
    }),
  );
}

function SurfaceWithShortcuts() {
  const settings = makeBootstrap().settings;
  useShortcuts({
    settings,
    enabled: true,
    paletteOpen: false,
    onCommand: (id: CommandId) =>
      runCommandAction(id, {
        layout: () => makeBootstrap().layout,
        toggle: () => {},
        saveLayout: () => {},
        openPalette: () => {},
      }),
    onClosePalette: () => {},
  });
  return <AgentConversationSurface presentation="sidebar" />;
}

describe('AgentThreadDrawer', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    localStorage.clear();
    setupDrawerState();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('toggles open and closed via header History button, Ctrl+Shift+H, and Escape', async () => {
    render(<SurfaceWithShortcuts />);

    expect(screen.queryByRole('dialog', { name: 'Thread history' })).toBeNull();

    // Open via header button
    fireEvent.click(screen.getByRole('button', { name: 'Thread history' }));
    expect(screen.getByRole('dialog', { name: 'Thread history' })).toBeTruthy();

    // Close via Escape
    fireEvent.keyDown(screen.getByLabelText('Search threads'), { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Thread history' })).toBeNull();

    // Open via Ctrl+Shift+H even while focus is inside textarea
    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' });
    textarea.focus();
    fireEvent.keyDown(textarea, { key: 'H', ctrlKey: true, shiftKey: true });
    expect(screen.getByRole('dialog', { name: 'Thread history' })).toBeTruthy();

    // Close via Ctrl+Shift+H
    fireEvent.keyDown(window, { key: 'H', ctrlKey: true, shiftKey: true });
    expect(screen.queryByRole('dialog', { name: 'Thread history' })).toBeNull();
  });

  it('supports search, status filters, pin/unpin, inline rename, delete, and 1-click thread switching', async () => {
    render(<AgentConversationSurface presentation="sidebar" />);
    fireEvent.click(screen.getByRole('button', { name: 'Thread history' }));

    const drawer = screen.getByRole('dialog', { name: 'Thread history' });
    expect(within(drawer).getByText('Auth refactor')).toBeTruthy();
    expect(within(drawer).getByText('Running migration')).toBeTruthy();
    expect(within(drawer).getByText('Pending approval fix')).toBeTruthy();

    // Filter pills
    fireEvent.click(within(drawer).getByRole('tab', { name: /Running/i }));
    expect(within(drawer).getByText('Running migration')).toBeTruthy();
    expect(within(drawer).queryByText('Auth refactor')).toBeNull();

    fireEvent.click(within(drawer).getByRole('tab', { name: /Needs Attention/i }));
    expect(within(drawer).getByText('Pending approval fix')).toBeTruthy();
    expect(within(drawer).queryByText('Running migration')).toBeNull();

    fireEvent.click(within(drawer).getByRole('tab', { name: /Pinned/i }));
    expect(within(drawer).getByText('Running migration')).toBeTruthy();

    fireEvent.click(within(drawer).getByRole('tab', { name: /All/i }));

    // Search
    const search = within(drawer).getByLabelText('Search threads');
    fireEvent.change(search, { target: { value: 'feat/auth' } });
    expect(within(drawer).getByText('Auth refactor')).toBeTruthy();
    expect(within(drawer).queryByText('Running migration')).toBeNull();
    fireEvent.change(search, { target: { value: '' } });

    // Pin Auth refactor -> dispatches set_session_pinned
    fireEvent.click(within(drawer).getByRole('button', { name: 'Pin Auth refactor' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESS_1,
          payload: {
            type: 'set_session_pinned',
            payload: { session_id: SESS_1, pinned: true },
          },
        }),
      });
    });

    // Zero text status badges; clean leading status glyphs instead
    expect(drawer.querySelector('.agent-thread-status-badge')).toBeNull();
    expect(drawer.querySelector('[data-status="working"]')?.getAttribute('title')).toBe('Running');
    expect(drawer.querySelector('[data-status="needs_approval"]')?.getAttribute('title')).toBe('Action required');

    // Inline Rename Auth refactor via Actions (...) menu
    fireEvent.click(within(drawer).getByRole('button', { name: 'Actions for Auth refactor' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Rename session' }));
    const renameInput = within(drawer).getByLabelText('Rename thread title');
    fireEvent.change(renameInput, { target: { value: 'Auth v2' } });
    fireEvent.submit(renameInput.closest('form')!);
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESS_1,
          payload: {
            type: 'rename_session',
            payload: { session_id: SESS_1, title: 'Auth v2' },
          },
        }),
      });
    });
    expect(within(drawer).getByText('Auth v2')).toBeTruthy();

    // Running thread delete menu item is disabled; non-running thread delete confirms and dispatches delete_session
    fireEvent.click(within(drawer).getByRole('button', { name: 'Actions for Running migration' }));
    const runningDeleteBtn = screen.getByRole('menuitem', { name: 'Delete session' }) as HTMLButtonElement;
    expect(runningDeleteBtn.disabled).toBe(true);
    fireEvent.keyDown(runningDeleteBtn, { key: 'Escape' });

    fireEvent.click(within(drawer).getByRole('button', { name: 'Actions for Auth v2' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Delete session' }));
    fireEvent.click(screen.getByRole('menuitem', { name: 'Delete' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: {
            type: 'delete_session',
            payload: { session_id: SESS_1 },
          },
        }),
      });
    });

    // 1-click thread switching on durable SESS_3 -> switches and closes drawer
    await act(async () => {
      fireEvent.click(within(drawer).getByText('Pending approval fix'));
    });
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: {
            type: 'switch_session',
            payload: { session_id: SESS_3 },
          },
        }),
      });
    });
  });
});
