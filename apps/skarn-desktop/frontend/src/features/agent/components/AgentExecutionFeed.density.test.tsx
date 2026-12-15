import { act, fireEvent, render, screen, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import type { AgentToolCall, ChatMessage } from '../types';
import {
  AgentExecutionFeed,
  groupToolCallsForNormalDensity,
  isSafetyPinnedToolCall,
} from './AgentExecutionFeed';
import { AgentConversationSurface } from './AgentConversationSurface';
import { agentsWorkspaceStore } from '../../agents-workspace/agents-workspace-store';
import { useShortcuts } from '../../keymap/use-shortcuts';
import { runCommandAction } from '../../keymap/commands';

function makeTool(overrides: Partial<AgentToolCall> = {}): AgentToolCall {
  return {
    id: `tool-${Math.random().toString(36).slice(2, 8)}`,
    toolName: 'read_file',
    argsSummary: 'src/app.ts',
    argsRaw: { path: 'src/app.ts' },
    status: 'completed',
    startedAt: 1000,
    ...overrides,
  };
}

function makeMessages(): ChatMessage[] {
  return [
    {
      id: 'user-1',
      role: 'user',
      content: 'Inspect the auth module and fix token refresh.',
      status: 'complete',
      timestamp: 1000,
    },
    {
      id: 'assistant-1',
      role: 'assistant',
      content: 'Updated token refresh and verified edge cases.',
      thought: '1. Read auth.ts\n2. Patch refresh logic',
      thoughtDurationSeconds: 2.1,
      status: 'complete',
      timestamp: 2000,
      turnId: 'turn-1',
      toolCalls: [
        makeTool({ id: 'r1', toolName: 'read_file', argsSummary: 'src/auth.ts', argsRaw: { path: 'src/auth.ts' } }),
        makeTool({ id: 'r2', toolName: 'list_dir', argsSummary: 'src/', argsRaw: { path: 'src/' } }),
        makeTool({ id: 'r3', toolName: 'grep', argsSummary: 'refreshToken', argsRaw: { query: 'refreshToken' } }),
        makeTool({
          id: 'e1',
          toolName: 'edit_file',
          argsSummary: 'src/auth.ts',
          argsRaw: { path: 'src/auth.ts' },
          diff: { added: 8, removed: 2, hunks: ['@@ -1,2 +1,8 @@', '+const ok = true;'] },
          decisionTrace: {
            trace_id: 'trace-1',
            call_id: 'e1',
            session_id: 's1',
            request_id: 'req-1',
            turn_id: 'turn-1',
            action_id: 'edit_file',
            selected_tier: 'tier1_deterministic',
            candidate_tiers: ['tier1_deterministic'],
            phase: 'verified',
            risk: 'medium',
            hop_count: 0,
            fsm_path: ['snapshotted', 'policy_evaluated', 'executed', 'verified'],
            reason_code: 'auto_edit_allowed',
            privacy_blocked_cloud: false,
          },
        }),
        makeTool({
          id: 'err1',
          toolName: 'bash',
          argsSummary: 'npm test',
          argsRaw: { command: 'npm test' },
          status: 'error',
          exitCode: 1,
          resultSummary: '1 test failed',
        }),
      ],
    },
  ];
}

function makeSafetyInvariantMessages(): ChatMessage[] {
  return [
    {
      id: 'assistant-safety',
      role: 'assistant',
      content: 'Awaiting your review before proceeding.',
      status: 'complete',
      timestamp: 3000,
      toolCalls: [
        makeTool({
          id: 'routine-1',
          toolName: 'read_file',
          argsSummary: 'README.md',
          argsRaw: { path: 'README.md' },
        }),
        makeTool({
          id: 'routine-2',
          toolName: 'glob',
          argsSummary: '**/*.ts',
          argsRaw: { query: '**/*.ts' },
        }),
        makeTool({
          id: 'pending-approval',
          toolName: 'bash',
          argsSummary: 'rm -rf dist',
          argsRaw: { command: 'rm -rf dist' },
          status: 'needs_approval',
          approvalId: 'appr-1',
        }),
        makeTool({
          id: 'high-risk-ceiling',
          toolName: 'read_file',
          argsSummary: '.env.production',
          argsRaw: { path: '.env.production' },
          status: 'needs_approval',
          approvalId: 'appr-high',
          risk: 'high',
        }),
        makeTool({
          id: 'blocked-card',
          toolName: 'bash',
          argsSummary: 'curl https://evil.example',
          argsRaw: { command: 'curl https://evil.example' },
          status: 'denied',
          policyBlocked: true,
        }),
        makeTool({
          id: 'active-question',
          toolName: 'read_file',
          argsSummary: 'Select target environment',
          status: 'needs_approval',
          approvalId: 'appr-q',
          decisionPrompt: {
            kind: 'question',
            question: 'Which environment should receive the migration?',
            options: [
              { id: 'staging', label: 'Staging' },
              { id: 'prod', label: 'Production' },
            ],
            allow_free_text: false,
          },
        }),
      ],
    },
  ];
}

describe('Transcript Density & Safety Invariant', () => {
  beforeEach(() => {
    localStorage.clear();
    agentStore.reset();
    agentsWorkspaceStore.setWorkspace('density-test-ws');
    agentsWorkspaceStore.setTranscriptDensity('normal');
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('renders a single collapsed TurnWorkSummary with duration, steps, calls, and issue badge in Normal mode above full prose', () => {
    const messages = makeMessages();
    render(
      <AgentExecutionFeed
        messages={messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="normal"
      />,
    );

    // Final user-facing assistant prose stays visible verbatim
    expect(screen.getByText('Updated token refresh and verified edge cases.')).toBeTruthy();

    const trigger = screen.getByTestId('turn-work-trigger');
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(trigger.textContent).toContain('Worked for 2.1s');
    expect(trigger.textContent).toContain('2 steps');
    expect(trigger.textContent).toContain('5 calls');
    expect(screen.getByTestId('turn-work-issue-badge').textContent).toBe('1 issue');

    // Collapsed initially: reasoning & non-approval tools stay inside drawer
    expect(screen.queryByTestId('tool-card-read_file')).toBeNull();
    expect(screen.queryByTestId('tool-card-edit_file')).toBeNull();
    expect(screen.queryByTestId('tool-card-bash')).toBeNull();

    // Expanding the unified drawer reveals both reasoning and tools
    fireEvent.click(trigger);
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    expect(screen.getByTestId('reasoning-accordion')).toBeTruthy();
    expect(screen.getByTestId('tool-card-read_file')).toBeTruthy();
    expect(screen.getByTestId('tool-card-edit_file')).toBeTruthy();
    expect(screen.getByTestId('tool-card-bash')).toBeTruthy();
  });

  it('auto-collapses TurnWorkSummary when streaming finishes unless user explicitly expanded it mid-turn', () => {
    const streamingMsgs: ChatMessage[] = [
      {
        id: 'user-1',
        role: 'user',
        content: 'Search workspace',
        status: 'complete',
        timestamp: 1000,
      },
      {
        id: 'assistant-live',
        role: 'assistant',
        content: '',
        thought: '1. Searching files',
        status: 'streaming',
        timestamp: 2000,
        toolCalls: [
          makeTool({ id: 'live-1', toolName: 'web_search', status: 'running', argsSummary: 'vitest' }),
        ],
      },
    ];

    const { rerender } = render(
      <AgentExecutionFeed
        messages={streamingMsgs}
        inFlight={true}
        thinkingState="searching"
        metrics={agentStore.getSnapshot().metrics}
        density="normal"
      />,
    );

    const liveTrigger = screen.getByTestId('turn-work-trigger');
    expect(liveTrigger.textContent).toContain('Working ·');
    expect(liveTrigger.textContent).toContain('web_search ...');
    expect(liveTrigger.getAttribute('aria-expanded')).toBe('false');

    // Turn finishes without user click -> stays collapsed cleanly
    const finishedMsgs: ChatMessage[] = [
      streamingMsgs[0]!,
      {
        ...streamingMsgs[1]!,
        status: 'complete',
        content: 'Here is the answer.',
        thoughtDurationSeconds: 4.2,
        toolCalls: [
          makeTool({ id: 'live-1', toolName: 'web_search', status: 'completed', argsSummary: 'vitest' }),
        ],
      },
    ];
    rerender(
      <AgentExecutionFeed
        messages={finishedMsgs}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="normal"
      />,
    );
    expect(screen.getByTestId('turn-work-trigger').getAttribute('aria-expanded')).toBe('false');
    expect(screen.getByTestId('turn-work-trigger').textContent).toContain('Worked for');

    // Now test user clicking to expand during streaming -> stays open after completion!
    rerender(
      <AgentExecutionFeed
        messages={streamingMsgs}
        inFlight={true}
        thinkingState="searching"
        metrics={agentStore.getSnapshot().metrics}
        density="normal"
      />,
    );
    fireEvent.click(screen.getByTestId('turn-work-trigger'));
    expect(screen.getByTestId('turn-work-trigger').getAttribute('aria-expanded')).toBe('true');

    rerender(
      <AgentExecutionFeed
        messages={finishedMsgs}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="normal"
      />,
    );
    expect(screen.getByTestId('turn-work-trigger').getAttribute('aria-expanded')).toBe('true');
  });

  it('expands reasoning inline while keeping tool calls collapsed inside drawer in Thinking mode', () => {
    const messages = makeMessages();
    render(
      <AgentExecutionFeed
        messages={messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="thinking"
      />,
    );

    expect(screen.getByTestId('reasoning-accordion').className).toContain('is-expanded');
    expect(screen.getByTestId('turn-work-trigger').getAttribute('aria-expanded')).toBe('false');
    expect(screen.queryByTestId('tool-card-read_file')).toBeNull();
    fireEvent.click(screen.getByTestId('turn-work-trigger'));
    expect(screen.getByTestId('tool-card-read_file')).toBeTruthy();
  });

  it('expands every tool card, reasoning block, and decision trace in Verbose mode', () => {
    const messages = makeMessages();
    render(
      <AgentExecutionFeed
        messages={messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="verbose"
      />,
    );

    expect(screen.queryByTestId('turn-work-trigger')).toBeNull();
    expect(screen.getByTestId('tool-card-read_file')).toBeTruthy();
    expect(screen.getByTestId('tool-card-list_dir')).toBeTruthy();
    expect(screen.getByTestId('tool-card-grep')).toBeTruthy();
    expect(screen.getByTestId('tool-card-edit_file').className).toContain('is-expanded');
    expect(screen.getByTestId('decision-trace-fsm')).toBeTruthy();
    expect(screen.getByTestId('reasoning-accordion').className).toContain('is-expanded');
  });

  it('condenses to full prose, modified file chips, and quiet Show work toggle in Summary mode', () => {
    const messages = makeMessages();
    render(
      <AgentExecutionFeed
        messages={messages}
        inFlight={false}
        thinkingState="breathing"
        metrics={agentStore.getSnapshot().metrics}
        density="summary"
      />,
    );

    expect(screen.getByText('Inspect the auth module and fix token refresh.')).toBeTruthy();
    expect(screen.getByText('Updated token refresh and verified edge cases.')).toBeTruthy();
    expect(screen.queryByTestId('reasoning-accordion')).toBeNull();
    const fileChip = screen.getByTestId('summary-modified-file');
    expect(fileChip.textContent).toContain('src/auth.ts');
    expect(fileChip.textContent).toContain('+8');
    expect(fileChip.textContent).toContain('-2');
    const toggle = screen.getByTestId('turn-work-trigger');
    expect(toggle.textContent).toContain('Show work (2 steps · 5 calls)');
    expect(screen.getByTestId('turn-work-issue-badge').textContent).toBe('1 issue');
  });

  it('HARD SAFETY INVARIANT: never collapses or hides pending approvals, high-risk ceilings, blocked cards, or active AgentQuestionCard in any mode', () => {
    const messages = makeSafetyInvariantMessages();
    for (const call of messages[0]!.toolCalls!.slice(2)) {
      expect(isSafetyPinnedToolCall(call)).toBe(true);
    }

    const segments = groupToolCallsForNormalDensity(messages[0]!.toolCalls!);
    expect(segments[0]!.kind).toBe('routine-group');
    expect(segments.slice(1).every((segment) => segment.kind === 'tool')).toBe(true);

    for (const density of ['normal', 'thinking', 'summary', 'verbose'] as const) {
      const { unmount } = render(
        <AgentExecutionFeed
          messages={messages}
          inFlight={false}
          thinkingState="listening"
          metrics={agentStore.getSnapshot().metrics}
          density={density}
        />,
      );

      expect(screen.getByText('rm -rf dist')).toBeTruthy();
      expect(screen.getByTestId('approval-risk-ceiling').textContent).toContain('high risk');
      expect(screen.getByTestId('tool-blocked-badge')).toBeTruthy();
      expect(screen.getByTestId('tool-question-card')).toBeTruthy();
      expect(screen.getByText('Which environment should receive the migration?')).toBeTruthy();
      unmount();
    }
  });

  it('cycles Normal -> Thinking -> Verbose -> Summary -> Normal via Ctrl+O in both Agents and Editor dock', () => {
    agentStore.hydrate(
      makeBootstrap({
        workspace: { id: 'density-test-ws', core_instance_id: 'core-1', root: 'C:/repo', display_name: 'repo' },
        chat: {
          sessions: [{ session_id: 's1', title: 'Density session', active: true, message_ids: ['m1'] }],
          messages: [{ message_id: 'm1', session_id: 's1', role: 'assistant', text: 'Done' }],
          active_session_id: 's1',
          active_request_id: null,
          active_turn_id: null,
          pending_approval: null,
        },
      }),
    );

    function AgentsHarness() {
      useShortcuts({
        scope: 'agents',
        settings: null,
        enabled: true,
        paletteOpen: false,
        onClosePalette: () => undefined,
        onCommand: (id) =>
          runCommandAction(id, {
            layout: () => null,
            toggle: () => undefined,
            saveLayout: () => undefined,
            openPalette: () => undefined,
            agentsCommand: (cmd) => {
              if (cmd === 'cycle-density') agentsWorkspaceStore.cycleTranscriptDensity();
            },
          }),
      });
      return <AgentConversationSurface presentation="agents" />;
    }

    const { container, unmount } = render(<AgentsHarness />);
    expect(container.querySelector('.agent-execution-feed')?.getAttribute('data-density')).toBe('normal');

    const composer = screen.getByRole('textbox', { name: 'Composer prompt input' });
    fireEvent.keyDown(composer, { key: 'o', ctrlKey: true });
    expect(agentsWorkspaceStore.getSnapshot().transcriptDensity).toBe('thinking');
    expect(container.querySelector('.agent-execution-feed')?.getAttribute('data-density')).toBe('thinking');

    act(() => {
      fireEvent.keyDown(composer, { key: 'o', ctrlKey: true });
    });
    expect(agentsWorkspaceStore.getSnapshot().transcriptDensity).toBe('verbose');
    expect(container.querySelector('.agent-execution-feed')?.getAttribute('data-density')).toBe('verbose');

    act(() => {
      fireEvent.keyDown(composer, { key: 'o', ctrlKey: true });
    });
    expect(agentsWorkspaceStore.getSnapshot().transcriptDensity).toBe('summary');
    expect(container.querySelector('.agent-execution-feed')?.getAttribute('data-density')).toBe('summary');

    act(() => {
      fireEvent.keyDown(composer, { key: 'o', ctrlKey: true });
    });
    expect(agentsWorkspaceStore.getSnapshot().transcriptDensity).toBe('normal');
    unmount();

    // Also verify Ctrl+O inside Code Editor Agent dock (`presentation="sidebar"`)
    const sidebarView = render(<AgentConversationSurface presentation="sidebar" />);
    const sidebarComposer = screen.getByRole('textbox', { name: 'Composer prompt input' });
    fireEvent.keyDown(sidebarComposer, { key: 'o', ctrlKey: true });
    expect(agentsWorkspaceStore.getSnapshot().transcriptDensity).toBe('thinking');
    expect(sidebarView.container.querySelector('.agent-execution-feed')?.getAttribute('data-density')).toBe('thinking');
  });
});
