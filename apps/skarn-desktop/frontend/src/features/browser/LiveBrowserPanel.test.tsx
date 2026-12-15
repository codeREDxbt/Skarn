import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { makeBootstrap } from '../../testing/fixtures';
import { getAppSnapshot } from '../../app/app-store';
import { TitleBar } from '../../layout/TitleBar';
import { agentStore } from '../agent/agent-store';
import { clearAgentDraft } from '../agent/draft-store';
import { AgentComposer } from '../agent/components/AgentComposer';
import { LiveBrowserPanel } from './LiveBrowserPanel';
import { liveBrowserStore } from './live-browser-store';

vi.mock('@tauri-apps/api/core', () => ({
  invoke: vi.fn(),
}));

const WORKSPACE_ID = 'ws-browser-test';
const SESSION_ID = 'sess-browser-test';

function setupWorkspace(localOnly: boolean) {
  const bootstrap = makeBootstrap({
    workspace: {
      id: WORKSPACE_ID,
      core_instance_id: 'core-0001',
      root: 'C:/repo',
      display_name: 'repo',
    },
    models: [{ id: 'gpt-4o', display_name: 'GPT-4o', available: true, tool_capability: 'supported' }],
    active_model_id: 'gpt-4o',
    settings: {
      reduced_motion: false,
      theme: 'dark',
      keybind_command_palette: 'Ctrl+Shift+P',
      keybind_toggle_chat: 'Ctrl+L',
      keybind_fuzzy_find: 'Ctrl+P',
      keybind_save: 'Ctrl+S',
      editor_font_size: 14,
      editor_tab_size: 4,
      editor_word_wrap: false,
      local_only: localOnly,
      effective_local_only: localOnly,
    },
    chat: {
      sessions: [{ session_id: SESSION_ID, title: 'Browser Session', active: true, message_ids: [] }],
      messages: [],
      active_session_id: SESSION_ID,
      active_request_id: null,
      active_turn_id: null,
      pending_approval: null,
    },
  });
  const appSnap = getAppSnapshot();
  appSnap.bootstrap = bootstrap;
  agentStore.reset();
  clearAgentDraft(WORKSPACE_ID, SESSION_ID, 'main');
  agentStore.hydrate(bootstrap);
  return bootstrap;
}

describe('TitleBar Browser Trigger & Skarn LiveBrowserPanel', () => {
  let prevBootstrap: ReturnType<typeof getAppSnapshot>['bootstrap'];

  beforeEach(() => {
    prevBootstrap = getAppSnapshot().bootstrap;
    vi.clearAllMocks();
    vi.mocked(invoke).mockResolvedValue({ acknowledged: true });
    localStorage.clear();
    liveBrowserStore.reset();
  });

  afterEach(() => {
    getAppSnapshot().bootstrap = prevBootstrap;
    liveBrowserStore.reset();
    agentStore.reset();
    vi.restoreAllMocks();
  });

  it('replaces fake Earth companion with machined Browser GlobeGlyph button and Pyrite session indicator', () => {
    const bootstrap = setupWorkspace(false);
    const { container } = render(
      <TitleBar
        commands={[]}
        onRunCommand={() => undefined}
        bootstrap={bootstrap}
        viewMode="split"
        onToggleBrowser={() => liveBrowserStore.toggleOpen()}
      />,
    );

    expect(screen.queryByText('Earth')).toBeNull();
    const browserBtn = screen.getByRole('button', { name: 'Toggle Live Browser' });
    expect(browserBtn).toBeTruthy();
    expect(browserBtn.getAttribute('aria-label')).toBe('Toggle Live Browser');
    expect(browserBtn.textContent).toBe('');
    expect(container.querySelector('.titlebar-browser-btn svg')).not.toBeNull();
    expect(container.querySelector('.titlebar-browser-dot')).toBeNull();

    fireEvent.click(browserBtn);
    expect(liveBrowserStore.getSnapshot().open).toBe(true);
    expect(container.querySelector('.titlebar-browser-dot')).not.toBeNull();
  });

  it('enforces per-port localhost isolation (5173 vs 8080) and strict local_only blocking for remote URLs', () => {
    setupWorkspace(true);
    liveBrowserStore.setOpen(true);

    const { container } = render(<LiveBrowserPanel />);

    const urlInput = screen.getByRole('textbox', { name: 'Preview URL' });
    const form = urlInput.closest('form')!;

    // 1. Remote URL blocked cleanly while local_only is enabled
    fireEvent.change(urlInput, { target: { value: 'https://example.com' } });
    fireEvent.submit(form);

    expect(screen.getByRole('alert')).toBeTruthy();
    expect(screen.getByText('Local-only mode')).toBeTruthy();
    expect(container.querySelector('iframe')).toBeNull();

    // 2. Localhost :5173 asks for explicit approval first
    fireEvent.change(urlInput, { target: { value: 'http://localhost:5173' } });
    fireEvent.submit(form);

    const approve5173 = screen.getByRole('region', { name: 'Approve preview origin' });
    expect(within(approve5173).getByText('http://localhost:5173')).toBeTruthy();
    expect(container.querySelector('iframe')).toBeNull();

    fireEvent.click(screen.getByRole('button', { name: /Approve & Load/i }));
    const frame5173 = container.querySelector('iframe');
    expect(frame5173).not.toBeNull();
    expect(frame5173?.getAttribute('src')).toBe('http://localhost:5173/');

    // 3. Navigating to localhost:8080 MUST NOT auto-approve from :5173!
    fireEvent.change(urlInput, { target: { value: 'http://localhost:8080' } });
    fireEvent.submit(form);

    const approve8080 = screen.getByRole('region', { name: 'Approve preview origin' });
    expect(within(approve8080).getByText('http://localhost:8080')).toBeTruthy();
    expect(container.querySelector('iframe')?.getAttribute('src')).not.toBe('http://localhost:8080/');
  });

  it('switches viewport presets with tabular-nums dimensions and bridges captured errors/context to AgentComposer', async () => {
    setupWorkspace(false);
    act(() => {
      liveBrowserStore.navigate('http://localhost:5173', false);
      liveBrowserStore.approvePending(false);
      liveBrowserStore.pushConsoleEntry({
        level: 'error',
        message: 'Uncaught TypeError: Cannot read properties of undefined',
        source: 'src/App.tsx',
        line: 42,
        origin: 'http://localhost:5173',
      });
    });

    const { container } = render(
      <>
        <LiveBrowserPanel />
        <AgentComposer
          inFlight={false}
          streamingActivityLevel={0}
          permissionMode={agentStore.getSnapshot().permissionMode}
          reasoningEffort="standard"
          promptHistory={[]}
        />
      </>,
    );

    // Viewport switcher: Mobile 390px
    fireEvent.click(screen.getByRole('button', { name: /Mobile/i }));
    expect(container.querySelector('.live-browser-frame-shell.viewport-mobile')).not.toBeNull();
    expect(screen.getByText(/Mobile · 390px/)).toBeTruthy();

    // Expand Console drawer and inspect error row
    fireEvent.click(screen.getByRole('button', { name: /Console/i }));
    expect(screen.getByText(/Uncaught TypeError/)).toBeTruthy();

    // Send errors to Agent inserts console mention chip and error-diagnosis prompt
    fireEvent.click(screen.getByRole('button', { name: 'Send errors to Agent' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: /Remove mention console/i })).toBeTruthy();
    });
    const composerInput = screen.getByRole('textbox', { name: 'Composer prompt input' }) as HTMLTextAreaElement;
    expect(composerInput.value).toContain('Diagnose and fix');

    // Attach to Chat also adds live @browser mention chip
    fireEvent.click(screen.getByRole('button', { name: 'Attach to Chat' }));
    await waitFor(() => {
      expect(screen.getByRole('button', { name: 'Remove mention localhost:5173' })).toBeTruthy();
    });
  });
});
