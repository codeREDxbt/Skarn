import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../../testing/fixtures';
import { getAppSnapshot } from '../../../app/app-store';
import { editorStore } from '../../editor/editor-store';
import { liveBrowserStore } from '../../browser/live-browser-store';
import { agentStore } from '../agent-store';
import { clearAgentDraft } from '../draft-store';
import { AgentComposer } from './AgentComposer';
import { AgentExecutionFeed } from './AgentExecutionFeed';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-composer-mentions';
const SESSION_ID = 'sess-composer-mentions';

function setupState(withWorkspace = true) {
  const bootstrap = makeBootstrap({
    workspace: withWorkspace
      ? {
          id: WORKSPACE_ID,
          core_instance_id: 'core-0001',
          root: 'C:/repo',
          display_name: 'repo',
        }
      : {
          id: 'no-workspace',
          core_instance_id: 'core-0001',
          root: null,
          display_name: 'Scratch',
        },
    file_tree: withWorkspace
      ? {
          root: {
            path: '.',
            name: 'repo',
            kind: 'directory',
            children: [
              {
                path: 'src',
                name: 'src',
                kind: 'directory',
                children: [
                  { path: 'src/bridge.ts', name: 'bridge.ts', kind: 'file', children: [] },
                  { path: 'src/app.tsx', name: 'app.tsx', kind: 'file', children: [] },
                ],
              },
            ],
          },
        }
      : { root: null },
    available_skills: [
      {
        name: 'check-skill',
        description: 'Run verification checks',
        path: '.agents/skills/check-skill/SKILL.md',
        scope: 'workspace',
      },
    ],
    rules_in_effect: [
      {
        path: 'C:/repo/AGENTS.md',
        scope: 'workspace',
        active: true,
        digest: 'deadbeef1234',
      },
    ],
    git: withWorkspace
      ? { branch: 'main', changed_paths: ['src/bridge.ts'], staged_paths: [] }
      : { branch: null, changed_paths: [], staged_paths: [] },
    models: [
      {
        id: 'gpt-4o',
        display_name: 'GPT-4o',
        available: true,
        tool_capability: 'supported',
        reasoning_capability: {
          kind: 'levels',
          supported_levels: ['low', 'medium', 'high'],
          default_level: 'medium',
          mandatory: false,
          supports_custom_passthrough: false,
        },
      },
    ],
    active_model_id: 'gpt-4o',
    chat: {
      sessions: [{ session_id: SESSION_ID, title: 'Mentions Session', active: true, message_ids: [] }],
      messages: [],
      active_session_id: SESSION_ID,
      active_request_id: null,
      active_turn_id: null,
      pending_approval: null,
    },
  });

  getAppSnapshot().bootstrap = bootstrap;
  agentStore.reset();
  clearAgentDraft(withWorkspace ? WORKSPACE_ID : 'no-workspace', SESSION_ID, 'main');
  agentStore.hydrate(bootstrap);
  if (!withWorkspace) {
    // Allow composer send gate check only in workspace tests cleanly; Scratch check is purely popover UI.
  }
  editorStore.reset();
  return bootstrap;
}

describe('AgentComposer @ mentions and / slash commands', () => {
  let prevBootstrap: ReturnType<typeof getAppSnapshot>['bootstrap'];

  beforeEach(() => {
    prevBootstrap = getAppSnapshot().bootstrap;
    vi.clearAllMocks();
    vi.mocked(invoke).mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === 'dispatch_command') {
        const envelope = (args as { envelope?: { payload?: { type?: string } } })?.envelope;
        if (envelope?.payload?.type === 'search_mentions') {
          return {
            has_workspace: Boolean(getAppSnapshot().bootstrap?.workspace.root),
            items: getAppSnapshot().bootstrap?.workspace.root
              ? [
                  { kind: 'file', label: 'bridge.ts', path: 'src/bridge.ts', description: null, active: true },
                  { kind: 'folder', label: 'src', path: 'src', description: null, active: true },
                ]
              : [],
            skills: getAppSnapshot().bootstrap?.available_skills ?? [],
            rules: getAppSnapshot().bootstrap?.rules_in_effect ?? [],
          };
        }
      }
      return { acknowledged: true };
    });
    localStorage.clear();
    liveBrowserStore.reset();
  });

  afterEach(() => {
    getAppSnapshot().bootstrap = prevBootstrap;
    agentStore.reset();
    editorStore.reset();
    liveBrowserStore.reset();
    vi.restoreAllMocks();
  });

  it('filters @ mentions, supports ArrowDown/Enter selection, renders removable chips, and dispatches context_mentions', async () => {
    setupState(true);
    render(
      <>
        <AgentExecutionFeed
          messages={agentStore.getSnapshot().messages}
          inFlight={false}
          thinkingState="breathing"
          metrics={agentStore.getSnapshot().metrics}
        />
        <AgentComposer
          inFlight={false}
          streamingActivityLevel={0}
          permissionMode={agentStore.getSnapshot().permissionMode}
          reasoningEffort={agentStore.getSnapshot().reasoningEffort}
          promptHistory={[]}
        />
      </>,
    );

    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' }) as HTMLTextAreaElement;
    fireEvent.change(textarea, { target: { value: 'Check @bridge', selectionStart: 13 } });

    const listbox = await screen.findByRole('listbox', { name: 'Context mentions' });
    expect(within(listbox).getByText('Files & Folders')).toBeTruthy();
    expect(within(listbox).getByText('src/bridge.ts')).toBeTruthy();

    // Pressing Enter selects the highlighted match cleanly without prematurely sending the turn
    fireEvent.keyDown(textarea, { key: 'Enter' });
    expect(screen.queryByRole('listbox', { name: 'Context mentions' })).toBeNull();
    expect(textarea.value).toBe('Check ');

    // Removable mention chip appears
    const removeBtn = screen.getByRole('button', { name: /Remove mention/i });
    expect(removeBtn).toBeTruthy();

    // Send prompt + mention to backend
    fireEvent.change(textarea, { target: { value: 'Check bridge types', selectionStart: 18 } });
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));

    await waitFor(() => {
      const calls = vi.mocked(invoke).mock.calls;
      const sendCall = calls.find((call) => {
        const envelope = (call[1] as { envelope?: { payload?: { type?: string } } })?.envelope;
        return envelope?.payload?.type === 'send_agent';
      });
      expect(sendCall).toBeDefined();
      const request = (
        sendCall![1] as {
          envelope: {
            payload: { payload: { request: { context_mentions?: Array<{ path?: string; kind: string }> } } };
          };
        }
      ).envelope.payload.payload.request;
      expect(request.context_mentions?.some((m) => m.kind === 'file' && m.path === 'src/bridge.ts')).toBe(true);
    });
  });

  it('renders calm Scratch notice when no workspace is open and shows user message mention badges', () => {
    setupState(false);
    render(
      <>
        <AgentExecutionFeed
          messages={[
            {
              id: 'u-1',
              role: 'user',
              content: 'Inspect this',
              contextMentions: [{ kind: 'skill', label: 'check-skill', path: '.agents/skills/check-skill/SKILL.md' }],
              status: 'complete',
              timestamp: 1,
            },
          ]}
          inFlight={false}
          thinkingState="breathing"
          metrics={agentStore.getSnapshot().metrics}
        />
        <AgentComposer
          inFlight={false}
          streamingActivityLevel={0}
          permissionMode="ask_before_changes"
          reasoningEffort="medium"
          promptHistory={[]}
        />
      </>,
    );

    expect(screen.getByRole('list', { name: 'Attached context mentions' })).toBeTruthy();
    expect(screen.getByText('check-skill')).toBeTruthy();

    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' });
    fireEvent.change(textarea, { target: { value: '@', selectionStart: 1 } });

    const listbox = screen.getByRole('listbox', { name: 'Context mentions' });
    expect(within(listbox).getByText('Open a project to tag files')).toBeTruthy();
    expect(within(listbox).getByText('Live Context')).toBeTruthy();
    expect(within(listbox).getByText('Skills & Rules')).toBeTruthy();

    // Esc closes popover cleanly
    fireEvent.keyDown(textarea, { key: 'Escape' });
    expect(screen.queryByRole('listbox', { name: 'Context mentions' })).toBeNull();
  });

  it('opens / slash popover with built-ins + workspace skills and executes /plan, /deepen, /browser, /review, /skill', async () => {
    setupState(true);
    const { rerender } = render(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );

    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' }) as HTMLTextAreaElement;

    // 1. Typing / opens popover with built-in commands & skill commands
    fireEvent.change(textarea, { target: { value: '/', selectionStart: 1 } });
    const slashBox = screen.getByRole('listbox', { name: 'Slash commands' });
    expect(within(slashBox).getByText('/deepen')).toBeTruthy();
    expect(within(slashBox).getByText('/compact')).toBeTruthy();
    expect(within(slashBox).getByText('/browser [url]')).toBeTruthy();
    expect(within(slashBox).getByText('/plan')).toBeTruthy();
    expect(within(slashBox).getByText('/review')).toBeTruthy();
    expect(within(slashBox).getByText('/new')).toBeTruthy();
    expect(within(slashBox).getByText('/skill:check-skill')).toBeTruthy();

    // 2. /plan switches mode to read_only
    fireEvent.change(textarea, { target: { value: '/plan', selectionStart: 5 } });
    fireEvent.keyDown(textarea, { key: 'Enter' });
    expect(agentStore.getSnapshot().permissionMode).toBe('read_only');

    // 3. /deepen sets reasoning effort to high
    rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    fireEvent.change(textarea, { target: { value: '/deepen', selectionStart: 7 } });
    fireEvent.keyDown(textarea, { key: 'Enter' });
    expect(agentStore.getSnapshot().reasoningEffort).toBe('high');

    // 4. /browser <url> opens liveBrowserStore targeting URL
    fireEvent.change(textarea, { target: { value: '/browser http://localhost:5173', selectionStart: 28 } });
    fireEvent.keyDown(textarea, { key: 'Enter' });
    expect(liveBrowserStore.getSnapshot().open).toBe(true);
    expect(liveBrowserStore.getSnapshot().pendingUrl).toBe('http://localhost:5173/');

    // 5. /review attaches git diff mention chip and review prompt
    fireEvent.change(textarea, { target: { value: '/review', selectionStart: 7 } });
    expect(screen.getByRole('listbox', { name: 'Slash commands' })).toBeTruthy();
    fireEvent.keyDown(textarea, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Remove mention git diff/i })).toBeTruthy();
    });
    expect(textarea.value).toContain('review');

    // 6. /skill:check-skill attaches skill mention chip cleanly
    fireEvent.change(textarea, { target: { value: '/skill:check-skill', selectionStart: 18 } });
    fireEvent.keyDown(textarea, { key: 'Enter' });
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Remove mention check-skill' })).toBeTruthy();
    });
  });
});
