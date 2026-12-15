import { cleanup, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { ContextWindowUsageDto } from '../../../bridge/bridge';
import { ContextWindowIndicator } from './ContextWindowIndicator';

function makeUsage(overrides: Partial<ContextWindowUsageDto> = {}): ContextWindowUsageDto {
  return {
    used_tokens: 68_400,
    context_window: 200_000,
    compaction_threshold_ratio: 0.85,
    system_and_tools_tokens: 4_200,
    messages_tokens: 61_000,
    attachments_tokens: 3_200,
    is_estimated: false,
    ...overrides,
  };
}

describe('ContextWindowIndicator', () => {
  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
  });

  it('transitions semantic mineral tones at <70%, 70-84%, and >=85%', () => {
    const view = render(<ContextWindowIndicator usage={makeUsage({ used_tokens: 68_400 })} modelLabel="claude-sonnet-4" />);
    let trigger = screen.getByTestId('context-window-trigger');
    expect(trigger.getAttribute('data-tone')).toBe('neutral');
    expect(trigger.textContent).toContain('34%');

    view.rerender(<ContextWindowIndicator usage={makeUsage({ used_tokens: 150_000 })} modelLabel="claude-sonnet-4" />);
    trigger = screen.getByTestId('context-window-trigger');
    expect(trigger.getAttribute('data-tone')).toBe('warn');
    expect(trigger.textContent).toContain('75%');

    view.rerender(<ContextWindowIndicator usage={makeUsage({ used_tokens: 170_000 })} modelLabel="claude-sonnet-4" />);
    trigger = screen.getByTestId('context-window-trigger');
    expect(trigger.getAttribute('data-tone')).toBe('danger');
    expect(trigger.textContent).toContain('85%');
  });

  it('renders formatted breakdown rows with ~ prefix when estimated and dispatches compaction on click', async () => {
    const onCompact = vi.fn().mockResolvedValue(undefined);
    render(
      <ContextWindowIndicator
        usage={makeUsage({ is_estimated: true })}
        modelLabel="anthropic/claude-sonnet-4"
        onCompact={onCompact}
      />,
    );

    fireEvent.click(screen.getByTestId('context-window-trigger'));
    const dialog = screen.getByTestId('context-window-popover');
    expect(within(dialog).getByText('Context Window')).toBeTruthy();
    expect(within(dialog).getByTestId('context-popover-count').textContent).toBe('~68.4k / 200k · 34.2%');
    expect(within(dialog).getByText('anthropic/claude-sonnet-4')).toBeTruthy();
    expect(within(dialog).getByText('System & tools')).toBeTruthy();
    expect(within(dialog).getByText('4.2k')).toBeTruthy();
    expect(within(dialog).getByText('Messages')).toBeTruthy();
    expect(within(dialog).getByText('61k')).toBeTruthy();
    expect(within(dialog).getByText('Attachments')).toBeTruthy();
    expect(within(dialog).getByText('3.2k')).toBeTruthy();
    expect(within(dialog).getByText('Auto-compact buffer')).toBeTruthy();
    expect(within(dialog).getByText('30k')).toBeTruthy();
    expect(within(dialog).getByText('Free space')).toBeTruthy();
    expect(within(dialog).getByText('132k')).toBeTruthy();
    expect(within(dialog).getByText('Auto-compacts at 85%')).toBeTruthy();

    const compactBtn = within(dialog).getByRole('button', { name: 'Compact context' });
    expect((compactBtn as HTMLButtonElement).disabled).toBe(false);
    fireEvent.click(compactBtn);
    await waitFor(() => expect(onCompact).toHaveBeenCalledTimes(1));
  });

  it('disables Compact context while streaming or when usage is trivial', () => {
    const onCompact = vi.fn();
    const view = render(
      <ContextWindowIndicator
        usage={makeUsage()}
        modelLabel="claude-sonnet-4"
        inFlight={true}
        onCompact={onCompact}
      />,
    );
    fireEvent.click(screen.getByTestId('context-window-trigger'));
    let compactBtn = screen.getByRole('button', { name: 'Compact context' }) as HTMLButtonElement;
    expect(compactBtn.disabled).toBe(true);

    view.rerender(
      <ContextWindowIndicator
        usage={makeUsage({ used_tokens: 1200, messages_tokens: 0, attachments_tokens: 0 })}
        modelLabel="claude-sonnet-4"
        inFlight={false}
        onCompact={onCompact}
      />,
    );
    compactBtn = screen.getByRole('button', { name: 'Compact context' }) as HTMLButtonElement;
    expect(compactBtn.disabled).toBe(true);
  });

  it('renders visibly at 0% on a fresh session with missing usage and opens the breakdown popover', () => {
    render(
      <ContextWindowIndicator
        usage={null}
        fallbackContextWindow={200_000}
        modelLabel="claude-sonnet-4"
        compactDisabled={true}
        onCompact={vi.fn()}
      />,
    );

    const trigger = screen.getByTestId('context-window-trigger');
    expect(trigger).toBeTruthy();
    expect(trigger.textContent).toContain('0%');
    expect(trigger.getAttribute('data-tone')).toBe('neutral');

    fireEvent.click(trigger);
    const popover = screen.getByTestId('context-window-popover');
    expect(within(popover).getByTestId('context-popover-count').textContent).toBe('~0 / 200k · 0%');
    expect((within(popover).getByRole('button', { name: 'Compact context' }) as HTMLButtonElement).disabled).toBe(true);
  });
});
