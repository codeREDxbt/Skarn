// Keymap conflict coverage: the settings panel warns before it persists a
// rebind that would collide with a fixed chord or another rebindable one.
import { describe, expect, it } from 'vitest';
import { buildCommandList, validateKeymapConflicts } from './commands';
import { makeBootstrap } from '../../testing/fixtures';

const SETTINGS = makeBootstrap().settings;

describe('validateKeymapConflicts', () => {
  it('keeps every default chord unique across both editor and agents scopes', () => {
    for (const scope of ['editor', 'agents'] as const) {
      const shortcuts = buildCommandList(SETTINGS, scope)
        .map((command) => command.shortcut)
        .filter((shortcut): shortcut is string => shortcut !== null);
      expect(new Set(shortcuts).size).toBe(shortcuts.length);
      expect(validateKeymapConflicts(SETTINGS, scope)).toEqual([]);
    }
    expect(validateKeymapConflicts(SETTINGS)).toEqual([]);
  });

  it('allows matching chords in distinct scopes (e.g. Ctrl+J editor bottom dock vs agents quick terminal)', () => {
    const editorShortcuts = new Map(buildCommandList(SETTINGS, 'editor').map((c) => [c.id, c.shortcut]));
    const agentsShortcuts = new Map(buildCommandList(SETTINGS, 'agents').map((c) => [c.id, c.shortcut]));
    expect(editorShortcuts.get('skarn.toggleBottomDock')).toBe('Ctrl+J');
    expect(agentsShortcuts.get('skarn.agentsToggleTerminal')).toBe('Ctrl+J');
    expect(validateKeymapConflicts(SETTINGS)).toEqual([]);
  });

  it('detects when a global rebind collides inside the agents scope', () => {
    const conflicts = validateKeymapConflicts({ ...SETTINGS, keybind_command_palette: 'Ctrl+O' }, 'agents');
    expect(conflicts).toHaveLength(1);
    expect(conflicts[0].shortcut).toBe('Ctrl+O');
    expect(conflicts[0].commands.map((c) => c.id)).toEqual([
      'skarn.agentsCycleDensity',
      'skarn.openCommandPalette',
    ]);
  });

  it('reports a rebind that collides with a fixed chord', () => {
    expect(validateKeymapConflicts({ ...SETTINGS, keybind_save: 'Ctrl+B' })).toEqual([
      {
        shortcut: 'Ctrl+B',
        commands: [
          { id: 'skarn.togglePrimarySidebar', title: 'Toggle Primary Sidebar' },
          { id: 'skarn.fileSave', title: 'Save' },
        ],
      },
    ]);
  });

  it('reports two rebindable commands sharing one chord', () => {
    const conflicts = validateKeymapConflicts({
      ...SETTINGS,
      keybind_command_palette: 'Ctrl+P',
    });
    expect(conflicts).toHaveLength(1);
    expect(conflicts[0].shortcut).toBe('Ctrl+P');
    expect(conflicts[0].commands.map((command) => command.id)).toEqual([
      'skarn.openCommandPalette',
      'skarn.editFindInFiles',
    ]);
  });

  it('ignores commands without a shortcut', () => {
    const conflicts = validateKeymapConflicts(SETTINGS);
    const unbound = buildCommandList(SETTINGS).filter((command) => command.shortcut === null);
    expect(unbound.length).toBeGreaterThan(0);
    expect(conflicts.some((conflict) => conflict.shortcut === '')).toBe(false);
  });
});