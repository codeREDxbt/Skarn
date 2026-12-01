// Connect modal preset filter: providers disabled in Settings > Providers are
// hidden from the grid, while the current selection stays visible so a live
// connection is never silently switched.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeBootstrap } from '../../testing/fixtures';

const harness = vi.hoisted(() => ({
  getApiKeyStatus: vi.fn(),
  connectApiKey: vi.fn(),
  disconnectApiKey: vi.fn(),
  fetchModels: vi.fn(),
  openExternal: vi.fn(),
  setProviderEnabledModels: vi.fn(),
  addCustomProviderModel: vi.fn(),
  removeCustomProviderModel: vi.fn(),
  probeModelToolSupport: vi.fn(),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  getApiKeyStatus: harness.getApiKeyStatus,
  connectApiKey: harness.connectApiKey,
  disconnectApiKey: harness.disconnectApiKey,
  fetchModels: harness.fetchModels,
  openExternal: harness.openExternal,
  setProviderEnabledModels: harness.setProviderEnabledModels,
  addCustomProviderModel: harness.addCustomProviderModel,
  removeCustomProviderModel: harness.removeCustomProviderModel,
  probeModelToolSupport: harness.probeModelToolSupport,
}));

import { ConnectModal } from './ConnectModal';

describe('ConnectModal assistant provider filter', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    harness.getApiKeyStatus.mockResolvedValue({
      connected: false,
      has_key: false,
      source: 'none',
      base_url: '',
      key_hint: null,
      active_model_id: null,
    });
  });

  it('hides disabled providers and says where to re-enable them', async () => {
    const bootstrap = makeBootstrap();
    render(
      <ConnectModal
        open
        onClose={() => undefined}
        bootstrap={{
          ...bootstrap,
          settings: { ...bootstrap.settings, disabled_providers: ['deepseek', 'ollama'] },
        }}
      />,
    );

    await waitFor(() => expect(harness.getApiKeyStatus).toHaveBeenCalled());
    expect(screen.queryByRole('button', { name: /Selora API Gateway/ })).toBeNull(); // skarn-allow-legacy-fixture
    expect(screen.queryByRole('button', { name: /DeepSeek \(Direct\)/ })).toBeNull();
    expect(screen.queryByRole('button', { name: /Local Ollama \(Local\)/ })).toBeNull();
    expect(screen.getByRole('button', { name: /Anthropic Claude \(Direct\)/ })).toBeTruthy();
    expect(screen.getByRole('button', { name: /OpenRouter \(Aggregator\)/ })).toBeTruthy();
    expect(screen.getByText(/2 providers hidden by Settings > Providers/)).toBeTruthy();
    expect(screen.getByText(/Bring your own key\. Keys stay in Windows Credential Manager\./)).toBeTruthy();
    const presetButtons = screen
      .getAllByRole('button')
      .filter((btn) => btn.classList.contains('connect-preset-card'));
    expect(presetButtons.every((btn) => btn.getAttribute('aria-pressed') === 'false')).toBe(true);
  });

  it('keeps the currently selected provider visible even when disabled', async () => {
    harness.getApiKeyStatus.mockResolvedValue({
      connected: true,
      has_key: true,
      source: 'keyring',
      base_url: 'https://api.anthropic.com/v1',
      key_hint: 'sk-a••••1234',
      active_model_id: 'claude-3-7-sonnet',
    });
    const bootstrap = makeBootstrap();
    render(
      <ConnectModal
        open
        onClose={() => undefined}
        bootstrap={{
          ...bootstrap,
          settings: { ...bootstrap.settings, disabled_providers: ['anthropic'] },
        }}
      />,
    );

    await waitFor(() => expect(harness.getApiKeyStatus).toHaveBeenCalled());
    expect(screen.getByRole('button', { name: /Anthropic Claude \(Direct\)/ })).toBeTruthy();
    expect(screen.queryByText(/hidden by Settings > Providers/)).toBeNull();
  });

  it('renders Harness Models manager in Model & Reasoning Settings tab and hides non-chat models by default', async () => {
    harness.setProviderEnabledModels.mockResolvedValue({ acknowledged: true });
    harness.addCustomProviderModel.mockResolvedValue({ acknowledged: true });
    harness.removeCustomProviderModel.mockResolvedValue({ acknowledged: true });
    harness.probeModelToolSupport.mockResolvedValue({ acknowledged: true });
    harness.getApiKeyStatus.mockResolvedValue({
      connected: true,
      has_key: true,
      source: 'keyring',
      base_url: 'https://integrate.api.nvidia.com/v1',
      key_hint: 'nvap••••1234',
      active_model_id: 'minimaxai/minimax-m3.1-flash',
    });

    const bootstrap = makeBootstrap({
      connection: 'connected',
      active_provider_id: 'custom',
      active_model_id: 'minimaxai/minimax-m3.1-flash',
      models: [
        {
          id: 'minimaxai/minimax-m3.1-flash',
          display_name: 'minimaxai/minimax-m3.1-flash',
          available: true,
          tool_capability: 'supported',
          tool_support_status: 'verified',
          model_category: 'chat',
        },
      ],
      discovered_models: [
        {
          id: 'minimaxai/minimax-m3.1-flash',
          display_name: 'minimaxai/minimax-m3.1-flash',
          available: true,
          tool_capability: 'supported',
          tool_support_status: 'verified',
          model_category: 'chat',
        },
        {
          id: 'nvidia/nv-embedqa-e5-v5',
          display_name: 'NV EmbedQA',
          available: true,
          tool_capability: 'unsupported',
          tool_support_status: 'unsupported',
          model_category: 'embedding',
        },
      ],
    });

    render(<ConnectModal open onClose={() => undefined} bootstrap={bootstrap} />);
    await waitFor(() => expect(harness.getApiKeyStatus).toHaveBeenCalled());

    fireEvent.click(screen.getByRole('tab', { name: /Model & Reasoning Settings/i }));
    expect(screen.getByTestId('harness-model-manager')).toBeTruthy();
    expect(screen.queryByText(/\[Tools unverified\]/i)).toBeNull();
    expect(screen.queryByText('nvidia/nv-embedqa-e5-v5')).toBeNull();

    fireEvent.click(screen.getByRole('checkbox', { name: 'Enable minimaxai/minimax-m3.1-flash in Skarn harness' }));
    await waitFor(() => {
      expect(harness.setProviderEnabledModels).toHaveBeenCalledWith(
        'custom',
        [],
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      );
    });
  });
});