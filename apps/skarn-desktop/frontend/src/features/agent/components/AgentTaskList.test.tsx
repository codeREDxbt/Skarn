import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import type { AgentTodo } from '../types';
import { AgentTaskList } from './AgentTaskList';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-task-list';
const SESSION_ID = 'sess-tasks';

const SAMPLE_TODOS: AgentTodo[] = [
  { id: 't1', text: 'Inspect Rust protocol DTOs', status: 'completed' },
  {
    id: 't2',
    text: 'Implement dynamic effort UI',
    activeForm: 'Implementing dynamic effort UI',
    status: 'in_progress',
  },
  { id: 't3', text: 'Wire image paste thumbnails', status: 'pending' },
  { id: 't4', text: 'Verify local sandbox permissions', status: 'blocked' },
];

describe('AgentTaskList', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    agentStore.reset();
    agentStore.hydrate(
      makeBootstrap({
        workspace: {
          id: WORKSPACE_ID,
          core_instance_id: 'core-tasks',
          root: 'C:/repo',
          display_name: 'repo',
        },
        chat: {
          sessions: [
            {
              session_id: SESSION_ID,
              title: 'Task session',
              active: true,
              message_ids: [],
              todos: [
                { id: 't1', title: 'Inspect Rust protocol DTOs', status: 'completed', updated_at: 10 },
                {
                  id: 't2',
                  title: 'Implement dynamic effort UI',
                  active_form: 'Implementing dynamic effort UI',
                  status: 'in_progress',
                  updated_at: 20,
                },
                { id: 't3', title: 'Wire image paste thumbnails', status: 'pending', updated_at: 30 },
                { id: 't4', title: 'Verify local sandbox permissions', status: 'blocked', updated_at: 40 },
              ],
            },
          ],
          messages: [],
          active_session_id: SESSION_ID,
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      }),
    );
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders collapsed summary with active_form and tabular progress counter, then expands cleanly', () => {
    render(<AgentTaskList todos={SAMPLE_TODOS} />);

    expect(screen.getByText('Implementing dynamic effort UI')).toBeTruthy();
    expect(screen.getByText('1 / 4')).toBeTruthy();
    expect(screen.queryByRole('list')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Implementing dynamic effort UI/i }));

    expect(screen.getByRole('list')).toBeTruthy();
    expect(screen.getByText('Inspect Rust protocol DTOs')).toBeTruthy();
    expect(screen.getByText('Wire image paste thumbnails')).toBeTruthy();
    expect(screen.getByText('Blocked')).toBeTruthy();
  });

  it('dispatches toggle_session_task, add, and clear_completed commands via agentStore', async () => {
    render(<AgentTaskList todos={SAMPLE_TODOS} defaultExpanded />);

    // Toggle pending task -> completed
    fireEvent.click(screen.getByRole('button', { name: 'Mark "Wire image paste thumbnails" completed' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_ID,
          payload: {
            type: 'toggle_session_task',
            payload: { session_id: SESSION_ID, task_id: 't3', status: 'completed' },
          },
        }),
      });
    });

    // Add task
    const addInput = screen.getByLabelText('New task title');
    fireEvent.change(addInput, { target: { value: 'Run Vitest suite' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add task' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_ID,
          payload: {
            type: 'mutate_session_tasks',
            payload: {
              session_id: SESSION_ID,
              op: { kind: 'add', title: 'Run Vitest suite' },
            },
          },
        }),
      });
    });

    // Clear done
    fireEvent.click(screen.getByRole('button', { name: 'Clear done' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_ID,
          payload: {
            type: 'mutate_session_tasks',
            payload: {
              session_id: SESSION_ID,
              op: { kind: 'clear_completed' },
            },
          },
        }),
      });
    });
  });
});
