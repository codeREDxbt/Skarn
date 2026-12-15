import { describe, expect, it } from 'vitest';
import type { AgentSession, ChatMessage, ResumableAgentSession } from '../agent/types';
import { agentStore } from '../agent/agent-store';
import { makeBootstrap } from '../../testing/fixtures';
import {
  cycleNavigationSession,
  deriveSessionRowStatus,
  filterNavigationSessions,
  groupNavigationSessions,
  mergeNavigationSessions,
  sessionAttention,
} from './session-navigation';

const live = (id: string, extra: Partial<AgentSession> = {}): AgentSession => ({
  id, title: id, createdAt: Date.now(), updatedAt: Date.now(), tokenCount: 0, costUsd: 0, ...extra,
});
const durable = (id: string, extra: Partial<ResumableAgentSession> = {}): ResumableAgentSession => ({
  id, title: id, updatedAt: 1000, mode: 'full', compacted: false, messageCount: 1, ...extra,
});

describe('session navigation projection', () => {
  it('deduplicates live and durable IDs while preserving running status and durable metadata', () => {
    const rows = mergeNavigationSessions([live('same', { title: 'Live title', isRunning: true })],
      [durable('same', { model: 'model-a', pending: { kind: 'approval', summary: 'Review' } }), durable('closed')], ['closed']);
    expect(rows.map((row) => row.id)).toEqual(['closed', 'same']);
    expect(rows[1]).toMatchObject({ title: 'Live title', updatedAt: 1000, isLive: true,
      isRunning: true, model: 'model-a', pending: { kind: 'approval' } });
  });

  it('never uses fabricated live timestamps or invalid durable dates', () => {
    const rows = mergeNavigationSessions([live('live')], [durable('bad', { updatedAt: NaN })], []);
    expect(rows.every((row) => row.updatedAt === undefined)).toBe(true);
    expect(groupNavigationSessions(rows).map((group) => group.label)).toEqual(['Undated']);
  });

  it('trusts snapshot-marked live dates and retains durable fallback', () => {
    const rows = mergeNavigationSessions([
      live('snapshot', { durable: false, updatedAt: 2000 }),
      live('model-marker', { modelId: null, updatedAt: 3000 }),
      live('fallback', { durable: true, updatedAt: NaN, createdAt: NaN }),
      live('created', { durable: true, updatedAt: NaN, createdAt: 4000 }),
      live('legacy'),
      live('unknown', { durable: false, updatedAt: null, createdAt: null }),
    ], [durable('fallback')], []);
    expect(Object.fromEntries(rows.map((row) => [row.id, row.updatedAt]))).toEqual({
      snapshot: 2000, 'model-marker': 3000, fallback: 1000, created: 4000, legacy: undefined, unknown: undefined,
    });
  });

  it('includes pending durable sessions and supplied transcript attention IDs', () => {
    const rows = mergeNavigationSessions([live('failed')], [
      durable('pending', { pending: { kind: 'approval', summary: 'Waiting' } }), durable('quiet'),
    ], [], ['failed']);
    expect(filterNavigationSessions(rows, '', 'attention').map((row) => row.id).sort())
      .toEqual(['failed', 'pending']);
  });

  it('derives session attention from unhandled turn errors and approvals without failing completed tool-error turns', () => {
    const message = (extra: Partial<ChatMessage>): ChatMessage => ({
      id: 'message', role: 'assistant', content: '', status: 'complete', timestamp: 0, ...extra,
    });
    const tool = { id: 'tool', toolName: 'bash', argsSummary: '', startedAt: 0 };
    const attention = sessionAttention({
      messageError: [message({ status: 'error' })],
      toolError: [message({ toolCalls: [{ ...tool, status: 'error' }] })],
      approval: [message({ toolCalls: [{ ...tool, status: 'needs_approval' }] })],
      quiet: [message({})],
    });
    expect([...attention.entries()]).toEqual([
      ['messageError', 'error'], ['approval', 'approval'],
    ]);
  });

  it('enforces mutually exclusive deriveSessionRowStatus priority: needs_approval > working > error > unread > idle', () => {
    const tool = { id: 'tool', toolName: 'bash', argsSummary: 'ls', startedAt: 0 };
    const failedMessage: ChatMessage = {
      id: 'err-msg', role: 'assistant', content: 'Turn failed', status: 'error', timestamp: 1,
    };
    const approvalMessage: ChatMessage = {
      id: 'appr-msg', role: 'assistant', content: '', status: 'streaming', timestamp: 1,
      toolCalls: [{ ...tool, status: 'needs_approval' }],
    };

    // 1. needs_approval beats working, error, and unread
    expect(
      deriveSessionRowStatus(
        { isRunning: true, hasUnread: true, lastError: { code: 'e', message: 'boom', retryable: false, is_auth_error: false } },
        { transcript: [approvalMessage], hasUnread: true },
      ),
    ).toBe('needs_approval');

    // 2. working beats error and unread
    expect(
      deriveSessionRowStatus(
        { isRunning: true, hasUnread: true },
        { transcript: [failedMessage], lastError: { code: 'e', message: 'boom', retryable: false, is_auth_error: false } },
      ),
    ).toBe('working');

    // 3. error beats unread & idle for unhandled turn failures
    expect(
      deriveSessionRowStatus(
        { isRunning: false, hasUnread: true },
        { transcript: [failedMessage] },
      ),
    ).toBe('error');

    // 4. completed turn containing a failed/blocked tool call is NOT error -> falls through to unread or idle
    expect(
      deriveSessionRowStatus(
        { isRunning: false, hasUnread: false },
        {
          transcript: [{
            id: 'ok-after-tool-fail',
            role: 'assistant',
            content: 'Fixed after checking error.',
            status: 'complete',
            timestamp: 2,
            toolCalls: [{ ...tool, status: 'error' }],
          }],
        },
      ),
    ).toBe('idle');

    // 5. unread when background turn finished without error
    expect(deriveSessionRowStatus({ isRunning: false, hasUnread: true }, { transcript: [] })).toBe('unread');

    // 6. idle fallback
    expect(deriveSessionRowStatus({ isRunning: false, hasUnread: false }, { transcript: [] })).toBe('idle');
  });

  it('clears isRunning unconditionally when AgentTurnDone arrives in agentStore', () => {
    agentStore.reset();
    agentStore.hydrate(
      makeBootstrap({
        workspace: { id: 'ws-state-machine', core_instance_id: 'core-1', root: 'C:/repo', display_name: 'repo' },
        chat: {
          sessions: [{ session_id: 's1', title: 'Live run', active: true, message_ids: ['m1'] }],
          messages: [{ message_id: 'm1', session_id: 's1', role: 'user', text: 'Go' }],
          active_session_id: 's1',
          active_request_id: 'req-1',
          active_turn_id: 'turn-1',
          pending_approval: null,
        },
      }),
    );
    expect(agentStore.getSnapshot().sessions.find((s) => s.id === 's1')?.isRunning).toBe(true);

    agentStore.handleAgentTurnDone({
      request_id: 'req-1',
      session_id: 's1',
      turn_id: 'turn-1',
      total_tokens: 100,
      cost_usd: 0.01,
      num_tools: 1,
      approved: 1,
      denied: 0,
      completed: true,
      end_message: 'Completed',
    });

    const snap = agentStore.getSnapshot();
    expect(snap.inFlight).toBe(false);
    expect(snap.sessions.find((s) => s.id === 's1')?.isRunning).toBe(false);
    expect(deriveSessionRowStatus(snap.sessions.find((s) => s.id === 's1')!, { transcript: snap.messages, lastError: snap.lastError })).toBe('idle');
  });

  it('searches title, ID and model with running and pin filters', () => {
    const rows = mergeNavigationSessions([live('one', { title: 'Build App', isRunning: true })],
      [durable('two', { model: 'special-model' })], ['two']);
    expect(filterNavigationSessions(rows, ' BUILD ', 'running').map((row) => row.id)).toEqual(['one']);
    expect(filterNavigationSessions(rows, 'special', 'pinned').map((row) => row.id)).toEqual(['two']);
    expect(filterNavigationSessions(rows, 'two', 'running')).toEqual([]);
  });

  it('groups only real durable dates with local calendar boundaries', () => {
    const now = new Date(2026, 9, 30, 12);
    const rows = mergeNavigationSessions([live('undated')], [
      durable('today', { updatedAt: new Date(2026, 9, 30, 8).getTime() }),
      durable('yesterday', { updatedAt: new Date(2026, 9, 29, 23).getTime() }),
      durable('earlier'), durable('pin'),
    ], ['pin']);
    expect(groupNavigationSessions(rows, now).map((group) => group.label))
      .toEqual(['Pinned', 'Today', 'Yesterday', 'Earlier', 'Undated']);
  });

  it('preserves and searches git branch_name across live and durable sessions and cycles deterministically', () => {
    const rows = mergeNavigationSessions(
      [live('live-1', { title: 'Feature work', branchName: 'feat/w3-upgrade', updatedAt: 3000, durable: false })],
      [durable('dur-2', { title: 'Bug fix', branchName: 'fix/auth-loop', updatedAt: 2000 })],
      [],
    );
    expect(rows.map((r) => r.branchName)).toEqual(['feat/w3-upgrade', 'fix/auth-loop']);
    expect(filterNavigationSessions(rows, 'w3-upgrade', 'all').map((r) => r.id)).toEqual(['live-1']);
    expect(cycleNavigationSession(rows, 'live-1', 1)).toBe('dur-2');
    expect(cycleNavigationSession(rows, 'dur-2', 1)).toBe('live-1');
    expect(cycleNavigationSession(rows, 'live-1', -1)).toBe('dur-2');
  });
});
