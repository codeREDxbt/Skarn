import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { getFrontendSurface } from '../../app/surface';
import { makeBootstrap } from '../../testing/fixtures';

const harness = vi.hoisted(() => ({
  getBootstrapState: vi.fn(),
  getEventsAfter: vi.fn(),
  listenProtocolEvent: vi.fn(),
  getAgentsSnapshot: vi.fn(),
  getAgentPreferences: vi.fn(),
  subscribeAgentPreferences: vi.fn(),
  markFrontendReady: vi.fn(),
  openEditorWindow: vi.fn(),
  agentsReadFilePreview: vi.fn(),
  agentsReadGitDiff: vi.fn(),
  selectProject: vi.fn(),
  getApiKeyStatus: vi.fn(),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  getBootstrapState: harness.getBootstrapState,
  getEventsAfter: harness.getEventsAfter,
  listenProtocolEvent: harness.listenProtocolEvent,
  getAgentsSnapshot: harness.getAgentsSnapshot,
  getAgentPreferences: harness.getAgentPreferences,
  subscribeAgentPreferences: harness.subscribeAgentPreferences,
  markFrontendReady: harness.markFrontendReady,
  openEditorWindow: harness.openEditorWindow,
  agentsReadFilePreview: harness.agentsReadFilePreview,
  agentsReadGitDiff: harness.agentsReadGitDiff,
  selectProject: harness.selectProject,
  getApiKeyStatus: harness.getApiKeyStatus,
}));

import { AgentsWindowApp } from './AgentsWindowApp';

describe('AgentsWindowApp standalone mode (?surface=agents)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    window.history.pushState({}, '', '/?surface=agents');
    Object.defineProperty(HTMLElement.prototype, 'clientWidth', { configurable: true, value: 1400 });

    const bootstrap = makeBootstrap({
      workspace: {
        id: 'ws-standalone',
        core_instance_id: 'core-0001',
        root: 'C:/repo',
        display_name: 'repo',
      },
      active_project_path: 'C:/repo',
      recent_projects: [
        { path: 'C:/repo', name: 'repo', last_opened_at: 200 },
        { path: 'C:/other', name: 'other', last_opened_at: 100 },
      ],
      models: [{ id: 'claude-sonnet-4', display_name: 'Claude Sonnet 4', available: true }],
      active_model_id: 'claude-sonnet-4',
      available_skills: [
        { name: 'skarn-craft', description: 'Craft check', path: '.agents/skills/skarn-craft/SKILL.md', scope: 'workspace' },
      ],
      file_tree: {
        root: {
          path: 'C:/repo',
          name: 'repo',
          kind: 'directory',
          children: [{ path: 'src/main.ts', name: 'main.ts', kind: 'file', children: [] }],
        },
      },
      git: {
        branch: 'main',
        changed_paths: ['src/main.ts'],
        staged_paths: [],
        files: [{ path: 'src/main.ts', staged: false, worktree: true }],
      },
      chat: {
        sessions: [
          {
            session_id: 'sess-standalone',
            title: 'Standalone session',
            active: true,
            message_ids: ['m-1'],
            project_path: 'C:/repo',
            project_name: 'repo',
          },
        ],
        messages: [
          {
            message_id: 'm-1',
            session_id: 'sess-standalone',
            role: 'assistant',
            text: 'Ready in standalone Agents window.',
          },
        ],
        active_session_id: 'sess-standalone',
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
      settings: {
        ...makeBootstrap().settings,
        theme: 'galaxy',
      },
      startup_mode: 'agents_standalone',
      last_active_surface: 'agents',
      keep_running_in_tray: true,
    });

    harness.getBootstrapState.mockResolvedValue(bootstrap);
    harness.getEventsAfter.mockResolvedValue([]);
    harness.listenProtocolEvent.mockResolvedValue(vi.fn());
    harness.getAgentsSnapshot.mockResolvedValue({
      protocol_version: 1,
      core_instance_id: 'core-0001',
      workspace_id: 'ws-standalone',
      snapshot_sequence: 1,
      selected_session_id: 'sess-standalone',
      sessions: [
        {
          session_id: 'sess-standalone',
          title: 'Standalone session',
          created_at: 100,
          updated_at: 200,
          model_id: 'claude-sonnet-4',
          mode: 'execute',
          durable: false,
          active_request_id: null,
          active_turn_id: null,
          state: null,
          messages: [
            {
              message_id: 'm-1',
              session_id: 'sess-standalone',
              role: 'assistant',
              text: 'Ready in standalone Agents window.',
            },
          ],
          timeline: [],
          approvals: [],
          plan_phase: 'executing',
          plan: null,
          todos: [],
          queue: [],
          subagents: [],
          project_path: 'C:/repo',
          project_name: 'repo',
        },
      ],
    });
    harness.getApiKeyStatus.mockResolvedValue({
      connected: true,
      has_key: true,
      source: 'keyring',
      base_url: 'https://api.anthropic.com',
      key_hint: 'sk-...test',
      active_model_id: 'claude-sonnet-4',
    });
    harness.getAgentPreferences.mockResolvedValue({
      revision: 1,
      temperature: 0.3,
      systemInstructions: '',
      customModelId: '',
      selectedModel: 'claude-sonnet-4',
      reasoningEffort: 'standard',
    });
    harness.subscribeAgentPreferences.mockResolvedValue(vi.fn());
    harness.markFrontendReady.mockResolvedValue(undefined);
    harness.openEditorWindow.mockResolvedValue({ acknowledged: true });
    harness.agentsReadFilePreview.mockResolvedValue({
      workspace_id: 'ws-standalone',
      path: 'src/main.ts',
      text: 'export const ready = true;',
      source: 'disk',
      dirty: false,
      version: null,
      byte_length: 26,
      truncated: false,
      binary: false,
    });
    harness.agentsReadGitDiff.mockResolvedValue({
      workspace_id: 'ws-standalone',
      path: 'src/main.ts',
      baseline: 'working_tree',
      unified_diff: '+export const ready = true;',
      truncated: false,
    });
    harness.selectProject.mockResolvedValue({ acknowledged: true });
  });

  afterEach(() => {
    cleanup();
    window.history.pushState({}, '', '/');
    delete document.documentElement.dataset.theme;
  });

  it('boots independently with ?surface=agents, opens Settings, and dispatches open_editor_window from header, file preview, and diff view', async () => {
    expect(getFrontendSurface()).toEqual({ kind: 'agents', id: 'agents' });

    render(<AgentsWindowApp />);

    const openEditorBtn = await screen.findByRole('button', { name: 'Open Editor' });
    expect(document.documentElement.dataset.theme).toBe('galaxy');
    expect(await screen.findByText('Ready in standalone Agents window.')).toBeTruthy();

    // Header Open Editor dispatches open_editor_window with active project_path
    fireEvent.click(openEditorBtn);
    await waitFor(() =>
      expect(harness.openEditorWindow).toHaveBeenCalledWith(
        { projectPath: 'C:/repo' },
        expect.objectContaining({ core_instance_id: 'core-0001', workspace_id: 'ws-standalone', session_id: null }),
      ),
    );

    // Opens Settings cleanly without an Editor window
    fireEvent.click(screen.getByRole('button', { name: 'Open Settings' }));
    expect(await screen.findByRole('dialog', { name: 'Settings' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'General' }));
    expect(screen.getByTestId('startup-surface-card')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Close settings' }));
    expect(screen.queryByRole('dialog', { name: 'Settings' })).toBeNull();

    // Inline file preview + Open in Editor dispatch with file_path
    fireEvent.click(await screen.findByRole('tab', { name: 'Files' }));
    fireEvent.click(await screen.findByRole('treeitem', { name: 'main.ts' }));
    expect(await screen.findByText('export const ready = true;')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Open in Editor' }));
    await waitFor(() =>
      expect(harness.openEditorWindow).toHaveBeenCalledWith(
        { projectPath: 'C:/repo', filePath: 'src/main.ts' },
        expect.objectContaining({ workspace_id: 'ws-standalone', session_id: null }),
      ),
    );

    // Inline diff inspection + Open in Editor dispatch from Changes tab
    fireEvent.click(screen.getByRole('tab', { name: /Changes/ }));
    fireEvent.click(await screen.findByRole('button', { name: 'src/main.ts' }));
    expect(await screen.findByText('+export const ready = true;')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Open src/main.ts in Editor' }));
    await waitFor(() =>
      expect(harness.openEditorWindow).toHaveBeenLastCalledWith(
        { projectPath: 'C:/repo', filePath: 'src/main.ts' },
        expect.objectContaining({ workspace_id: 'ws-standalone', session_id: null }),
      ),
    );

    // Customizations & Automations render cleanly in standalone Agents mode
    fireEvent.click(screen.getByRole('button', { name: 'Customizations' }));
    expect(await screen.findByRole('heading', { name: 'Customizations' })).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Automations' }));
    expect(await screen.findByRole('heading', { name: 'Automations' })).toBeTruthy();
    expect(screen.getByTestId('workflows-empty')).toBeTruthy();
  });
});
