import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import type { Model } from '../../../bridge/bridge';
import { makeBootstrap } from '../../../testing/fixtures';
import { agentStore } from '../agent-store';
import { clearAgentDraft, readAgentDraft } from '../draft-store';
import { AgentComposer } from './AgentComposer';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-w2-composer';
const SESSION_A = 'sess-a';
const SESSION_B = 'sess-b';

const MODELS: Model[] = [
  {
    id: 'openai/gpt-4o',
    display_name: 'GPT-4o',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'none',
      supported_levels: [],
      mandatory: false,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
  {
    id: 'openai/o3',
    display_name: 'o3',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['low', 'medium', 'high'],
      default_level: 'medium',
      mandatory: true,
      supports_custom_passthrough: false,
    },
    supports_vision: false,
  },
  {
    id: 'openai/gpt-5.2',
    display_name: 'GPT-5.2',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh'],
      default_level: 'medium',
      mandatory: false,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
  {
    id: 'anthropic/claude-opus-4-6',
    display_name: 'Claude Opus 4.6',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['low', 'medium', 'high', 'xhigh', 'max'],
      default_level: 'medium',
      mandatory: false,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
  {
    id: 'google/gemini-2.5-pro',
    display_name: 'Gemini 2.5 Pro',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'budget',
      supported_levels: ['none', 'low', 'medium', 'high'],
      default_level: 'medium',
      mandatory: true,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
  {
    id: 'deepseek/deepseek-reasoner',
    display_name: 'DeepSeek R1',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'toggle',
      supported_levels: ['enabled'],
      default_level: 'enabled',
      mandatory: true,
      supports_custom_passthrough: false,
    },
    supports_vision: false,
  },
  {
    id: 'ollama/qwen3:32b',
    display_name: 'Qwen3 32B (Ollama)',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'toggle',
      supported_levels: ['enabled', 'disabled'],
      default_level: 'enabled',
      mandatory: false,
      supports_custom_passthrough: false,
    },
    supports_vision: false,
  },
  {
    id: 'openrouter/custom-thinker',
    display_name: 'OpenRouter Thinker',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['minimal', 'low', 'medium', 'high', 'xhigh'],
      default_level: 'high',
      mandatory: false,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
  {
    id: 'custom/local-endpoint',
    display_name: 'Custom Endpoint',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'none',
      supported_levels: [],
      mandatory: false,
      supports_custom_passthrough: true,
    },
    supports_vision: false,
  },
  {
    id: 'moonshotai/kimi-k3.1-pro',
    display_name: 'Kimi K3.1 Pro (NVIDIA)',
    available: true,
    tool_capability: 'supported',
    reasoning_capability: {
      kind: 'levels',
      supported_levels: ['low', 'medium'],
      default_level: 'medium',
      mandatory: true,
      supports_custom_passthrough: false,
    },
    supports_vision: true,
  },
];

function hydrateWithModel(activeModelId: string, sessionEffortA?: string | null, sessionEffortB?: string | null) {
  agentStore.reset();
  clearAgentDraft(WORKSPACE_ID, SESSION_A, 'main');
  clearAgentDraft(WORKSPACE_ID, SESSION_B, 'main');
  agentStore.hydrate(
    makeBootstrap({
      workspace: {
        id: WORKSPACE_ID,
        core_instance_id: 'core-w2',
        root: 'C:/repo',
        display_name: 'repo',
      },
      models: MODELS,
      active_model_id: activeModelId,
      chat: {
        sessions: [
          {
            session_id: SESSION_A,
            title: 'Session A',
            active: true,
            message_ids: [],
            reasoning_effort: sessionEffortA ?? null,
          },
          {
            session_id: SESSION_B,
            title: 'Session B',
            active: false,
            message_ids: [],
            reasoning_effort: sessionEffortB ?? null,
          },
        ],
        messages: [],
        active_session_id: SESSION_A,
        active_request_id: null,
        active_turn_id: null,
        pending_approval: null,
      },
    }),
  );
}

function makePngBytes(width = 16, height = 12): Uint8Array {
  const bytes = new Uint8Array(24);
  bytes.set([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a], 0);
  const view = new DataView(bytes.buffer);
  view.setUint32(16, width, false);
  view.setUint32(20, height, false);
  return bytes;
}

function makeFakeImageFile(bytes: Uint8Array, name: string, type: string, overrideSize?: number): File {
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
  const file = new File([buffer], name, { type });
  if (overrideSize !== undefined) {
    Object.defineProperty(file, 'size', { value: overrideSize });
  }
  return file;
}

function renderComposer() {
  const snap = agentStore.getSnapshot();
  return render(
    <AgentComposer
      inFlight={false}
      streamingActivityLevel={0}
      permissionMode={snap.permissionMode}
      reasoningEffort={snap.reasoningEffort}
      promptHistory={[]}
    />,
  );
}

describe('AgentComposer W2 — Dynamic Reasoning Effort & Clipboard Image Paste', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    localStorage.clear();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it('hides the effort control completely when kind === none and !supports_custom_passthrough', () => {
    hydrateWithModel('openai/gpt-4o');
    renderComposer();
    expect(screen.queryByTitle(/Reasoning effort|Thinking/i)).toBeNull();
  });

  it('renders a locked "Thinking on" indicator for mandatory toggle models (DeepSeek R1)', () => {
    hydrateWithModel('deepseek/deepseek-reasoner');
    renderComposer();
    const toggle = screen.getByRole('button', { name: 'Thinking on' }) as HTMLButtonElement;
    expect(toggle.disabled).toBe(true);
    expect(toggle.getAttribute('aria-pressed')).toBe('true');
  });

  it('renders an interactive Thinking toggle for optional toggle models (Ollama Qwen3) and dispatches per-session', async () => {
    hydrateWithModel('ollama/qwen3:32b', 'disabled');
    const view = renderComposer();

    const toggle = screen.getByRole('button', { name: 'Thinking' });
    expect(toggle.getAttribute('aria-pressed')).toBe('false');
    fireEvent.click(toggle);

    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          session_id: SESSION_A,
          payload: {
            type: 'set_session_reasoning_effort',
            payload: { session_id: SESSION_A, effort: 'enabled' },
          },
        }),
      });
    });

    const snap = agentStore.getSnapshot();
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={snap.permissionMode}
        reasoningEffort={snap.reasoningEffort}
        promptHistory={[]}
      />,
    );
    expect(screen.getByRole('button', { name: 'Thinking' }).getAttribute('aria-pressed')).toBe('true');
  });

  it('populates exact supported_levels per provider (OpenAI, Anthropic, Gemini Budget, OpenRouter) and hides Off when mandatory', async () => {
    // 1. OpenAI GPT-5.2: includes Off, Minimal, Low, Medium (Default), High, XHigh
    hydrateWithModel('openai/gpt-5.2');
    const view = renderComposer();
    fireEvent.click(screen.getByTitle('Reasoning effort'));
    let menu = screen.getByRole('menu');
    expect(within(menu).getByText('Off')).toBeTruthy();
    expect(within(menu).getByText('Minimal')).toBeTruthy();
    expect(within(menu).getByText('XHigh')).toBeTruthy();
    expect(within(menu).getByText('Default')).toBeTruthy();
    expect(within(menu).queryByText('Standard')).toBeNull();
    fireEvent.click(screen.getByTitle('Reasoning effort'));

    // 2. Anthropic Claude Opus 4.6: omits Off/Minimal, includes Low..Max
    await act(async () => {
      await agentStore.setSelectedModel('anthropic/claude-opus-4-6');
    });
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    fireEvent.click(screen.getByTitle('Reasoning effort'));
    menu = screen.getByRole('menu');
    expect(within(menu).queryByText('Off')).toBeNull();
    expect(within(menu).queryByText('Minimal')).toBeNull();
    expect(within(menu).getByText('Max')).toBeTruthy();
    expect(within(menu).getByText('XHigh')).toBeTruthy();
    fireEvent.click(screen.getByTitle('Reasoning effort'));

    // 3. Gemini 2.5 Pro (budget, mandatory: true): hides Off even if listed in supported_levels
    await act(async () => {
      await agentStore.setSelectedModel('google/gemini-2.5-pro');
    });
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    fireEvent.click(screen.getByTitle('Thinking budget'));
    menu = screen.getByRole('menu');
    expect(within(menu).getByText('Thinking Budget')).toBeTruthy();
    expect(within(menu).queryByText('Off')).toBeNull();
    expect(within(menu).getByText('Low')).toBeTruthy();
    expect(within(menu).getByText('High')).toBeTruthy();
    fireEvent.click(screen.getByTitle('Thinking budget'));

    // 4. OpenRouter model with default_level: high
    await act(async () => {
      await agentStore.setSelectedModel('openrouter/custom-thinker');
    });
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    fireEvent.click(screen.getByTitle('Reasoning effort'));
    menu = screen.getByRole('menu');
    const highItem = within(menu).getByRole('menuitem', { name: /^High\b/i });
    expect(within(highItem).getByText('Default')).toBeTruthy();
  });

  it('persists reasoning effort per session and falls back gracefully on unsupported model switch', async () => {
    hydrateWithModel('openai/gpt-5.2', 'xhigh', 'low');
    const view = renderComposer();
    expect(agentStore.getSnapshot().reasoningEffort).toBe('xhigh');

    // Switch to Session B -> keeps its own 'low' effort
    await act(async () => {
      await agentStore.requestSwitchSession(SESSION_B);
    });
    expect(agentStore.getSnapshot().reasoningEffort).toBe('low');

    // Switch back to Session A -> still 'xhigh'
    await act(async () => {
      await agentStore.requestSwitchSession(SESSION_A);
    });
    expect(agentStore.getSnapshot().reasoningEffort).toBe('xhigh');

    // Switch Session A to o3 (supports only low/medium/high, default medium) -> falls back to medium
    await act(async () => {
      await agentStore.setSelectedModel('openai/o3');
    });
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    expect(agentStore.getSnapshot().reasoningEffort).toBe('medium');
    expect(screen.getByTitle('Reasoning effort').textContent).toContain('Medium');
  });

  it('hides speculative passthrough controls when kind === none and restricts Kimi K3.1 Pro on NVIDIA to genuine levels', async () => {
    hydrateWithModel('custom/local-endpoint', 'xhigh');
    const view = renderComposer();

    // No fake "Reasoning Passthrough" control or freeform custom input when kind === none.
    expect(screen.queryByTitle(/Reasoning effort|Thinking|Custom reasoning passthrough/i)).toBeNull();
    expect(screen.queryByLabelText('Custom reasoning effort')).toBeNull();
    expect(agentStore.getSnapshot().reasoningEffort).toBe('');

    // Switch to NVIDIA Kimi K3.1 Pro: shows only genuine Low / Medium (Default), never High / XHigh / Off.
    await act(async () => {
      await agentStore.setSelectedModel('moonshotai/kimi-k3.1-pro');
    });
    view.rerender(
      <AgentComposer
        inFlight={false}
        streamingActivityLevel={0}
        permissionMode={agentStore.getSnapshot().permissionMode}
        reasoningEffort={agentStore.getSnapshot().reasoningEffort}
        promptHistory={[]}
      />,
    );
    fireEvent.click(screen.getByTitle('Reasoning effort'));
    const menu = screen.getByRole('menu');
    expect(within(menu).getByText('Low')).toBeTruthy();
    expect(within(menu).getByText('Medium')).toBeTruthy();
    expect(within(menu).queryByText('High')).toBeNull();
    expect(within(menu).queryByText('XHigh')).toBeNull();
    expect(within(menu).queryByText('Off')).toBeNull();
    expect(within(menu).queryByLabelText('Custom reasoning effort')).toBeNull();
  });

  it('pastes PNG/JPEG images from clipboard, renders thumbnail chips, avoids localStorage base64, and sends image-only turns', async () => {
    hydrateWithModel('openai/gpt-5.2');
    renderComposer();

    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' });
    const pngFile = makeFakeImageFile(makePngBytes(320, 240), 'screenshot.png', 'image/png');

    await act(async () => {
      fireEvent.paste(textarea, {
        clipboardData: {
          items: [
            {
              kind: 'file',
              type: 'image/png',
              getAsFile: () => pngFile,
            },
          ],
          files: [pngFile],
        },
      });
    });

    await waitFor(() => {
      expect(screen.getByRole('img', { name: 'screenshot.png' })).toBeTruthy();
    });
    expect(screen.getByText(/320×240/)).toBeTruthy();

    // Base64 must stay in memory and NEVER reach localStorage
    const draft = readAgentDraft(WORKSPACE_ID, SESSION_A, 'main');
    expect(draft.images).toHaveLength(1);
    const rawStorage = Object.values(localStorage).join('\n');
    expect(rawStorage).not.toContain(draft.images![0]!.data_base64);

    // Image-only send works without text
    fireEvent.click(screen.getByRole('button', { name: 'Send' }));
    await waitFor(() => {
      expect(invoke).toHaveBeenCalledWith('dispatch_command', {
        envelope: expect.objectContaining({
          payload: {
            type: 'send_agent',
            payload: {
              request_id: expect.any(String),
              request: expect.objectContaining({
                attachments: [
                  expect.objectContaining({
                    kind: 'image',
                    mime_type: 'image/png',
                    name: 'screenshot.png',
                    width: 320,
                    height: 240,
                    data_base64: expect.any(String),
                  }),
                ],
              }),
            },
          },
        }),
      });
    });
  });

  it('rejects unsupported MIME, >5 MB images, and >4 images per message', async () => {
    hydrateWithModel('openai/gpt-5.2');
    renderComposer();
    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' });

    // 1. Unsupported MIME (SVG)
    const svgFile = makeFakeImageFile(new Uint8Array([60, 115, 118, 103, 62]), 'vector.svg', 'image/svg+xml');
    await act(async () => {
      fireEvent.paste(textarea, {
        clipboardData: { items: [{ kind: 'file', type: 'image/svg+xml', getAsFile: () => svgFile }] },
      });
    });
    await waitFor(() => {
      expect(screen.getByRole('alert').textContent).toContain('Unsupported image format');
    });

    // 2. Oversized > 5 MB
    const bigFile = makeFakeImageFile(makePngBytes(), 'huge.png', 'image/png', 6 * 1024 * 1024);
    await act(async () => {
      fireEvent.paste(textarea, {
        clipboardData: { items: [{ kind: 'file', type: 'image/png', getAsFile: () => bigFile }] },
      });
    });
    await waitFor(() => {
      expect(screen.getByRole('alert').textContent).toContain('exceeds the 5 MB limit');
    });

    // 3. > 4 images limit
    const validFiles = [1, 2, 3, 4, 5].map((i) =>
      makeFakeImageFile(makePngBytes(), `img-${i}.png`, 'image/png'),
    );
    await act(async () => {
      fireEvent.paste(textarea, {
        clipboardData: {
          items: validFiles.map((file) => ({
            kind: 'file',
            type: 'image/png',
            getAsFile: () => file,
          })),
        },
      });
    });
    await waitFor(() => {
      expect(screen.getAllByRole('listitem')).toHaveLength(4);
      expect(screen.getByRole('alert').textContent).toContain('Up to 4 images');
    });
  });

  it('shows non-blocking vision warning when active model has supports_vision === false', async () => {
    hydrateWithModel('openai/o3');
    renderComposer();
    const textarea = screen.getByRole('textbox', { name: 'Composer prompt input' });
    const pngFile = makeFakeImageFile(makePngBytes(), 'diagram.png', 'image/png');

    await act(async () => {
      fireEvent.paste(textarea, {
        clipboardData: { items: [{ kind: 'file', type: 'image/png', getAsFile: () => pngFile }] },
      });
    });

    await waitFor(() => {
      expect(screen.getByRole('status').textContent).toContain('does not support vision inputs');
    });
    const sendBtn = screen.getByRole('button', { name: 'Send' }) as HTMLButtonElement;
    expect(sendBtn.disabled).toBe(false);
  });
});
