import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import { clearAgentDraft } from '../draft-store';
import { AgentComposer } from './AgentComposer';
import { AgentExecutionFeed } from './AgentExecutionFeed';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-handoff-h2';
const SESSION_ID = 'sess-handoff-h2';

function setupSessionWithTurns(longTranscript = false) {
  const longText = longTranscript ? 'token '.repeat(2500) : 'Short question about build';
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
          context_window: 128000,
        },
        {
          id: 'anthropic/claude-opus-4-6',
          display_name: 'Claude Opus 4.6',
          available: true,
          tool_capability: 'supported',
          context_window: 200000,
        },
        {
          id: 'local/small-window',
          display_name: 'Small Window',
          available: true,
          tool_capability: 'supported',
          context_window: 2000,
        },
      ],
      active_model_id: 'openai/gpt-5.2',
      chat: {
        sessions: [{ session_id: SESSION_ID, title: 'Handoff thread', active: true, message_ids: [] }],
        messages: [
          {
            message_id: 'msg-1',
            session_id: SESSION_ID,
            role: 'user',
            text: longText,
            model_id: 'openai/gpt-5.2',
          },
          {
            message_id: 'msg-2',
            session_id: SESSION_ID,
            role: 'assistant',
            text: longTranscript ? 'answer '.repeat(2500) : 'Build uses Vite.',
            model_id: 'openai/gpt-5.2',
          },
        ],
        active_session_id: SESSION_ID,
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
    }),
  );
}

describe('Mid-Session Model Context Handoff UI (Pass H2)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('defaults to carrying context on mid-session model switch and renders chronological hairline divider without resetting upward scroll', async () => {
    setupSessionWithTurns(false);
    const { container } = render(
      <>
        <AgentExecutionFeed
          messages={agentStore.getSnapshot().messages}
          inFlight={false}
          thinkingState="breathing"
          metrics={agentStore.getSnapshot().metrics}
          scrollKey={SESSION_ID}
        />
        <AgentComposer
          inFlight={false}
          streamingActivityLevel={0}
          permissionMode="ask_before_changes"
          reasoningEffort="standard"
          promptHistory={[]}
        />
      </>,
    );

    // Reader scrolls up into history before switching model
    const list = container.querySelector('.feed-messages-list') as HTMLDivElement;
    Object.defineProperty(list, 'scrollHeight', { value: 1200, configurable: true });
    Object.defineProperty(list, 'clientHeight', { value: 400, configurable: true });
    list.scrollTop = 120;
    fireEvent.scroll(list);

    fireEvent.click(screen.getByTitle('Active Model: click to switch or search'));
    fireEvent.click(screen.getByRole('menuitem', { name: /Claude Opus 4\.6/i }));

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_ID,
          payload: {
            type: 'handoff_session_model',
            payload: {
              session_id: SESSION_ID,
              target_model_id: 'anthropic/claude-opus-4-6',
              compact: false,
            },
          },
        }),
      });
    });

    const divider = await screen.findByTestId('model-handoff-divider');
    expect(divider.textContent).toContain('Switched to claude-opus-4-6 · Context carried');
    // Reader scroll position remains preserved (never yanked down)
    expect(list.scrollTop).toBe(120);
  });

  it('prompts inline confirmation when target model context window is smaller than session tokens and expands compacted summary preview', async () => {
    setupSessionWithTurns(true);
    vi.mocked(invoke).mockImplementation(async (cmd, args: any) => {
      if (cmd === 'dispatch_command' && args?.envelope?.payload?.type === 'handoff_session_model') {
        agentStore.handleSessionModelHandedOff({
          session_id: SESSION_ID,
          handoff: {
            timestamp: 1_700_000_000_000,
            from_model_id: 'openai/gpt-5.2',
            to_model_id: 'local/small-window',
            mode: 'compacted',
            estimated_tokens: 1400,
            summary: 'Compacted summary: auth refactor completed and Vite config verified.',
          },
        });
      }
      return { acknowledged: true };
    });

    render(
      <>
        <AgentExecutionFeed
          messages={agentStore.getSnapshot().messages}
          inFlight={false}
          thinkingState="breathing"
          metrics={agentStore.getSnapshot().metrics}
          scrollKey={SESSION_ID}
        />
        <AgentComposer
          inFlight={false}
          streamingActivityLevel={0}
          permissionMode="ask_before_changes"
          reasoningEffort="standard"
          promptHistory={[]}
        />
      </>,
    );

    fireEvent.click(screen.getByTitle('Active Model: click to switch or search'));
    fireEvent.click(screen.getByRole('menuitem', { name: /Small Window/i }));

    // Does NOT dispatch immediately — shows inline confirmation strip first
    expect(invoke).not.toHaveBeenCalled();
    const alert = screen.getByRole('alert');
    expect(alert.textContent).toContain('Transcript exceeds Small Window window — Compact & hand off');

    fireEvent.click(within(alert).getByRole('button', { name: 'Compact & hand off' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_ID,
          payload: {
            type: 'handoff_session_model',
            payload: {
              session_id: SESSION_ID,
              target_model_id: 'local/small-window',
              compact: true,
            },
          },
        }),
      });
    });

    const divider = await screen.findByTestId('model-handoff-divider');
    expect(divider.textContent).toContain('Switched to small-window · Context compacted · 1k tokens');

    fireEvent.click(within(divider).getByRole('button', { name: 'Preview summary' }));
    expect(
      within(divider).getByText('Compacted summary: auth refactor completed and Vite config verified.'),
    ).toBeTruthy();
  });
});
