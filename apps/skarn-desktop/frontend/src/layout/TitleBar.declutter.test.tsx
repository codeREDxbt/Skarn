import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { makeBootstrap } from '../testing/fixtures';
import { TitleBar } from './TitleBar';
import { AgentsWorkspaceHeader } from '../features/agents-workspace/AgentsWorkspaceHeader';
import { AgentDock } from './AgentDock';
import { agentStore } from '../features/agent/agent-store';

afterEach(cleanup);

describe('Calm 3-zone titlebars & decluttered AgentDock header', () => {
  it('renders Code Editor TitleBar with 3 zones, zero inline shortcut keycaps, layout dropdown, and single Agents button', () => {
    const onRunCommand = vi.fn();
    const onSelectViewMode = vi.fn();
    const bootstrap = makeBootstrap({
      workspace: { id: 'ws-tb', core_instance_id: 'core-1', root: 'C:/repo', display_name: 'Skarn' },
    });

    const { container } = render(
      <TitleBar
        commands={[]}
        onRunCommand={onRunCommand}
        viewMode="split"
        onSelectViewMode={onSelectViewMode}
        bootstrap={bootstrap}
      />,
    );

    // 3-zone architecture + drag region
    const header = container.querySelector('header.titlebar');
    expect(header?.hasAttribute('data-tauri-drag-region')).toBe(true);
    expect(container.querySelector('.titlebar-left')).toBeTruthy();
    expect(container.querySelector('.titlebar-center')).toBeTruthy();
    expect(container.querySelector('.titlebar-right')).toBeTruthy();
    expect(container.querySelector('.titlebar-divider')).toBeTruthy();

    // No inline keycap badges or search input box in titlebar
    expect(container.querySelector('.titlebar-search-kbd')).toBeNull();
    expect(container.querySelector('.titlebar-search-trigger')).toBeNull();

    // Utility ghost icon buttons
    fireEvent.click(screen.getByRole('button', { name: 'Toggle Primary Sidebar' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.togglePrimarySidebar');

    fireEvent.click(screen.getByRole('button', { name: 'Open Command Palette' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.openCommandPalette');

    fireEvent.click(screen.getByRole('button', { name: 'Toggle Terminal' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.toggleBottomDock');

    fireEvent.click(screen.getByRole('button', { name: 'Toggle Agent Dock' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.toggleAgentDock');

    fireEvent.click(screen.getByRole('button', { name: 'Open Settings' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.showSettings');

    fireEvent.click(screen.getByRole('button', { name: 'Open Agents Window' }));
    expect(onRunCommand).toHaveBeenCalledWith('skarn.openAgentsWindow');

    // View mode dropdown
    fireEvent.click(screen.getByRole('button', { name: 'Workbench view: Split' }));
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Agent' }));
    expect(onSelectViewMode).toHaveBeenCalledWith('agent');
  });

  it('renders Standalone AgentsWorkspaceHeader with 3 zones, borderless title, and Transcript view dropdown with Ctrl+O inside menu', () => {
    const onSetDensity = vi.fn();
    const onOpenEditor = vi.fn();
    const bootstrap = makeBootstrap({
      workspace: { id: 'ws-ag', core_instance_id: 'core-1', root: 'C:/repo', display_name: 'repo' },
      git: { branch: 'feat/clean', changed_paths: [], staged_paths: [] },
    });

    const { container } = render(
      <AgentsWorkspaceHeader
        bootstrap={bootstrap}
        title="Refactor decision routing cleanly"
        canGoBack={true}
        canGoForward={false}
        navigationOpen={true}
        contextOpen={true}
        transcriptDensity="normal"
        terminalOpen={false}
        onBack={vi.fn()}
        onForward={vi.fn()}
        onToggleNavigation={vi.fn()}
        onToggleContext={vi.fn()}
        onSetDensity={onSetDensity}
        onToggleTerminal={vi.fn()}
        onOpenPalette={vi.fn()}
        onOpenSettings={vi.fn()}
        onOpenEditor={onOpenEditor}
      />,
    );

    // Zero inline keycaps or duplicated branch/workspace pills
    expect(container.querySelector('.agents-workspace__header-kbd')).toBeNull();
    expect(container.querySelector('.agents-workspace__branch')).toBeNull();
    expect(container.querySelector('.agents-workspace__workspace')).toBeNull();
    expect(container.querySelector('.titlebar-divider')).toBeTruthy();

    // Borderless full-title tooltip
    const titleEl = container.querySelector('.agents-workspace__header-title');
    expect(titleEl?.textContent).toBe('Refactor decision routing cleanly');
    expect(titleEl?.getAttribute('title')).toBe('Refactor decision routing cleanly');

    // Transcript view dropdown shows Normal and puts Ctrl+O inside menu
    const trigger = screen.getByRole('button', { name: 'Transcript view: Normal' });
    expect(trigger.getAttribute('title')).toBe('Transcript view (Ctrl+O)');
    fireEvent.click(trigger);

    const menu = screen.getByRole('menu', { name: 'Transcript view' });
    expect(menu.textContent).toContain('Ctrl+O');
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Thinking' }));
    expect(onSetDensity).toHaveBeenCalledWith('thinking');

    fireEvent.click(screen.getByRole('button', { name: 'Open Editor' }));
    expect(onOpenEditor).toHaveBeenCalledOnce();
  });

  it('renders decluttered AgentDock header with Transcript view dropdown', () => {
    agentStore.reset();
    agentStore.hydrate(makeBootstrap());
    render(<AgentDock />);

    const trigger = screen.getByRole('button', { name: 'Transcript view: Normal' });
    expect(trigger).toBeTruthy();
    fireEvent.click(trigger);
    expect(screen.getByRole('menu', { name: 'Transcript view' })).toBeTruthy();
    fireEvent.click(screen.getByRole('menuitemradio', { name: 'Verbose' }));
    expect(screen.getByRole('button', { name: 'Transcript view: Verbose' })).toBeTruthy();
  });
});
