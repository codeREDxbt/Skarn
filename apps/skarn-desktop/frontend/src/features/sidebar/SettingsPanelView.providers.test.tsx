// Settings > Providers "Assistant providers": the toggles persist the
// disabled list immediately, and a live disabled provider is reported without
// switching the model or showing non-savable disabled dropdowns.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeBootstrap } from '../../testing/fixtures';

const harness = vi.hoisted(() => ({
  updateSettings: vi.fn(),
  restartLsp: vi.fn(),
  revokeScopedGrant: vi.fn(),
  setProviderEnabledModels: vi.fn(),
  addCustomProviderModel: vi.fn(),
  removeCustomProviderModel: vi.fn(),
  probeModelToolSupport: vi.fn(),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  updateSettings: harness.updateSettings,
  restartLsp: harness.restartLsp,
  revokeScopedGrant: harness.revokeScopedGrant,
  setProviderEnabledModels: harness.setProviderEnabledModels,
  addCustomProviderModel: harness.addCustomProviderModel,
  removeCustomProviderModel: harness.removeCustomProviderModel,
  probeModelToolSupport: harness.probeModelToolSupport,
}));

import { SettingsPanelView } from './SettingsPanelView';

describe('SettingsPanelView assistant providers', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    harness.updateSettings.mockResolvedValue(undefined);
    harness.setProviderEnabledModels.mockResolvedValue({ acknowledged: true });
    harness.addCustomProviderModel.mockResolvedValue({ acknowledged: true });
    harness.removeCustomProviderModel.mockResolvedValue({ acknowledged: true });
    harness.probeModelToolSupport.mockResolvedValue({ acknowledged: true });
  });

  it('lists every provider with an enable toggle and omits non-savable apology controls', () => {
    render(<SettingsPanelView bootstrap={makeBootstrap()} />);

    expect(screen.getByText('Assistant providers')).toBeTruthy();
    expect(screen.getByText('7 of 7 enabled')).toBeTruthy();
    expect(screen.queryByLabelText('Enable Selora API Gateway')).toBeNull(); // skarn-allow-legacy-fixture
    expect(screen.getByLabelText('Enable Anthropic Claude')).toBeTruthy();
    expect(screen.getByLabelText('Enable DeepSeek')).toBeTruthy();
    expect(screen.getByLabelText('Enable Custom Provider')).toBeTruthy();
    expect(screen.queryByLabelText('Default Provider')).toBeNull();
    expect(screen.queryByLabelText('Chat Model')).toBeNull();
    expect(screen.queryByLabelText('Stream Completions')).toBeNull();
    expect(screen.queryByLabelText('Temperature')).toBeNull();
    expect(screen.queryByLabelText('Max Output Tokens')).toBeNull();
  });

  it('persists a disable immediately and posts only the disabled list', async () => {
    render(<SettingsPanelView bootstrap={makeBootstrap()} />);

    fireEvent.click(screen.getByLabelText('Enable DeepSeek'));

    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { disabled_providers: ['deepseek'] },
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      ),
    );
  });

  it('re-enables a disabled provider from the same toggle', async () => {
    const bootstrap = makeBootstrap();
    render(
      <SettingsPanelView
        bootstrap={{
          ...bootstrap,
          settings: { ...bootstrap.settings, disabled_providers: ['deepseek', 'ollama'] },
        }}
      />,
    );

    expect(screen.getByText('5 of 7 enabled')).toBeTruthy();
    const toggle = screen.getByLabelText('Enable DeepSeek') as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    fireEvent.click(toggle);
    await waitFor(() =>
      expect(harness.updateSettings).toHaveBeenCalledWith(
        { disabled_providers: ['ollama'] },
        expect.anything(),
      ),
    );
  });

  it('warns when the active provider is disabled and keeps the current model', () => {
    const bootstrap = makeBootstrap();
    render(
      <SettingsPanelView
        bootstrap={{
          ...bootstrap,
          models: [{ id: 'deepseek-chat', display_name: 'DeepSeek Chat', available: true }],
          active_model_id: 'deepseek-chat',
          settings: { ...bootstrap.settings, disabled_providers: ['deepseek'] },
        }}
      />,
    );

    expect(screen.getByRole('alert').textContent).toContain(
      'DeepSeek is disabled but remains active for this session.',
    );
    expect(screen.getByRole('alert').textContent).toContain(
      'Current model DeepSeek Chat is unchanged.',
    );
    expect(harness.updateSettings).not.toHaveBeenCalled();
  });

  it('hides non-chat models by default and dispatches harness allowlist, custom model add/remove, and Test Tools', async () => {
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
          id: 'google/gemma-3-4b-it',
          display_name: 'google/gemma-3-4b-it',
          available: true,
          tool_capability: 'unknown',
          tool_support_status: 'unverified',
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
        {
          id: 'meta/llama-guard-4-12b',
          display_name: 'Llama Guard',
          available: true,
          tool_capability: 'unsupported',
          tool_support_status: 'unsupported',
          model_category: 'safety',
        },
        {
          id: 'nvidia/riva-translate-4b',
          display_name: 'Riva Translate',
          available: true,
          tool_capability: 'unsupported',
          tool_support_status: 'unsupported',
          model_category: 'translation',
        },
        {
          id: 'nvidia/cosmos-nemotron-34b',
          display_name: 'Cosmos Media',
          available: true,
          tool_capability: 'unsupported',
          tool_support_status: 'unsupported',
          model_category: 'media',
        },
      ],
    });
    bootstrap.settings.provider_models = {
      custom: {
        enabled_models: ['minimaxai/minimax-m3.1-flash'],
        custom_models: ['acme/custom-agent-v1'],
      },
    };

    render(<SettingsPanelView bootstrap={bootstrap} />);

    // Non-chat models (embedding, safety, translation, media) are hidden by default
    expect(screen.queryByText('nvidia/nv-embedqa-e5-v5')).toBeNull();
    expect(screen.queryByText('meta/llama-guard-4-12b')).toBeNull();
    expect(screen.queryByText('nvidia/riva-translate-4b')).toBeNull();
    expect(screen.queryByText('nvidia/cosmos-nemotron-34b')).toBeNull();
    expect(screen.getByText('1 selected of 3 chat models')).toBeTruthy();
    expect(screen.queryByText(/\[Tools unverified\]/i)).toBeNull();

    // Toggling Hide non-chat models reveals all 4 non-chat categories
    fireEvent.click(screen.getByRole('switch', { name: 'Hide non-chat models' }));
    expect(screen.getByText('nvidia/nv-embedqa-e5-v5')).toBeTruthy();
    expect(screen.getByText('meta/llama-guard-4-12b')).toBeTruthy();
    expect(screen.getByText('nvidia/riva-translate-4b')).toBeTruthy();
    expect(screen.getByText('nvidia/cosmos-nemotron-34b')).toBeTruthy();

    // Checkbox toggling dispatches set_provider_enabled_models
    fireEvent.click(screen.getByRole('checkbox', { name: 'Enable google/gemma-3-4b-it in Skarn harness' }));
    await waitFor(() => {
      expect(harness.setProviderEnabledModels).toHaveBeenCalledWith(
        'custom',
        ['minimaxai/minimax-m3.1-flash', 'google/gemma-3-4b-it'],
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      );
    });

    // Test Tools on unverified row dispatches probe_model_tool_support
    fireEvent.click(screen.getByRole('button', { name: 'Test Tools for google/gemma-3-4b-it' }));
    await waitFor(() => {
      expect(harness.probeModelToolSupport).toHaveBeenCalledWith(
        'custom',
        'google/gemma-3-4b-it',
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      );
    });

    // Add custom model ID dispatches add_custom_provider_model
    const customInput = screen.getByLabelText('Custom model ID to add');
    fireEvent.change(customInput, { target: { value: 'nvidia/nemotron-3.5-super' } });
    fireEvent.click(screen.getByRole('button', { name: 'Add custom model' }));
    await waitFor(() => {
      expect(harness.addCustomProviderModel).toHaveBeenCalledWith(
        'custom',
        'nvidia/nemotron-3.5-super',
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      );
    });

    // Remove custom model dispatches remove_custom_provider_model
    fireEvent.click(screen.getByRole('button', { name: 'Remove custom model acme/custom-agent-v1' }));
    await waitFor(() => {
      expect(harness.removeCustomProviderModel).toHaveBeenCalledWith(
        'custom',
        'acme/custom-agent-v1',
        expect.objectContaining({ core_instance_id: 'core-0001' }),
      );
    });
  });
});
