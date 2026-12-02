import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { invoke } from '@tauri-apps/api/core';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  onBridgeCommandError,
  probeModelToolSupport,
  type ProtocolErrorDto,
} from '../../bridge/bridge';
import { makeBootstrap } from '../../testing/fixtures';
import { toastStore } from '../toasts/toast-store';
import { HarnessModelManager } from '../auth/HarnessModelManager';
import { agentStore } from './agent-store';
import { AgentConversationSurface } from './components/AgentConversationSurface';
import { AgentExecutionFeed } from './components/AgentExecutionFeed';
import { MarkdownMessage } from './components/MarkdownMessage';
import { ModelPickerPopover } from './components/ModelPickerPopover';
import { ReasoningAccordion } from './components/ReasoningAccordion';
import { ToolCard } from './components/ToolCard';
import type { AgentToolCall, ChatMessage } from './types';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

const WORKSPACE = {
  id: 'ws-p2',
  core_instance_id: 'core-p2',
  root: 'C:/repo',
  display_name: 'repo',
};

const MODELS = [
  {
    id: 'minimaxai/minimax-m3.1-flash',
    display_name: 'minimaxai/minimax-m3.1-flash',
    available: true,
    tool_capability: 'supported' as const,
  },
  {
    id: 'openai/gpt-5',
    display_name: 'openai/gpt-5',
    available: true,
    tool_capability: 'supported' as const,
  },
  {
    id: 'google/gemma-3-4b-it',
    display_name: 'google/gemma-3-4b-it',
    available: true,
    tool_capability: 'unknown' as const,
    tool_support_status: 'unverified' as const,
  },
];

beforeEach(() => {
  agentStore.reset();
  toastStore.clearAll();
  localStorage.clear();
  vi.mocked(invoke).mockReset();
});

afterEach(() => {
  vi.restoreAllMocks();
});

describe('P2 error lifecycle, auth CTA gating, model attribution & rehydration', () => {
  it('suppresses auth CTA on HTTP 400 / normal prose and shows it strictly on auth errors', () => {
    const http400Error: ProtocolErrorDto = {
      code: 'invalid_request',
      message: 'HTTP 400 Bad Request: invalid parameter (mentioning api key shape)',
      retryable: false,
      is_auth_error: false,
      http_status: 400,
    };

    const messages: ChatMessage[] = [
      {
        id: 'msg-user-1',
        role: 'user',
        content: 'Run check',
        status: 'complete',
        timestamp: 1000,
      },
      {
        id: 'msg-err-400',
        role: 'assistant',
        content: http400Error.message,
        status: 'error',
        timestamp: 1001,
        turnId: 'turn-400',
        error: http400Error,
      },
      {
        id: 'msg-prose-ok',
        role: 'assistant',
        content: 'Read the docs for configuring your API key in `.env`.',
        status: 'complete',
        timestamp: 1002,
        turnId: 'turn-ok',
        modelId: 'openai/gpt-5',
      },
    ];

    render(
      <AgentExecutionFeed
        messages={messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
      />,
    );

    expect(screen.getByText(/HTTP 400 Bad Request/)).not.toBeNull();
    expect(screen.getByText('gpt-5')).not.toBeNull();
    expect(screen.queryByRole('button', { name: /Configure API Key & Provider/ })).toBeNull();

    const authError: ProtocolErrorDto = {
      code: 'unauthorized',
      message: 'Authentication failed (HTTP 401)',
      retryable: false,
      is_auth_error: true,
      http_status: 401,
    };
    render(
      <AgentExecutionFeed
        messages={[
          {
            id: 'msg-err-401',
            role: 'assistant',
            content: authError.message,
            status: 'error',
            timestamp: 2000,
            turnId: 'turn-401',
            error: authError,
          },
        ]}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
      />,
    );
    expect(screen.getByRole('button', { name: /Configure API Key & Provider/ })).not.toBeNull();
  });

  it('clears lastError when starting a new turn with another model, anchors historical errors, and handles rehydration cleanly', () => {
    let capturedRequestId = '';
    vi.mocked(invoke).mockImplementation(async (_cmd, args) => {
      const envelope = (args as { envelope?: { request_id?: string } } | undefined)?.envelope;
      if (envelope?.request_id) {
        capturedRequestId = envelope.request_id;
      }
      return { accepted: true };
    });

    const http400: ProtocolErrorDto = {
      code: 'invalid_request',
      message: 'Model A rejected unsupported reasoning parameter',
      retryable: false,
      is_auth_error: false,
      http_status: 400,
    };

    agentStore.hydrate(
      makeBootstrap({
        workspace: WORKSPACE,
        connection: 'connected',
        models: MODELS,
        active_model_id: 'minimaxai/minimax-m3.1-flash',
        chat: {
          sessions: [
            {
              session_id: 'sess-1',
              title: 'Recovery check',
              active: false,
              message_ids: ['u1', 'a1'],
              last_error: http400,
            },
          ],
          messages: [
            { message_id: 'u1', session_id: 'sess-1', role: 'user', text: 'Try Model A' },
            {
              message_id: 'a1',
              session_id: 'sess-1',
              role: 'assistant',
              text: http400.message,
              model_id: 'minimaxai/minimax-m3.1-flash',
            },
          ],
          active_session_id: 'sess-1',
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      }),
    );

    expect(agentStore.getSnapshot().messages[1]?.modelId).toBe('minimaxai/minimax-m3.1-flash');

    // Simulate live failed Turn 1 event anchoring error to u1/a1
    act(() => {
      agentStore.handleChatFailed({
        session_id: 'sess-1',
        turn_id: 'turn-1',
        error: http400,
      });
    });
    expect(agentStore.getSnapshot().lastError).toEqual(http400);
    expect(agentStore.getSnapshot().messages[1]?.status).toBe('error');
    expect(agentStore.getSnapshot().messages[1]?.turnId).toBe('turn-1');

    // Switch to Model B and start Turn 2 — stale lastError clears immediately on start
    agentStore.setSelectedModel('openai/gpt-5');
    act(() => {
      agentStore.sendUserMessage('Retry with Model B');
    });
    expect(agentStore.getSnapshot().lastError).toBeNull();
    expect(agentStore.getSnapshot().sessions[0]?.lastError ?? null).toBeNull();

    // Complete Turn 2 cleanly with Model B attribution
    act(() => {
      agentStore.handleChatDelta({
        request_id: capturedRequestId,
        session_id: 'sess-1',
        text: 'Model B succeeded cleanly.',
      });
      agentStore.handleAgentTurnDone({
        request_id: capturedRequestId,
        session_id: 'sess-1',
        turn_id: 'turn-2',
        model_id: 'openai/gpt-5',
        completed: true,
        end_message: '',
        error: null,
        num_tools: 0,
        approved: 0,
        denied: 0,
        total_tokens: 42,
        cost_usd: 0.001,
      });
    });
    expect(agentStore.getSnapshot().lastError).toBeNull();

    // Also verify hydrateAgents respects clean completion over stale AgentSessionLiveDto.last_error
    act(() => {
      agentStore.hydrateAgents({
        protocol_version: 1,
        core_instance_id: WORKSPACE.core_instance_id,
        workspace_id: WORKSPACE.id,
        snapshot_sequence: 1,
        selected_session_id: 'sess-1',
        sessions: [
          {
            session_id: 'sess-1',
            title: 'Recovery check',
            created_at: 1000,
            updated_at: 2000,
            model_id: 'openai/gpt-5',
            mode: 'ask_before_changes',
            durable: true,
            active_request_id: null,
            active_turn_id: null,
            state: null,
            messages: [
              { message_id: 'u1', session_id: 'sess-1', role: 'user', text: 'Try Model A' },
              {
                message_id: 'a1',
                session_id: 'sess-1',
                role: 'assistant',
                text: http400.message,
                model_id: 'minimaxai/minimax-m3.1-flash',
              },
              { message_id: 'u2', session_id: 'sess-1', role: 'user', text: 'Retry with Model B' },
              {
                message_id: 'a2',
                session_id: 'sess-1',
                role: 'assistant',
                text: 'Model B succeeded cleanly.',
                model_id: 'openai/gpt-5',
              },
            ],
            timeline: [],
            approvals: [],
            plan_phase: 'executing',
            plan: null,
            todos: [],
            queue: [],
            subagents: [],
            last_error: http400,
          },
        ],
      });
    });
    expect(agentStore.getSnapshot().lastError).toBeNull();

    // Rehydrate across window/session switch — stale error must NOT reappear below Model B reply
    agentStore.hydrate(
      makeBootstrap({
        workspace: WORKSPACE,
        connection: 'connected',
        models: MODELS,
        active_model_id: 'openai/gpt-5',
        snapshot_sequence: 2,
        chat: {
          sessions: [
            {
              session_id: 'sess-1',
              title: 'Recovery check',
              active: false,
              message_ids: ['u1', 'a1', 'u2', 'a2'],
              last_error: http400,
            },
          ],
          messages: [
            { message_id: 'u1', session_id: 'sess-1', role: 'user', text: 'Try Model A' },
            {
              message_id: 'a1',
              session_id: 'sess-1',
              role: 'assistant',
              text: http400.message,
              model_id: 'minimaxai/minimax-m3.1-flash',
            },
            { message_id: 'u2', session_id: 'sess-1', role: 'user', text: 'Retry with Model B' },
            {
              message_id: 'a2',
              session_id: 'sess-1',
              role: 'assistant',
              text: 'Model B succeeded cleanly.',
              model_id: 'openai/gpt-5',
            },
          ],
          active_session_id: 'sess-1',
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      }),
    );

    const hydrated = agentStore.getSnapshot();
    expect(hydrated.lastError).toBeNull();
    expect(hydrated.messages).toHaveLength(4);
    expect(hydrated.messages[1]?.status).toBe('error');
    expect(hydrated.messages[1]?.modelId).toBe('minimaxai/minimax-m3.1-flash');
    expect(hydrated.messages[3]?.status).toBe('complete');
    expect(hydrated.messages[3]?.modelId).toBe('openai/gpt-5');

    const { container } = render(
      <AgentExecutionFeed
        messages={hydrated.messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={hydrated.metrics}
      />,
    );
    const rows = Array.from(container.querySelectorAll('.feed-message-row'));
    expect(rows).toHaveLength(4);
    expect(rows[1]?.textContent).toContain(http400.message);
    expect(rows[3]?.textContent).toContain('Model B succeeded cleanly.');
    expect(screen.queryByTestId('session-last-error-banner')).toBeNull();
  });

  it('dismisses unresolved session lastError on user action', () => {
    const netError: ProtocolErrorDto = {
      code: 'network_error',
      message: 'Upstream timed out before reply started',
      retryable: true,
      is_auth_error: false,
      http_status: 504,
    };

    agentStore.hydrate(
      makeBootstrap({
        workspace: WORKSPACE,
        connection: 'connected',
        models: MODELS,
        active_model_id: 'openai/gpt-5',
        chat: {
          sessions: [{ session_id: 's-err', title: 'Timeout thread', active: false, message_ids: ['u1'], last_error: netError }],
          messages: [{ message_id: 'u1', session_id: 's-err', role: 'user', text: 'Ping' }],
          active_session_id: 's-err',
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      }),
    );

    render(
      <AgentExecutionFeed
        messages={agentStore.getSnapshot().messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
      />,
    );

    const banner = screen.getByTestId('session-last-error-banner');
    expect(banner.textContent).toContain('Upstream timed out before reply started');
    expect(within(banner).queryByRole('button', { name: /Configure API Key & Provider/ })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Dismiss error' }));
    expect(agentStore.getSnapshot().lastError).toBeNull();
    expect(screen.queryByTestId('session-last-error-banner')).toBeNull();
  });
});

describe('P2 smart auto-follow & floating scroll-to-bottom button', () => {
  const baseMessage: ChatMessage = {
    id: 'm1',
    role: 'assistant',
    content: 'Long transcript output',
    status: 'complete',
    timestamp: 1000,
  };

  it('stays hidden when unscrollable or at bottom, appears when scrolled up (with streaming New output cue), and smoothly resumes on click', () => {
    const view = render(
      <AgentExecutionFeed
        messages={[baseMessage]}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="p2-scroll"
      />,
    );

    const list = view.container.querySelector('.feed-messages-list') as HTMLDivElement;
    // Not scrollable -> hidden
    Object.defineProperties(list, {
      scrollHeight: { configurable: true, value: 300 },
      clientHeight: { configurable: true, value: 300 },
    });
    list.scrollTop = 0;
    fireEvent.scroll(list);
    expect(screen.queryByTestId('scroll-to-bottom-btn')).toBeNull();

    // Make scrollable & at bottom -> hidden
    Object.defineProperties(list, {
      scrollHeight: { configurable: true, value: 1200 },
      clientHeight: { configurable: true, value: 300 },
    });
    list.scrollTop = 880;
    fireEvent.scroll(list);
    expect(screen.queryByTestId('scroll-to-bottom-btn')).toBeNull();

    // User scrolls up > 48px while idle -> idle scroll-to-bottom keycap visible
    list.scrollTop = 500;
    fireEvent.scroll(list);
    const idleBtn = screen.getByTestId('scroll-to-bottom-btn');
    expect(idleBtn.getAttribute('aria-label')).toBe('Scroll to bottom');
    expect(idleBtn.textContent).not.toContain('New output');

    // Stream starts + chunks arrive while paused -> New output indicator + auto-follow paused
    view.rerender(
      <AgentExecutionFeed
        messages={[{ ...baseMessage, status: 'streaming', content: 'Long transcript output + chunk 1' }]}
        inFlight={true}
        thinkingState="working"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="p2-scroll"
      />,
    );
    expect(list.scrollTop).toBe(500);
    const streamingBtn = screen.getByTestId('scroll-to-bottom-btn');
    expect(streamingBtn.textContent).toContain('New output');

    const scrollToSpy = vi.fn((opts: ScrollToOptions) => {
      if (typeof opts.top === 'number') list.scrollTop = opts.top;
    });
    list.scrollTo = scrollToSpy as unknown as typeof list.scrollTo;

    fireEvent.click(streamingBtn);
    expect(scrollToSpy).toHaveBeenCalledWith({ top: 1200, behavior: 'smooth' });
    expect(screen.queryByTestId('scroll-to-bottom-btn')).toBeNull();

    // Following re-engaged on subsequent output
    view.rerender(
      <AgentExecutionFeed
        messages={[{ ...baseMessage, status: 'streaming', content: 'Long transcript output + chunk 2' }]}
        inFlight={true}
        thinkingState="working"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="p2-scroll"
      />,
    );
    expect(list.scrollTop).toBe(1200);

    // Wheel-up immediately pauses auto-follow even before large scroll delta accumulates
    fireEvent.wheel(list, { deltaY: -40 });
    expect(screen.getByTestId('scroll-to-bottom-btn').textContent).toContain('New output');
  });

  it('works in both dock (sidebar) and dedicated agents surface presentations', () => {
    for (const presentation of ['sidebar', 'agents'] as const) {
      const snap = makeBootstrap({
        workspace: WORKSPACE,
        connection: 'connected',
        models: MODELS,
        active_model_id: 'openai/gpt-5',
        chat: {
          sessions: [{ session_id: `sess-${presentation}`, title: 'Scroll surface', active: true, message_ids: ['u1', 'a1'] }],
          messages: [
            { message_id: 'u1', session_id: `sess-${presentation}`, role: 'user', text: 'Hello' },
            { message_id: 'a1', session_id: `sess-${presentation}`, role: 'assistant', text: 'World' },
          ],
          active_session_id: `sess-${presentation}`,
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      });
      agentStore.hydrate(snap);
      const view = render(<AgentConversationSurface bootstrap={snap} presentation={presentation} />);
      const list = view.container.querySelector('.feed-messages-list') as HTMLDivElement;
      Object.defineProperties(list, {
        scrollHeight: { configurable: true, value: 900 },
        clientHeight: { configurable: true, value: 300 },
      });
      list.scrollTop = 100;
      fireEvent.scroll(list);
      expect(within(view.container).getByTestId('scroll-to-bottom-btn')).not.toBeNull();
      view.unmount();
    }
  });
});

describe('P2 quiet thought/tool rows vs Stage 3/4 safety cards', () => {
  it('renders collapsed ReasoningAccordion as inline disclosure and tones down routine & non-fatal failed tools while keeping safety cards prominent', () => {
    const readTool: AgentToolCall = {
      id: 't-read',
      toolName: 'read_file',
      argsSummary: 'src/App.tsx',
      status: 'completed',
      durationMs: 12,
      exitCode: 0,
      startedAt: 1,
    };
    const failedFetchTool: AgentToolCall = {
      id: 't-fail',
      toolName: 'web_fetch',
      argsSummary: 'https://example.com/missing',
      argsRaw: { url: 'https://example.com/missing' },
      status: 'error',
      durationMs: 508,
      exitCode: 1,
      resultSummary: 'Command failed with exit 1',
      startedAt: 2,
    };
    const searchTool: AgentToolCall = {
      id: 't-search',
      toolName: 'web_search',
      argsSummary: 'skarn desktop',
      argsRaw: { query: 'skarn desktop' },
      status: 'completed',
      durationMs: 120,
      startedAt: 2.5,
    };
    const approvalBashTool: AgentToolCall = {
      id: 't-approval',
      toolName: 'bash',
      argsSummary: 'rm -rf dist',
      status: 'needs_approval',
      approvalId: 'apr-1',
      risk: 'high',
      startedAt: 3,
    };
    const blockedBashTool: AgentToolCall = {
      id: 't-blocked',
      toolName: 'bash',
      argsSummary: 'curl evil.test',
      status: 'error',
      policyBlocked: true,
      resultSummary: 'Blocked by policy',
      startedAt: 4,
    };

    const view = render(
      <div>
        <ReasoningAccordion
          thought={'Step 1: inspect files\nStep 2: verify diff'}
          durationSeconds={11.8}
          defaultExpanded={false}
        />
        <ToolCard tool={readTool} />
        <ToolCard tool={searchTool} />
        <ToolCard tool={failedFetchTool} />
        <ToolCard tool={approvalBashTool} />
        <ToolCard tool={blockedBashTool} />
      </div>,
    );

    const reasoning = screen.getByTestId('reasoning-accordion');
    expect(reasoning.className).toContain('is-collapsed');
    expect(reasoning.textContent).toContain('Thought for 11.8s');
    expect(reasoning.textContent).toContain('2 steps');

    const readCard = screen.getByTestId('tool-card-read_file');
    expect(readCard.className).toContain('is-quiet-inline');
    expect(readCard.className).not.toContain('is-safety-pinned');

    const searchCard = screen.getByTestId('tool-card-web_search');
    expect(searchCard.className).toContain('is-quiet-inline');

    const failedFetch = screen.getByTestId('tool-card-web_fetch');
    expect(failedFetch.className).toContain('is-quiet-inline');
    expect(failedFetch.textContent).toContain('failed · 508ms');
    fireEvent.click(within(failedFetch).getByRole('button', { name: 'Toggle web_fetch tool details' }));
    expect(failedFetch.className).toContain('is-expanded');
    expect(failedFetch.textContent).toContain('Command failed with exit 1');

    const [approvalBash, blockedBash] = screen.getAllByTestId('tool-card-bash') as HTMLElement[];

    // Stage 3/4 safety cards MUST remain full machined cards (never quiet/collapsed)
    expect(approvalBash.className).toContain('is-safety-pinned');
    expect(approvalBash.className).not.toContain('is-quiet-inline');
    expect(within(approvalBash).getByTestId('approval-risk-ceiling')).not.toBeNull();

    expect(blockedBash.className).toContain('is-safety-pinned');
    expect(blockedBash.className).not.toContain('is-quiet-inline');
    expect(within(blockedBash).getByTestId('tool-blocked-badge')).not.toBeNull();

    expect(view.container).toBeTruthy();
  });
});

describe('P2 code/prompt blocks, WebView2 copy fallback & markdown headings/italics', () => {
  it('parses 4-backtick outer fence containing 3-backtick code, handles title/wrap/copy fallback, and renders headings & italics safely', async () => {
    const markdown = [
      '# Main Heading',
      '## Grand Finals',
      '### Subsection *Note*',
      '',
      'Use *italic* text and *Sources: https://example.com* while keeping `*literal*` inside inline code.',
      '',
      '````markdown title="System Prompt"',
      'Wrap instructions:',
      '```ts',
      'const inner = "*preserved*";',
      '```',
      '````',
    ].join('\n');

    const { container } = render(<MarkdownMessage content={markdown} />);

    expect(container.querySelector('h1.message-heading-1')?.textContent).toBe('Main Heading');
    expect(container.querySelector('h2.message-heading-2')?.textContent).toBe('Grand Finals');
    expect(container.querySelector('h3.message-heading-3')?.textContent).toBe('Subsection Note');
    const ems = Array.from(container.querySelectorAll('em.message-italic')).map((el) => el.textContent);
    expect(ems).toEqual(['Note', 'italic', 'Sources: https://example.com']);
    expect(container.querySelector('code.inline-code-pill')?.textContent).toBe('*literal*');

    // Single CodeBlock parsed from 4-backtick outer fence (not split on inner 3-backtick fence)
    const blocks = container.querySelectorAll('.skarn-code-block-root');
    expect(blocks).toHaveLength(1);
    expect(blocks[0]?.textContent).toContain('System Prompt');
    expect(blocks[0]?.textContent).toContain('```ts');
    expect(blocks[0]?.textContent).toContain('const inner = "*preserved*";');

    // Wrap toggle
    const wrapBtn = screen.getByRole('button', { name: 'Wrap' });
    expect(wrapBtn.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(wrapBtn);
    expect(blocks[0]?.className).toContain('is-wrapped');
    expect(screen.getByRole('button', { name: 'No wrap' }).getAttribute('aria-pressed')).toBe('true');

    // WebView2 execCommand fallback when navigator.clipboard.writeText rejects
    Object.defineProperty(navigator, 'clipboard', {
      configurable: true,
      value: {
        writeText: vi.fn().mockRejectedValue(new Error('Clipboard blocked in WebView2')),
      },
    });
    const execMock = vi.fn().mockReturnValue(true);
    Object.defineProperty(document, 'execCommand', {
      configurable: true,
      value: execMock,
    });

    fireEvent.click(screen.getByRole('button', { name: 'Copy' }));
    await waitFor(() => {
      expect(execMock).toHaveBeenCalledWith('copy');
      expect(screen.getByRole('button', { name: 'Copied' })).not.toBeNull();
    });
  });
});

describe('P2 decluttered dock header/composer & single inline probe status', () => {
  it('renders single-row dock header without duplicated Editor/Split/Stop/zero-badges and declutters narrow composer', () => {
    const snap = makeBootstrap({
      workspace: WORKSPACE,
      connection: 'connected',
      models: MODELS,
      active_model_id: 'minimaxai/minimax-m3.1-flash',
      chat: {
        sessions: [
          { session_id: 'sess-dock', title: 'Refactored auth token flow', active: true, message_ids: [] },
        ],
        messages: [],
        active_session_id: 'sess-dock',
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
    });
    agentStore.hydrate(snap);

    const { container } = render(<AgentConversationSurface bootstrap={snap} presentation="sidebar" />);

    expect(screen.queryByRole('button', { name: 'Editor only' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Split view' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Stop agent run' })).toBeNull();
    expect(screen.queryByRole('tablist')).toBeNull();

    const header = container.querySelector('.agent-workbench-header') as HTMLElement;
    expect(within(header).getByRole('button', { name: 'Thread history' })).not.toBeNull();
    expect(within(header).getByRole('button', { name: 'New thread' })).not.toBeNull();
    expect(within(header).getByRole('button', { name: 'Open Agents window' })).not.toBeNull();
    expect(within(header).getByRole('button', { name: 'Plan' }).textContent).toBe('Plan');
    expect(within(header).getByRole('button', { name: 'Trace' }).textContent).toBe('Trace');

    const composer = container.querySelector('.agent-composer') as HTMLElement;
    expect(composer.className).toContain('composer-console');
    // Narrow dock hides Shift+Tab inside mode trigger, shortens model slug, collapses empty Rules
    const modePill = composer.querySelector('.mode-pill') as HTMLElement;
    expect(modePill.querySelector('.composer-kbd-hint')).toBeNull();
    expect(within(composer).getByTitle('Active Model: click to switch or search').textContent).toBe('minimax-m3.1-flash');
    expect(within(composer).getByRole('button', { name: 'Rules in effect (0)' }).textContent).toBe('');
  });

  it('surfaces probe failure in a single inline status without firing global toast errors', async () => {
    const commandErrors: string[] = [];
    const unsub = onBridgeCommandError((err) => commandErrors.push(err.message));

    vi.mocked(invoke).mockRejectedValue({
      code: 'http_error',
      message: 'HTTP 404 Not Found: endpoint lacks tool schema',
      retryable: false,
    });

    const ctx = { workspace_id: 'ws-p2', core_instance_id: 'core-p2', session_id: null };

    // Calling bridge probeModelToolSupport directly never triggers onBridgeCommandError / global red toast
    await expect(
      probeModelToolSupport('nvidia', 'google/gemma-3-4b-it', ctx),
    ).rejects.toMatchObject({ code: 'http_error' });
    expect(commandErrors).toHaveLength(0);
    expect(toastStore.getSnapshot().toasts).toHaveLength(0);

    // Popover shows ONE concise inline status line
    const popoverView = render(
      <ModelPickerPopover
        models={MODELS}
        selectedModelId="minimaxai/minimax-m3.1-flash"
        activeProviderId="nvidia"
        envelopeContext={ctx}
        onSelectModel={vi.fn()}
        onClose={vi.fn()}
      />,
    );
    fireEvent.click(
      within(popoverView.container as HTMLElement).getByRole('button', {
        name: 'Probe tool support for google/gemma-3-4b-it',
      }),
    );
    await waitFor(() => {
      expect(within(popoverView.container as HTMLElement).getByRole('status').textContent).toContain('HTTP 404 Not Found');
    });
    expect(toastStore.getSnapshot().toasts).toHaveLength(0);

    // HarnessModelManager renders probe error inline in the row rather than pushing global toasts
    const managerBootstrap = makeBootstrap({
      workspace: WORKSPACE,
      connection: 'connected',
      models: MODELS,
      discovered_models: MODELS,
      active_provider_id: 'nvidia',
      active_model_id: 'minimaxai/minimax-m3.1-flash',
    });
    const managerView = render(
      <HarnessModelManager
        bootstrap={managerBootstrap}
        providerId="nvidia"
        envelopeContext={ctx}
      />,
    );
    fireEvent.click(
      within(managerView.container as HTMLElement).getByRole('button', {
        name: 'Test Tools for google/gemma-3-4b-it',
      }),
    );
    await waitFor(() => {
      expect(
        within(managerView.container as HTMLElement).getByTestId('harness-row-probe-status').textContent,
      ).toContain('HTTP 404 Not Found');
    });
    expect(commandErrors).toHaveLength(0);
    expect(toastStore.getSnapshot().toasts).toHaveLength(0);

    unsub();
  });
});

describe('Chat Attachment Viewer/Lightbox & Editorial Markdown Upgrades', () => {
  it('renders attached images inside user bubble optimistically and after hydration, opens ImageLightboxModal, and closes on Esc', async () => {
    const sampleImg = {
      id: 'img-hydrated-1',
      name: 'stacktrace.png',
      mime_type: 'image/png',
      width: 1280,
      height: 720,
      size_bytes: 8,
      preview_data_url: 'data:image/png;base64,iVBORw0KGgo=',
    };

    const snap = makeBootstrap({
      workspace: WORKSPACE,
      connection: 'connected',
      models: MODELS,
      active_model_id: 'minimaxai/minimax-m3.1-flash',
      chat: {
        sessions: [
          { session_id: 'sess-img', title: 'Inspect screenshot', active: true, message_ids: ['m-user'] },
        ],
        messages: [
          {
            message_id: 'm-user',
            session_id: 'sess-img',
            role: 'user',
            text: 'Check this screenshot',
            images: [sampleImg],
          },
        ],
        active_session_id: 'sess-img',
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
    });
    agentStore.hydrate(snap);

    const view = render(
      <AgentExecutionFeed
        messages={agentStore.getSnapshot().messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={{
          totalTokens: 0,
          costUsd: 0,
          activeToolsCount: 0,
          approvedCount: 0,
          deniedCount: 0,
          latencyMs: 0,
        }}
      />,
    );

    const thumbBtn = within(view.container as HTMLElement).getByRole('button', {
      name: 'View attached image stacktrace.png',
    });
    expect(thumbBtn).not.toBeNull();
    const imgEl = within(thumbBtn).getByRole('img', { name: 'stacktrace.png' }) as HTMLImageElement;
    expect(imgEl.src).toBe(sampleImg.preview_data_url);

    // Click opens ImageLightboxModal with metadata & zoom controls
    fireEvent.click(thumbBtn);
    const modal = screen.getByTestId('image-lightbox-modal');
    expect(modal.textContent).toContain('stacktrace.png');
    expect(modal.textContent).toContain('1280×720 · image/png');
    expect(modal.textContent).toContain('100%');

    fireEvent.click(within(modal).getByRole('button', { name: 'Zoom In' }));
    expect(modal.textContent).toContain('125%');

    fireEvent.click(within(modal).getByRole('button', { name: 'Reset (100%)' }));
    expect(modal.textContent).toContain('100%');

    // Esc closes modal
    fireEvent.keyDown(window, { key: 'Escape' });
    await waitFor(() => {
      expect(screen.queryByTestId('image-lightbox-modal')).toBeNull();
    });

    // Also verify optimistic send attaches images onto user ChatMessage in store
    vi.mocked(invoke).mockResolvedValue(undefined);
    const sent = agentStore.sendUserMessage('Optimistic image', false, undefined, [
      {
        kind: 'image',
        mime_type: 'image/png',
        data_base64: 'iVBORw0KGgo=',
        name: 'optimistic.png',
        width: 64,
        height: 64,
      },
    ]);
    expect(sent).toBe(true);
    const latestUser = agentStore
      .getSnapshot()
      .messages.filter((m) => m.role === 'user')
      .pop();
    expect(latestUser?.images).toHaveLength(1);
    expect(latestUser?.images?.[0]?.name).toBe('optimistic.png');
    expect(latestUser?.images?.[0]?.preview_data_url).toBe('data:image/png;base64,iVBORw0KGgo=');
  });

  it('renders semantic lists, blockquotes, tables, and hr in MarkdownMessage without breaking fenced code blocks', () => {
    const markdown = [
      '## Findings',
      '',
      '- First **bullet** with `code`',
      '- Second bullet',
      '  - Nested child bullet',
      '',
      '1. Step one',
      '2. Step two',
      '',
      '> Callout line one',
      '> Callout line two',
      '',
      '| Option | Latency | Notes |',
      '| :--- | ---: | :--- |',
      '| Fast | 12ms | Recommended |',
      '| Deep | 48ms | Thorough |',
      '',
      '---',
      '',
      '```rust',
      'fn check() {}',
      '```',
    ].join('\n');

    const { container } = render(<MarkdownMessage content={markdown} />);

    const lists = container.querySelectorAll('ul.message-list-unordered');
    expect(lists.length).toBe(2); // outer + nested
    const ol = container.querySelector('ol.message-list-ordered');
    expect(ol).not.toBeNull();
    expect(ol?.querySelectorAll(':scope > li')).toHaveLength(2);

    const quote = container.querySelector('blockquote.message-blockquote');
    expect(quote).not.toBeNull();
    expect(quote?.textContent).toContain('Callout line one');

    const table = container.querySelector('table.message-table');
    expect(table).not.toBeNull();
    expect(table?.className).toContain('tabular-nums');
    expect(table?.querySelectorAll('thead th')).toHaveLength(3);
    expect(table?.querySelectorAll('tbody tr')).toHaveLength(2);
    expect(table?.querySelector('tbody td')?.textContent).toBe('Fast');

    expect(container.querySelector('hr.message-hr')).not.toBeNull();

    const codeBlocks = container.querySelectorAll('.skarn-code-block-root');
    expect(codeBlocks).toHaveLength(1);
    expect(codeBlocks[0]?.textContent).toContain('fn check() {}');
  });
});
