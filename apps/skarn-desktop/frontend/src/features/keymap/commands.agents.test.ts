import { describe, expect, it, vi } from 'vitest';
import { buildCommandList, normalizeCommandId, resolveKeymap, runCommandAction } from './commands';
import { parseKeybind } from './keybind';

describe('Agents command scope', () => {
  it('uses the requested global chord and preserves editor sidebar binding', () => {
    const editor = resolveKeymap(null);
    expect(editor.get('skarn.openAgentsWindow')).toEqual(parseKeybind('Ctrl+Shift+Alt+A'));
    expect(editor.get('skarn.toggleAgentDock')).toEqual(parseKeybind('Ctrl+L'));
    expect(editor.has('skarn.agentsNewSession')).toBe(false);
    expect(editor.get('skarn.togglePrimarySidebar')).toEqual(parseKeybind('Ctrl+B'));
  });

  it('keeps editor commands out of the focused Agents palette', () => {
    const commands = buildCommandList(null, 'agents');
    const ids = commands.map((command) => command.id);
    expect(ids).toContain('skarn.agentsNewSession');
    expect(ids).toContain('skarn.agentsShowFiles');
    expect(ids).toContain('skarn.agentsShowChanges');
    expect(ids).toContain('skarn.agentsReturnEditor');
    expect(ids).not.toContain('skarn.fileSave');
    expect(ids).not.toContain('skarn.toggleAgentDock');
    const shortcuts = commands.flatMap((command) => command.shortcut ? [command.shortcut] : []);
    expect(new Set(shortcuts).size).toBe(shortcuts.length);
    expect(resolveKeymap(null, 'agents').get('skarn.agentsNewSession')).toEqual(parseKeybind('Ctrl+N'));
  });

  it('routes Agents actions without mutating editor surfaces', () => {
    const agentsCommand = vi.fn();
    const toggle = vi.fn();
    runCommandAction('skarn.agentsShowChanges', {
      layout: () => null, toggle, saveLayout: vi.fn(), openPalette: vi.fn(), agentsCommand,
    });
    expect(agentsCommand).toHaveBeenCalledWith('show-changes');
    expect(toggle).not.toHaveBeenCalled();
  });

  it('keeps legacy selora.* command IDs compatible on read', () => { // skarn-v1-migration-compat
    expect(normalizeCommandId('selora.showFiles')).toBe('skarn.showFiles'); // skarn-v1-migration-compat
    const agentsCommand = vi.fn();
    runCommandAction('selora.agentsShowChanges', { // skarn-v1-migration-compat
      layout: () => null, toggle: vi.fn(), saveLayout: vi.fn(), openPalette: vi.fn(), agentsCommand,
    });
    expect(agentsCommand).toHaveBeenCalledWith('show-changes');
  });
});
