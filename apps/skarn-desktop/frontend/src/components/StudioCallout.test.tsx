import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { StudioCallout, StudioEmptyState } from './StudioCallout';

afterEach(cleanup);

describe('StudioCallout & StudioEmptyState', () => {
  it('renders matte mineral callout tones with 1-line headline, detail, and compact action', () => {
    const onAction = vi.fn();
    const onDismiss = vi.fn();
    const { rerender } = render(
      <StudioCallout
        tone="warning"
        headline="Sync conflict"
        detail="Unsaved edits preserved."
        action={{ label: 'Reload', onClick: onAction, variant: 'primary' }}
        dismissAction={{ label: 'Dismiss notice', onClick: onDismiss }}
        testId="callout"
      />,
    );

    const callout = screen.getByTestId('callout');
    expect(callout.getAttribute('role')).toBe('alert');
    expect(callout.getAttribute('data-tone')).toBe('warning');
    expect(callout.className).toContain('studio-callout');
    expect(callout.className).toContain('tone-warning');
    expect(screen.getByText('Sync conflict')).toBeTruthy();
    expect(screen.getByText('Unsaved edits preserved.')).toBeTruthy();

    fireEvent.click(screen.getByRole('button', { name: 'Reload' }));
    expect(onAction).toHaveBeenCalledOnce();

    fireEvent.click(screen.getByRole('button', { name: 'Dismiss notice' }));
    expect(onDismiss).toHaveBeenCalledOnce();

    rerender(
      <StudioCallout
        tone="neutral"
        compact
        headline="Read-only preview"
        testId="callout"
      />,
    );
    const neutral = screen.getByTestId('callout');
    expect(neutral.getAttribute('role')).toBe('status');
    expect(neutral.className).toContain('is-compact');
    expect(neutral.className).toContain('tone-neutral');
  });

  it('renders quiet StudioEmptyState with optional action', () => {
    const onStart = vi.fn();
    render(
      <StudioEmptyState
        testId="empty"
        role="status"
        title="No workflow runs"
        detail="Approve a workflow script in chat."
        action={{ label: 'Start', onClick: onStart }}
      />,
    );

    const empty = screen.getByTestId('empty');
    expect(empty.className).toContain('studio-empty');
    expect(screen.getByText('No workflow runs')).toBeTruthy();
    expect(screen.getByText('Approve a workflow script in chat.')).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Start' }));
    expect(onStart).toHaveBeenCalledOnce();
  });
});
