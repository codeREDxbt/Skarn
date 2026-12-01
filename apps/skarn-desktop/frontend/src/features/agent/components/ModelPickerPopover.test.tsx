import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import type { BootstrapState, Model } from '../../../bridge/bridge';
import { makeBootstrap, makeEvent } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import { getAppSnapshot, startApp } from '../../../app/app-store';
import { AgentComposer } from './AgentComposer';
import { ModelPickerPopover } from './ModelPickerPopover';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn().mockResolvedValue(() => {}),
}));

const WORKSPACE = {
  id: 'ws-m2-picker',
  core_instance_id: 'core-m2',
  root: 'C:/repo',
  display_name: 'repo',
};

const NIM_MODELS: Model[] = [
  {
    id: 'google/gemma-3-4b-it',
    display_name: 'google/gemma-3-4b-it',
    available: true,
    tool_capability: 'unknown',
    tool_support_status: 'unverified',
    model_category: 'chat',
    context_window: 128_000,
    supports_vision: true,
    reasoning_capability: {
      kind: 'none',
      supported_levels: [],
      mandatory: false,
      supports_custom_passthrough: false,
    },
  },
  {
    id: 'minimaxai/minimax-m3.1-flash',
    display_name: 'minimaxai/minimax-m3.1-flash',
    available: true,
    tool_capability: 'supported',
    tool_support_status: 'verified',
    model_category: 'chat',
    context_window: 256_000,
    supports_vision: false,
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['low', 'medium', 'high'],
      default_level: 'medium',
      mandatory: false,
      supports_custom_passthrough: false,
    },
  },
  {
    id: 'mistralai/mistral-large-4-1t-a52b',
    display_name: 'Mistral Large 4',
    available: true,
    tool_capability: 'unsupported',
    tool_support_status: 'unsupported',
    model_category: 'chat',
    context_window: 131_072,
    supports_vision: false,
    reasoning_capability: {
      kind: 'none',
      supported_levels: [],
      mandatory: false,
      supports_custom_passthrough: false,
    },
  },
];

function makeNimBootstrap(overrides: Partial<BootstrapState> = {}): BootstrapState {
  return makeBootstrap({
    core_instance_id: 'core-m2',
    snapshot_sequence: 10,
    workspace: WORKSPACE,
    connection: 'connected',
    active_provider_id: 'custom',
    models: NIM_MODELS,
    discovered_models: NIM_MODELS,
    active_model_id: 'google/gemma-3-4b-it',
    chat: {
      sessions: [{ session_id: 'sess-m2', title: 'M2 Session', active: true, message_ids: [] }],
      messages: [],
      active_session_id: 'sess-m2',
      active_request_id: null,
      active_turn_id: null,
      pending_approval: null,
    },
    ...overrides,
  });
}

describe('ModelPickerPopover & Model Selection Snap-Back Prevention (Card M2)', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    agentStore.reset();
    localStorage.clear();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('never renders literal [Tools unverified] bracket strings and renders accurate capability pills', async () => {
    const onProbeModel = vi.fn().mockResolvedValue({ acknowledged: true });
    render(
      <ModelPickerPopover
        models={NIM_MODELS}
        selectedModelId="minimaxai/minimax-m3.1-flash"
        activeProviderId="custom"
        envelopeContext={{
          core_instance_id: 'core-m2',
          workspace_id: WORKSPACE.id,
          session_id: null,
        }}
        onSelectModel={vi.fn()}
        onClose={vi.fn()}
        onProbeModel={onProbeModel}
      />,
    );

    expect(screen.queryByText(/\[Tools unverified\]/i)).toBeNull();

    // Verified model pill
    const minimaxRow = document.querySelector(
      '[data-model-id="minimaxai/minimax-m3.1-flash"]',
    ) as HTMLElement;
    expect(within(minimaxRow).getByText('Tools')).toBeTruthy();
    expect(within(minimaxRow).getByText('Reasoning')).toBeTruthy();
    expect(within(minimaxRow).getByText('256K')).toBeTruthy();
    expect(within(minimaxRow).queryByText('Vision')).toBeNull();

    // Unverified model pill + Probe action
    const gemmaRow = document.querySelector('[data-model-id="google/gemma-3-4b-it"]') as HTMLElement;
    expect(within(gemmaRow).getByText('Tools ?')).toBeTruthy();
    expect(within(gemmaRow).getByText('Vision')).toBeTruthy();
    expect(within(gemmaRow).getByText('128K')).toBeTruthy();

    fireEvent.click(within(gemmaRow).getByRole('button', { name: 'Probe tool support for google/gemma-3-4b-it' }));
    await waitFor(() => {
      expect(onProbeModel).toHaveBeenCalledWith('custom', 'google/gemma-3-4b-it');
    });

    // Unsupported model pill
    const mistralRow = document.querySelector(
      '[data-model-id="mistralai/mistral-large-4-1t-a52b"]',
    ) as HTMLElement;
    expect(within(mistralRow).getByText('No tools')).toBeTruthy();
    const mistralBtn = within(mistralRow).getByRole('menuitem') as HTMLButtonElement;
    expect(mistralBtn.disabled).toBe(true);
  });

  it('switches from google/gemma-3-4b-it to minimaxai/minimax-m3.1-flash on custom provider without snapping back on interleaved BootstrapState or mislabeling GOOGLE', async () => {
    const initialBoot = makeNimBootstrap({ snapshot_sequence: 10 });
    vi.mocked(invoke).mockImplementation(async (cmd) => {
      if (cmd === 'get_bootstrap_state') return initialBoot;
      if (cmd === 'get_events_after') return [];
      return { acknowledged: true };
    });

    await startApp();
    // Ensure fresh hydration for this test case
    act(() => {
      agentStore.hydrate(initialBoot);
    });

    const setModelSpy = vi.spyOn(agentStore, 'setSelectedModel');

    render(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode="ask_before_changes"
        reasoningEffort="medium"
        promptHistory={[]}
      />,
    );

    // Open model picker
    fireEvent.click(screen.getByTitle('Active Model: click to switch or search'));
    const menu = screen.getByRole('menu', { name: 'Active Model' });

    // Never infer GOOGLE vs PROVIDER from model ID prefixes on a custom provider
    expect(within(menu).queryByText(/^GOOGLE$/i)).toBeNull();
    expect(within(menu).queryByText(/^PROVIDER$/i)).toBeNull();
    expect(within(menu).getByText('Custom')).toBeTruthy();

    // Long slugs stay single-line truncated on Row 1 while pills live in Row 2
    const minimaxRow = menu.querySelector(
      '[data-model-id="minimaxai/minimax-m3.1-flash"]',
    ) as HTMLElement;
    const mistralRow = menu.querySelector(
      '[data-model-id="mistralai/mistral-large-4-1t-a52b"]',
    ) as HTMLElement;
    expect(minimaxRow.querySelector('.model-picker-title')).toBeTruthy();
    expect(minimaxRow.querySelector('.model-picker-pills')).toBeTruthy();
    expect(mistralRow.querySelector('.model-picker-title')?.textContent).toContain(
      'mistralai/mistral-large-4-1t-a52b',
    );
    expect(mistralRow.querySelector('.model-picker-pills')).toBeTruthy();

    // Switch to minimaxai/minimax-m3.1-flash
    const minimaxSelect = within(minimaxRow).getByRole('menuitem');
    fireEvent.click(minimaxSelect);

    await waitFor(() => {
      expect(setModelSpy).toHaveBeenCalledWith('minimaxai/minimax-m3.1-flash');
    });
    expect(agentStore.getSnapshot().selectedModel).toBe('minimaxai/minimax-m3.1-flash');
    expect(screen.getByTitle('Active Model: click to switch or search').textContent).toContain(
      'minimaxai/minimax-m3.1-flash',
    );

    // Simulate an older/interleaved BootstrapState AND ModelsChanged arriving with old active_model_id
    act(() => {
      agentStore.hydrate(
        makeNimBootstrap({
          snapshot_sequence: 8,
          active_model_id: 'google/gemma-3-4b-it',
        }),
      );
      agentStore.hydrate(
        makeNimBootstrap({
          snapshot_sequence: 10,
          active_model_id: 'google/gemma-3-4b-it',
        }),
      );
      agentStore.setAvailableModels(NIM_MODELS, 'google/gemma-3-4b-it');
    });

    // Must NOT snap back to google/gemma-3-4b-it
    expect(agentStore.getSnapshot().selectedModel).toBe('minimaxai/minimax-m3.1-flash');
    expect(screen.getByTitle('Active Model: click to switch or search').textContent).toContain(
      'minimaxai/minimax-m3.1-flash',
    );
    expect(getAppSnapshot().phase).toBe('ready');
    // Touch makeEvent import cleanly to verify event shape compatibility
    const evt = makeEvent(1, {
      type: 'models_changed',
      payload: {
        models: NIM_MODELS,
        discovered_models: NIM_MODELS,
        active_model_id: 'minimaxai/minimax-m3.1-flash',
      },
    });
    expect(evt.payload.type).toBe('models_changed');
  });

  it('dispatches probe_model_tool_support via bridge and surfaces local_only_blocked / model_capability_unknown calmly', async () => {
    vi.mocked(invoke).mockRejectedValueOnce({
      code: 'local_only_blocked',
      message: 'Blocked by local_only privacy mode.',
      retryable: false,
    });

    render(
      <ModelPickerPopover
        models={NIM_MODELS}
        selectedModelId="minimaxai/minimax-m3.1-flash"
        activeProviderId="custom"
        envelopeContext={{
          core_instance_id: 'core-m2',
          workspace_id: WORKSPACE.id,
          session_id: null,
        }}
        onSelectModel={vi.fn()}
        onClose={vi.fn()}
      />,
    );

    fireEvent.click(
      screen.getByRole('button', { name: 'Probe tool support for google/gemma-3-4b-it' }),
    );

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: {
            type: 'probe_model_tool_support',
            payload: {
              provider_id: 'custom',
              model_id: 'google/gemma-3-4b-it',
            },
          },
        }),
      });
    });

    await waitFor(() => {
      expect(screen.getByRole('status').textContent).toContain(
        'Local-Only privacy mode',
      );
    });

    vi.mocked(invoke).mockRejectedValueOnce({
      code: 'model_capability_unknown',
      message: 'Provider omitted tool_calls field in probe response.',
      retryable: true,
    });

    fireEvent.click(
      screen.getByRole('button', { name: 'Probe tool support for google/gemma-3-4b-it' }),
    );

    await waitFor(() => {
      expect(screen.getByRole('status').textContent).toContain(
        'Provider omitted tool_calls field in probe response.',
      );
    });
  });
});
