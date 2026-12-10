import { beforeEach, describe, expect, it, vi } from 'vitest';
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import { makeBootstrap } from '../../testing/fixtures';

const harness = vi.hoisted(() => ({
  setStartupMode: vi.fn(),
  setKeepRunningInTray: vi.fn(),
  updateSettings: vi.fn(),
}));

vi.mock('../../bridge/bridge', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../../bridge/bridge')>()),
  setStartupMode: harness.setStartupMode,
  setKeepRunningInTray: harness.setKeepRunningInTray,
  updateSettings: harness.updateSettings,
}));

import { SettingsDialog } from '../../components/SettingsDialog';

describe('SettingsModal General startup surface & tray persistence', () => {
  beforeEach(() => {
    vi.clearAllMocks();
    harness.setStartupMode.mockResolvedValue(undefined);
    harness.setKeepRunningInTray.mockResolvedValue(undefined);
    harness.updateSettings.mockResolvedValue(undefined);
  });

  it('dispatches set_startup_mode for all three startup surfaces and set_keep_running_in_tray on toggle', async () => {
    const bootstrap = makeBootstrap({
      startup_mode: 'editor_split',
      last_active_surface: 'editor',
      keep_running_in_tray: false,
    });

    render(<SettingsDialog open bootstrap={bootstrap} onClose={vi.fn()} />);

    fireEvent.click(screen.getByRole('button', { name: 'General' }));
    expect(screen.getByTestId('startup-surface-card')).toBeTruthy();
    expect(screen.getByTestId('tray-persistence-card')).toBeTruthy();

    const agentsBtn = screen.getByRole('button', { name: 'Agents Window' });
    const editorBtn = screen.getByRole('button', { name: 'Code Editor' });
    const restoreBtn = screen.getByRole('button', { name: 'Restore Last' });
    expect(editorBtn.getAttribute('aria-pressed')).toBe('true');

    fireEvent.click(agentsBtn);
    await waitFor(() =>
      expect(harness.setStartupMode).toHaveBeenCalledWith(
        'agents_standalone',
        expect.objectContaining({ core_instance_id: 'core-0001', session_id: null }),
      ),
    );
    expect(agentsBtn.getAttribute('aria-pressed')).toBe('true');

    fireEvent.click(restoreBtn);
    await waitFor(() =>
      expect(harness.setStartupMode).toHaveBeenCalledWith(
        'restore_last',
        expect.objectContaining({ core_instance_id: 'core-0001', session_id: null }),
      ),
    );

    fireEvent.click(editorBtn);
    await waitFor(() =>
      expect(harness.setStartupMode).toHaveBeenCalledWith(
        'editor_split',
        expect.objectContaining({ core_instance_id: 'core-0001', session_id: null }),
      ),
    );

    const trayToggle = screen.getByLabelText('Keep Skarn running in system tray') as HTMLInputElement;
    expect(trayToggle.checked).toBe(false);

    fireEvent.click(trayToggle);
    await waitFor(() =>
      expect(harness.setKeepRunningInTray).toHaveBeenCalledWith(
        true,
        expect.objectContaining({ core_instance_id: 'core-0001', session_id: null }),
      ),
    );
    expect(trayToggle.checked).toBe(true);

    fireEvent.click(trayToggle);
    await waitFor(() =>
      expect(harness.setKeepRunningInTray).toHaveBeenCalledWith(
        false,
        expect.objectContaining({ core_instance_id: 'core-0001', session_id: null }),
      ),
    );
    expect(trayToggle.checked).toBe(false);
  });
});
