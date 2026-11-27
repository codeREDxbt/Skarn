import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeBootstrap } from '../../testing/fixtures';
import type { DecisionProviderStatusDto } from '../../bridge/bridge';

const harness = vi.hoisted(() => ({
  updateSettings: vi.fn(),
  restartLsp: vi.fn(),
  revokeScopedGrant: vi.fn(),
  setDecisionProviderKey: vi.fn(),
  deleteDecisionProviderKey: vi.fn(),
  testDecisionProvider: vi.fn(),
  probeLayaHardware: vi.fn(),
  installLaya: vi.fn(),
  selfTestLaya: vi.fn(),
  rollbackLaya: vi.fn(),
  uninstallLaya: vi.fn(),
  getDecisionTelemetry: vi.fn(),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  updateSettings: harness.updateSettings,
  restartLsp: harness.restartLsp,
  revokeScopedGrant: harness.revokeScopedGrant,
  setDecisionProviderKey: harness.setDecisionProviderKey,
  deleteDecisionProviderKey: harness.deleteDecisionProviderKey,
  testDecisionProvider: harness.testDecisionProvider,
  probeLayaHardware: harness.probeLayaHardware,
  installLaya: harness.installLaya,
  selfTestLaya: harness.selfTestLaya,
  rollbackLaya: harness.rollbackLaya,
  uninstallLaya: harness.uninstallLaya,
  getDecisionTelemetry: harness.getDecisionTelemetry,
}));

import { SettingsPanelView } from './SettingsPanelView';
import { decisionStore } from '../decisions/decision-store';

function makeDecisionStatus(overrides: Partial<DecisionProviderStatusDto> = {}): DecisionProviderStatusDto {
  return {
    laya: {
      lifecycle: { state: 'not_installed' },
      selected_profile: 'recommended',
      active_version: null,
      previous_version: null,
      hardware: null,
      last_self_test: null,
    },
    laya_enabled: true,
    jev_enabled: false,
    jev_model: 'jev-latest',
    jev_base_url: 'https://api.typesafe.ai/v1/systemone',
    jev_key_configured: false,
    gemini_enabled: false,
    gemini_model: 'gemini-decision-1',
    gemini_base_url: 'https://generativelanguage.googleapis.com/v1beta/decisions',
    gemini_tier_mode: 'paid',
    gemini_free_tier_acknowledged: false,
    gemini_key_configured: false,
    custom_enabled: false,
    custom_endpoint_url: '',
    custom_model_id: '',
    custom_auth_header_mode: 'bearer',
    custom_decision_key_configured: false,
    provider_order: ['laya', 'jev', 'gemini', 'custom'],
    workspace_provider_order: null,
    effective_provider_order: ['laya', 'jev', 'gemini', 'custom'],
    effective_local_only: false,
    ...overrides,
  };
}

describe('SettingsPanelView Decision Providers (S4-2)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    localStorage.clear();
    decisionStore.reset();
    harness.updateSettings.mockResolvedValue(undefined);
    harness.getDecisionTelemetry.mockResolvedValue([]);
  });

  it('probes Laya hardware and dispatches 5-profile install, self-test, rollback, and uninstall', async () => {
    const readyStatus = makeDecisionStatus({
      laya: {
        lifecycle: {
          state: 'ready',
          version: '0.2.0',
          profile: 'gpu_accelerated',
          digest: 'sha256:abc',
        },
        selected_profile: 'gpu_accelerated',
        active_version: '0.2.0',
        previous_version: '0.1.0',
        hardware: null,
        last_self_test: null,
      },
    });
    harness.probeLayaHardware.mockResolvedValue({
      os: 'windows',
      arch: 'x86_64',
      logical_cpu_cores: 16,
      total_ram_bytes: 32 * 1024 ** 3,
      available_ram_bytes: 20 * 1024 ** 3,
      gpu_present: true,
      gpu_name: 'RTX 4080',
      free_disk_bytes: 120 * 1024 ** 3,
      laya_dir: 'C:/Users/dev/AppData/Local/Skarn/laya',
      recommended_profile: 'gpu_accelerated',
    });
    harness.installLaya.mockResolvedValue(readyStatus.laya);
    harness.selfTestLaya.mockResolvedValue({
      passed: true,
      checks_run: 3,
      latency_ms: 14,
      detail: 'Binary/Choice/Score sanity probe passed',
    });
    harness.rollbackLaya.mockResolvedValue({
      ...readyStatus.laya,
      active_version: '0.1.0',
      previous_version: null,
      lifecycle: { state: 'ready', version: '0.1.0', profile: 'gpu_accelerated', digest: 'sha256:old' },
    });
    harness.uninstallLaya.mockResolvedValue({
      lifecycle: { state: 'not_installed' },
      selected_profile: 'recommended',
      active_version: null,
      previous_version: null,
    });

    const base = makeBootstrap();
    const bootstrap = {
      ...base,
      settings: {
        ...base.settings,
        decision_providers: makeDecisionStatus(),
      },
    };
    decisionStore.hydrate(bootstrap);

    render(<SettingsPanelView bootstrap={bootstrap} />);

    // Verify all 5 profiles exist
    const profileSelect = screen.getByLabelText('Laya profile') as HTMLSelectElement;
    expect(Array.from(profileSelect.options).map((o) => o.value)).toEqual([
      'recommended',
      'cpu_only',
      'gpu_accelerated',
      'custom_model',
      'not_now',
    ]);

    fireEvent.click(screen.getByRole('button', { name: 'Probe Hardware' }));
    await waitFor(() =>
      expect(screen.getByTestId('laya-hardware-summary').textContent).toContain('RTX 4080'),
    );

    fireEvent.change(profileSelect, { target: { value: 'gpu_accelerated' } });
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { decision_providers: { laya_profile: 'gpu_accelerated' } },
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      ),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Install / Update' }));
    await waitFor(() =>
      expect(harness.installLaya).toHaveBeenCalledWith(
        'gpu_accelerated',
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      ),
    );
    expect(screen.getByTestId('laya-lifecycle-pill').textContent).toContain('Ready (0.2.0)');

    fireEvent.click(screen.getByRole('button', { name: 'Self-Test' }));
    await waitFor(() =>
      expect(screen.getByTestId('laya-selftest-summary').textContent).toContain('Passed (3 checks'),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Rollback' }));
    await waitFor(() =>
      expect(harness.rollbackLaya).toHaveBeenCalledTimes(1),
    );
    expect(screen.getByTestId('laya-lifecycle-pill').textContent).toContain('Ready (0.1.0)');

    fireEvent.click(screen.getByRole('button', { name: 'Uninstall' }));
    await waitFor(() =>
      expect(harness.uninstallLaya).toHaveBeenCalledTimes(1),
    );
    expect(screen.getByTestId('laya-lifecycle-pill').textContent).toBe('Not Installed');
  });

  it('keeps Jev & Gemini API keys write-only and enforces Gemini Free-tier acknowledgment guard', async () => {
    const jevSecret = 'sk-jev-secret-never-persist-999';
    const geminiSecret = 'AIzaSyTestSecretKeyNeverPersist12345';

    harness.setDecisionProviderKey.mockImplementation(async (provider) =>
      makeDecisionStatus({
        jev_key_configured: provider === 'jev',
        gemini_key_configured: provider === 'gemini',
        gemini_tier_mode: 'free',
        gemini_free_tier_acknowledged: false,
      }),
    );
    harness.deleteDecisionProviderKey.mockResolvedValue(
      makeDecisionStatus({
        gemini_tier_mode: 'free',
        gemini_free_tier_acknowledged: false,
      }),
    );
    harness.testDecisionProvider.mockResolvedValue({
      provider: 'jev',
      ok: true,
      latency_ms: 42,
      message: 'Verified jev (jev-latest)',
      estimated_cost_usd: 0.000012,
    });

    const base = makeBootstrap();
    const status = makeDecisionStatus({
      gemini_tier_mode: 'free',
      gemini_free_tier_acknowledged: false,
    });
    const bootstrap = {
      ...base,
      settings: {
        ...base.settings,
        decision_providers: status,
      },
    };
    decisionStore.hydrate(bootstrap);

    const { container } = render(<SettingsPanelView bootstrap={bootstrap} />);

    // Jev write-only key save clears the input and never leaks into DOM/localStorage
    const jevInput = screen.getByLabelText('Jev API key') as HTMLInputElement;
    expect(jevInput.type).toBe('password');
    fireEvent.change(jevInput, { target: { value: jevSecret } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Jev Key' }));

    await waitFor(() =>
      expect(harness.setDecisionProviderKey).toHaveBeenCalledWith(
        'jev',
        jevSecret,
        expect.anything(),
      ),
    );
    expect(jevInput.value).toBe('');
    expect(container.textContent).not.toContain(jevSecret);
    expect(JSON.stringify(decisionStore.getSnapshot())).not.toContain(jevSecret);
    expect(localStorage.length).toBe(0);

    fireEvent.click(screen.getByRole('button', { name: 'Test Jev Connection' }));
    await waitFor(() =>
      expect(screen.getByTestId('jev-test-result').textContent).toContain('Verified jev'),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Clear Jev Key' }));
    await waitFor(() =>
      expect(harness.deleteDecisionProviderKey).toHaveBeenCalledWith('jev', expect.anything()),
    );

    // Gemini Free-tier guard blocks testing until acknowledged
    expect(screen.getByTestId('gemini-free-tier-guard').textContent).toContain(
      'acknowledge Free-tier data-retention terms',
    );
    const geminiTestBtn = screen.getByRole('button', {
      name: 'Test Gemini Connection',
    }) as HTMLButtonElement;
    expect(geminiTestBtn.disabled).toBe(true);

    // Save Gemini key write-only
    const geminiInput = screen.getByLabelText('Gemini API key') as HTMLInputElement;
    fireEvent.change(geminiInput, { target: { value: geminiSecret } });
    fireEvent.click(screen.getByRole('button', { name: 'Save Gemini Key' }));
    await waitFor(() =>
      expect(harness.setDecisionProviderKey).toHaveBeenCalledWith(
        'gemini',
        geminiSecret,
        expect.anything(),
      ),
    );
    expect(geminiInput.value).toBe('');
    expect(container.textContent).not.toContain(geminiSecret);

    // Acknowledge Free-tier checkbox dispatches settings patch
    fireEvent.click(screen.getByLabelText('Acknowledge Gemini Free-tier data retention terms'));
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { decision_providers: { gemini_free_tier_acknowledged: true } },
        expect.anything(),
      ),
    );
  });

  it('visibly marks Jev, Gemini, and Custom providers blocked when local_only is active', () => {
    const base = makeBootstrap();
    const bootstrap = {
      ...base,
      settings: {
        ...base.settings,
        local_only: true,
        effective_local_only: true,
        decision_providers: makeDecisionStatus({ effective_local_only: true }),
      },
    };
    decisionStore.hydrate(bootstrap);

    render(<SettingsPanelView bootstrap={bootstrap} />);

    expect(screen.getByTestId('decision-local-only-lock').textContent).toContain(
      'Local-only privacy mode is active',
    );
    expect(screen.getByTestId('jev-local-only-blocked').textContent).toContain(
      'Blocked by local-only privacy mode',
    );
    expect(screen.getByTestId('gemini-local-only-blocked').textContent).toContain(
      'Blocked by local-only privacy mode',
    );
    expect(screen.getByTestId('custom-local-only-blocked').textContent).toContain(
      'Blocked by local-only privacy mode',
    );
    expect(
      (screen.getByRole('button', { name: 'Test Jev Connection' }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (screen.getByRole('button', { name: 'Test Gemini Connection' }) as HTMLButtonElement).disabled,
    ).toBe(true);
    expect(
      (screen.getByRole('button', { name: 'Test Custom Connection' }) as HTMLButtonElement).disabled,
    ).toBe(true);
  });

  it('configures custom decision endpoint, auth header mode, and routing order', async () => {
    harness.testDecisionProvider.mockResolvedValue({
      provider: 'custom',
      ok: true,
      latency_ms: 33,
      message: 'Verified custom (custom-dec-1)',
    });
    harness.setDecisionProviderKey.mockResolvedValue(
      makeDecisionStatus({ custom_decision_key_configured: true }),
    );

    const base = makeBootstrap();
    const bootstrap = {
      ...base,
      settings: {
        ...base.settings,
        decision_providers: makeDecisionStatus({
          custom_enabled: true,
          custom_endpoint_url: 'https://decisions.example.com/v1/decide',
          custom_model_id: 'custom-dec-1',
        }),
      },
    };
    decisionStore.hydrate(bootstrap);

    render(<SettingsPanelView bootstrap={bootstrap} />);

    expect(screen.getByTestId('decision-provider-custom-card').textContent).toContain(
      'Generic chat-completion endpoints are rejected',
    );

    fireEvent.change(screen.getByLabelText('Auth header mode'), {
      target: { value: 'x_api_key' },
    });
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { decision_providers: { custom_auth_header_mode: 'x_api_key' } },
        expect.anything(),
      ),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Test Custom Connection' }));
    await waitFor(() =>
      expect(screen.getByTestId('custom-test-result').textContent).toContain('Verified custom'),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Move jev up in global order' }));
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { decision_providers: { provider_order: ['jev', 'laya', 'gemini', 'custom'] } },
        expect.anything(),
      ),
    );

    fireEvent.click(screen.getByRole('button', { name: 'Pin Workspace Order' }));
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { decision_providers: { workspace_provider_order: ['laya', 'jev', 'gemini', 'custom'] } },
        expect.anything(),
      ),
    );
  });
});
