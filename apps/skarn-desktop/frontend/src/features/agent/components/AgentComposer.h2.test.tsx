import { cleanup, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import { clearAgentDraft } from '../draft-store';
import { AgentComposer } from './AgentComposer';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-composer-h2';
const SESSION_ID = 'sess-composer-h2';

function hydrateComposerState(withRules: boolean) {
  agentStore.reset();
  clearAgentDraft(WORKSPACE_ID, SESSION_ID, 'main');
  agentStore.hydrate(
    makeBootstrap({
      workspace: {
        id: WORKSPACE_ID,
        core_instance_id: 'core-h2',
        root: 'C:/repo',
        display_name: 'repo',
      },
      models: [
        {
          id: 'openai/gpt-5.2',
          display_name: 'GPT-5.2',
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
      active_model_id: 'openai/gpt-5.2',
      rules_in_effect: withRules
        ? [{ path: 'C:/repo/AGENTS.md', scope: 'workspace', active: true }]
        : [],
      chat: {
        sessions: [{ session_id: SESSION_ID, title: 'H2 Composer', active: true, message_ids: [] }],
        messages: [],
        active_session_id: SESSION_ID,
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
    }),
  );
}

describe('AgentComposer two-sided toolbar layout (Pass H2)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('places Attach, Model, Effort, and Rules in toolbar-left and shifts Permissions immediately left of Send in toolbar-right', () => {
    hydrateComposerState(false);
    const { container } = render(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode="ask_before_changes"
        reasoningEffort="medium"
        promptHistory={[]}
      />,
    );

    const toolbarLeft = container.querySelector('.toolbar-left') as HTMLElement;
    const toolbarRight = container.querySelector('.toolbar-right') as HTMLElement;
    expect(toolbarLeft).toBeTruthy();
    expect(toolbarRight).toBeTruthy();

    expect(within(toolbarLeft).getByRole('button', { name: 'Attach workspace files' })).toBeTruthy();
    expect(within(toolbarLeft).getByTitle('Active Model: click to switch or search')).toBeTruthy();
    expect(within(toolbarLeft).getByTitle('Reasoning effort')).toBeTruthy();

    // Rules collapses to icon-only when zero rules exist
    const rulesBtn = within(toolbarLeft).getByRole('button', { name: 'Rules in effect (0)' });
    expect(rulesBtn.className).toContain('is-icon-only');
    expect(rulesBtn.textContent?.trim()).toBe('');

    // Context window indicator sits inline inside toolbar-right on fresh sessions too
    const ctxTrigger = within(toolbarRight).getByTestId('context-window-trigger');
    expect(ctxTrigger.textContent).toContain('0%');

    // Permissions is in toolbar-right immediately left of Send
    const modeBtn = within(toolbarRight).getByTitle('Toggle permission policy (Shift+Tab to cycle)');
    const sendBtn = within(toolbarRight).getByRole('button', { name: 'Send' });
    expect(modeBtn.nextElementSibling).toBe(sendBtn);
    expect(within(toolbarLeft).queryByTitle('Toggle permission policy (Shift+Tab to cycle)')).toBeNull();
  });

  it('keeps Permissions next to Send in compact narrow dock mode without wrapping onto a separate policy row', () => {
    hydrateComposerState(true);
    const { container } = render(
      <AgentComposer
        compact
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode="auto_edit"
        reasoningEffort="medium"
        promptHistory={[]}
      />,
    );

    expect(container.querySelector('.agent-composer')?.getAttribute('data-narrow-dock')).toBe('true');
    expect(container.querySelector('.toolbar-row-policy')).toBeNull();

    const toolbarRight = container.querySelector('.toolbar-right') as HTMLElement;
    const modeBtn = within(toolbarRight).getByTitle('Toggle permission policy (Shift+Tab to cycle)');
    const sendBtn = within(toolbarRight).getByRole('button', { name: 'Send' });
    expect(modeBtn.nextElementSibling).toBe(sendBtn);
    expect(screen.getByRole('button', { name: 'Rules in effect (1)' }).className).toContain('is-icon-only');
  });
});
