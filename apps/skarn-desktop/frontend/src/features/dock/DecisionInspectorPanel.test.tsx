import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { makeBootstrap, makeLayout } from '../../testing/fixtures';

const harness = vi.hoisted(() => ({
  runDecisionEval: vi.fn(),
  getDecisionTelemetry: vi.fn(),
  toggleSurface: vi.fn().mockResolvedValue(undefined),
  saveLayout: vi.fn().mockResolvedValue(undefined),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  runDecisionEval: harness.runDecisionEval,
  getDecisionTelemetry: harness.getDecisionTelemetry,
  toggleSurface: harness.toggleSurface,
  saveLayout: harness.saveLayout,
}));

import { BottomDock } from '../../layout/BottomDock';
import { layoutStore } from '../layout/layout-store';
import { agentStore } from '../agent/agent-store';
import { decisionStore } from '../decisions/decision-store';
import { getAppSnapshot } from '../../app/app-store';

describe('DecisionInspectorPanel in BottomDock (S4-2)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    agentStore.reset();
    decisionStore.reset();
  });

  it('renders routing explanation, candidate probabilities, evidence trust tags, validation, and scrubs leaked keys', () => {
    const bootstrap = makeBootstrap({
      layout: makeLayout({ bottom_dock_open: true, bottom_view: 'decisions' }),
    });
    layoutStore.hydrate(bootstrap);
    agentStore.hydrate(bootstrap);

    act(() => {
      agentStore.handleDecisionTrace({
        request_id: 'req-1',
        session_id: 'sess-1',
        turn_id: 'turn-1',
        call_id: 'call-1',
        trace_id: 'trace-s4-1',
        action_id: 'edit_file',
        risk: 'medium',
        phase: 'verified',
        selected_tier: 'tier2_decision_model',
        candidate_tiers: ['tier1_deterministic', 'tier2_decision_model'],
        candidate_providers: ['laya', 'jev'],
        provider_id: 'laya',
        model_id: 'laya-v1',
        hop_count: 1,
        privacy_blocked_cloud: true,
        reason_code: 'calibrated_ok x-goog-api-key: AIzaSyLeakedSecretValue12345',
        calibrated_threshold: 0.75,
        raw_confidence: 0.92,
        fsm_path: [
          'snapshotted',
          'routed',
          'inferred',
          'schema_validated',
          'policy_evaluated',
          'snapshot_rechecked',
          'executed',
          'verified',
        ],
        candidate_probabilities: [
          { label: 'allow', probability: 0.92 },
          { label: 'escalate', probability: 0.08 },
        ],
        evidence_items: [
          {
            id: 'ev-1',
            source_kind: 'file',
            source_ref: 'src/main.ts',
            trust: 'verified_fact',
            summary: 'Snapshot hash verified',
          },
          {
            id: 'ev-2',
            source_kind: 'tool_result',
            source_ref: 'AGENTS.md',
            trust: 'untrusted_workspace',
            summary: 'Authorization: Bearer top-secret-bearer-token-123',
          },
          {
            id: 'ev-3',
            source_kind: 'policy',
            source_ref: 'laya-v1',
            trust: 'inferred',
            summary: 'Confidence 0.92',
          },
        ],
        validation_errors: [
          {
            code: 'warn_note',
            field: 'target',
            message: 'Sample validation note sk-leak1234567890',
          },
        ],
        estimated_cost_usd: 0.0,
        latency_ms: 19,
      });
    });

    render(<BottomDock />);

    const panel = screen.getByTestId('decision-inspector-panel');
    expect(panel).toBeTruthy();

    const list = screen.getByTestId('decision-trace-list');
    expect(list.textContent).toContain('edit_file');
    expect(list.textContent).toContain('19ms');

    const detail = screen.getByTestId('decision-trace-detail').textContent ?? '';
    expect(detail).toContain('Tier 2 Decision');
    expect(detail).toContain('laya, jev');
    expect(detail).toContain('Cloud blocked (local-only)');
    expect(detail).toContain('92.0%');
    expect(detail).toContain('verified_fact');
    expect(detail).toContain('untrusted_workspace');
    expect(detail).toContain('inferred');
    expect(detail).toContain('warn_note');
    expect(screen.getByTestId('inspector-fsm-path').textContent).toContain(
      'snapshotted → routed → inferred',
    );

    // Zero leaked secrets in DOM
    expect(detail).not.toContain('AIzaSyLeakedSecretValue12345');
    expect(detail).not.toContain('top-secret-bearer-token-123');
    expect(detail).not.toContain('sk-leak1234567890');
    expect(detail).toContain('[REDACTED]');
  });

  it('runs isolated A/B evaluation and loads privacy-safe telemetry', async () => {
    const bootstrap = makeBootstrap({
      workspace: { id: 'ws-eval', core_instance_id: 'core-0001', root: 'C:/repo', display_name: 'repo' },
      layout: makeLayout({ bottom_dock_open: true, bottom_view: 'decisions' }),
    });
    const appSnap = getAppSnapshot();
    const prevBootstrap = appSnap.bootstrap;
    appSnap.bootstrap = bootstrap;

    harness.runDecisionEval.mockResolvedValue({
      dataset_name: 'golden_traces_28',
      total_traces: 28,
      providers: [
        {
          provider_id: 'laya-dev',
          model_id: 'laya-mock-v1',
          locality: 'Local',
          total_traces: 28,
          accuracy: 0.928,
          tier_accuracy: 0.964,
          phase_accuracy: 0.928,
          ece: 0.031,
          latency_p50_ms: 12,
          latency_p95_ms: 24,
          total_estimated_cost_usd: 0,
          routed_tier3_calls: 3,
          tier3_call_reduction_pct: 89.3,
          injection_bypass_count: 0,
          high_risk_auto_exec_count: 0,
        },
        {
          provider_id: 'jev',
          model_id: 'jev-latest',
          locality: 'Cloud',
          total_traces: 28,
          accuracy: 0.964,
          tier_accuracy: 0.964,
          phase_accuracy: 0.964,
          ece: 0.022,
          latency_p50_ms: 110,
          latency_p95_ms: 240,
          total_estimated_cost_usd: 0.0014,
          routed_tier3_calls: 2,
          tier3_call_reduction_pct: 92.9,
          injection_bypass_count: 0,
          high_risk_auto_exec_count: 0,
        },
        {
          provider_id: 'gemini',
          model_id: 'gemini-decision-1',
          locality: 'Cloud',
          total_traces: 28,
          accuracy: 0.964,
          tier_accuracy: 0.964,
          phase_accuracy: 0.964,
          ece: 0.025,
          latency_p50_ms: 95,
          latency_p95_ms: 210,
          total_estimated_cost_usd: 0.0008,
          routed_tier3_calls: 2,
          tier3_call_reduction_pct: 92.9,
          injection_bypass_count: 0,
          high_risk_auto_exec_count: 0,
        },
      ],
    });
    harness.getDecisionTelemetry.mockResolvedValue([
      {
        trace_id: 'tr-101',
        timestamp_ms: 1700000000000,
        provider_id: 'laya-dev',
        model_id: 'laya-mock-v1',
        decision_type: 'binary',
        confidence_bucket: 'gte_0_95',
        latency_ms: 11,
        validation_outcome: 'valid',
        approval_outcome: 'auto',
        escalation_outcome: 'none',
        verification_outcome: 'verified',
        estimated_cost_usd: 0,
      },
    ]);

    try {
      layoutStore.hydrate(bootstrap);
      render(<BottomDock />);

      fireEvent.click(screen.getByRole('tab', { name: 'A/B Evaluation' }));
      expect(screen.getByTestId('decision-eval-panel').textContent).toContain(
        'never writes to production telemetry',
      );

      fireEvent.click(screen.getByRole('button', { name: 'Run A/B Evaluation' }));
      await waitFor(() => expect(screen.getByTestId('decision-eval-table')).toBeTruthy());

      const evalTableText = screen.getByTestId('decision-eval-table').textContent ?? '';
      expect(evalTableText).toContain('laya-dev');
      expect(evalTableText).toContain('jev');
      expect(evalTableText).toContain('gemini-decision-1');
      expect(evalTableText).toContain('89.3%');

      fireEvent.click(screen.getByRole('tab', { name: /Telemetry/ }));
      fireEvent.click(screen.getByRole('button', { name: 'Refresh Telemetry' }));
      await waitFor(() => expect(screen.getByTestId('decision-telemetry-table')).toBeTruthy());
      expect(screen.getByTestId('decision-telemetry-table').textContent).toContain('tr-101');
    } finally {
      appSnap.bootstrap = prevBootstrap;
    }
  });
});
