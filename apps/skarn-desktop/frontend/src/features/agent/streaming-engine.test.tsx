import { act, cleanup, fireEvent, render, renderHook, screen } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { agentStore } from './agent-store';
import type { ChatMessage } from './types';
import { AgentExecutionFeed } from './components/AgentExecutionFeed';
import { StreamingMarkdown } from './components/StreamingMarkdown';
import { clearStickyScrollPositionsForTest } from './hooks/useStickyAutoScroll';
import { useSmoothStreamText } from './hooks/useSmoothStreamText';

describe('Anti-Slop Smooth Streaming Engine', () => {
  let rafQueue: Array<{ id: number; cb: FrameRequestCallback }>;
  let nextRafId = 1;

  beforeEach(() => {
    rafQueue = [];
    nextRafId = 1;
    clearStickyScrollPositionsForTest();
    document.documentElement.removeAttribute('data-reduced-motion');
    vi.spyOn(window, 'matchMedia').mockImplementation((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));
    vi.spyOn(window, 'requestAnimationFrame').mockImplementation((cb: FrameRequestCallback) => {
      const id = nextRafId++;
      rafQueue.push({ id, cb });
      return id;
    });
    vi.spyOn(window, 'cancelAnimationFrame').mockImplementation((id: number) => {
      rafQueue = rafQueue.filter((item) => item.id !== id);
    });
  });

  afterEach(() => {
    cleanup();
    document.documentElement.removeAttribute('data-reduced-motion');
    vi.restoreAllMocks();
  });

  function flushOneRafFrame(time = 16) {
    const current = rafQueue.splice(0, rafQueue.length);
    for (const item of current) {
      item.cb(time);
    }
  }

  it('reveals text incrementally across rAF frames, catches up on bursts, preserves UTF-16 surrogates, and flushes synchronously on completion', () => {
    const burst = `Hello 🚀 ${'stream '.repeat(40)}end`;
    const { result, rerender } = renderHook(
      ({ text, streaming }: { text: string; streaming: boolean }) =>
        useSmoothStreamText(text, streaming),
      { initialProps: { text: '', streaming: true } },
    );
    expect(result.current).toBe('');

    rerender({ text: burst, streaming: true });
    expect(result.current.length).toBeLessThan(burst.length);

    // Step 1 frame -> adaptive catch-up advances a substantial proportional chunk
    act(() => {
      flushOneRafFrame(16);
    });
    const afterOneFrame = result.current;
    expect(afterOneFrame.length).toBeGreaterThan(10);
    expect(afterOneFrame.length).toBeLessThan(burst.length);
    // Ensure UTF-16 surrogate pair for 🚀 is never split
    for (let i = 0; i < afterOneFrame.length; i += 1) {
      const code = afterOneFrame.charCodeAt(i);
      if (code >= 0xd800 && code <= 0xdbff) {
        const next = afterOneFrame.charCodeAt(i + 1);
        expect(next).toBeGreaterThanOrEqual(0xdc00);
        expect(next).toBeLessThanOrEqual(0xdfff);
      }
    }

    // Immediate synchronous flush when stream ends (isStreaming: true -> false)
    rerender({ text: burst, streaming: false });
    expect(result.current).toBe(burst);
  });

  it('bypasses rAF smoothing immediately under prefers-reduced-motion: reduce', () => {
    vi.spyOn(window, 'matchMedia').mockImplementation((query: string) => ({
      matches: query.includes('prefers-reduced-motion'),
      media: query,
      onchange: null,
      addListener: vi.fn(),
      removeListener: vi.fn(),
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      dispatchEvent: vi.fn(),
    }));

    const full = 'Instant reduced-motion streaming response.';
    const { result } = renderHook(() => useSmoothStreamText(full, true));
    expect(result.current).toBe(full);
  });

  it('memoizes settled Markdown blocks across trailing token updates and renders unclosed 3- and 4-backtick fences mid-stream', () => {
    // Use reduced motion so StreamingMarkdown evaluates full provided content synchronously
    document.documentElement.setAttribute('data-reduced-motion', 'true');

    const renderCounts = new Map<string, number>();
    const onSettledRender = (blockId: string) => {
      renderCounts.set(blockId, (renderCounts.get(blockId) ?? 0) + 1);
    };

    const chunk1 = [
      '# Settled Heading',
      '',
      'Settled paragraph stays cached.',
      '',
      '````markdown title="Nested"',
      '```ts',
      'const partial = "alpha',
    ].join('\n');

    const view = render(
      <StreamingMarkdown
        content={chunk1}
        isStreaming={true}
        onSettledBlockRender={onSettledRender}
      />,
    );

    expect(renderCounts.get('block-0')).toBe(1);
    expect(renderCounts.get('block-1')).toBe(1);
    // Unclosed 4-backtick outer fence containing ```ts renders cleanly inside one CodeBlock mid-stream
    expect(view.container.querySelectorAll('.skarn-code-block-root')).toHaveLength(1);
    expect(view.container.querySelector('.skarn-code-block-root')?.textContent).toContain('const partial = "alpha');
    expect(view.container.querySelector('.streaming-caret')).toBeTruthy();

    // Append more tokens to the trailing block -> settled blocks MUST NOT re-render
    const chunk2 = `${chunk1} beta";\n\`\`\``;
    view.rerender(
      <StreamingMarkdown
        content={chunk2}
        isStreaming={true}
        onSettledBlockRender={onSettledRender}
      />,
    );
    expect(renderCounts.get('block-0')).toBe(1);
    expect(renderCounts.get('block-1')).toBe(1);
    expect(view.container.querySelector('.skarn-code-block-root')?.textContent).toContain('beta');

    // Also verify unclosed 3-backtick fence renders inside CodeBlock mid-stream
    const chunk3 = 'Intro\n\n```rust\nfn main() {';
    view.rerender(
      <StreamingMarkdown
        content={chunk3}
        isStreaming={true}
        onSettledBlockRender={onSettledRender}
      />,
    );
    expect(view.container.querySelectorAll('.skarn-code-block-root')).toHaveLength(1);
    expect(view.container.querySelector('.skarn-code-block-root')?.textContent).toContain('fn main() {');

    // Caret disappears immediately when streaming completes
    view.rerender(
      <StreamingMarkdown
        content={`${chunk3}\n}\n\`\`\``}
        isStreaming={false}
        onSettledBlockRender={onSettledRender}
      />,
    );
    expect(view.container.querySelector('.streaming-caret')).toBeNull();
  });

  it('follows while pinned to bottom, disengages immediately on upward user scroll, surfaces Jump to latest, and re-engages on click', () => {
    const baseMsg: ChatMessage = {
      id: 'm-sticky',
      role: 'assistant',
      content: 'Chunk 1',
      status: 'streaming',
      timestamp: 1000,
    };

    const view = render(
      <AgentExecutionFeed
        messages={[baseMsg]}
        inFlight={true}
        thinkingState="working"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="sticky-test"
      />,
    );

    const list = view.container.querySelector('.feed-messages-list') as HTMLDivElement;
    Object.defineProperties(list, {
      scrollHeight: { configurable: true, value: 1000 },
      clientHeight: { configurable: true, value: 300 },
    });
    list.scrollTop = 700;
    fireEvent.scroll(list);

    // Pinned -> follows new chunks
    view.rerender(
      <AgentExecutionFeed
        messages={[{ ...baseMsg, content: 'Chunk 1 + Chunk 2' }]}
        inFlight={true}
        thinkingState="working"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="sticky-test"
      />,
    );
    expect(list.scrollTop).toBe(1000);
    expect(screen.queryByTestId('scroll-to-bottom-btn')).toBeNull();

    // User scrolls upward -> disengages immediately and surfaces Jump to latest
    list.scrollTop = 420;
    fireEvent.wheel(list, { deltaY: -60 });
    const jumpBtn = screen.getByTestId('scroll-to-bottom-btn');
    expect(jumpBtn.textContent).toContain('Jump to latest');

    // New streaming output must NOT hijack user's scroll position
    view.rerender(
      <AgentExecutionFeed
        messages={[{ ...baseMsg, content: 'Chunk 1 + Chunk 2 + Chunk 3' }]}
        inFlight={true}
        thinkingState="working"
        metrics={agentStore.getSnapshot().metrics}
        scrollKey="sticky-test"
      />,
    );
    expect(list.scrollTop).toBe(420);

    // Click Jump to latest -> re-engages bottom following
    const scrollToSpy = vi.fn((opts: ScrollToOptions) => {
      if (typeof opts.top === 'number') list.scrollTop = opts.top;
    });
    list.scrollTo = scrollToSpy as unknown as typeof list.scrollTo;
    fireEvent.click(jumpBtn);
    expect(scrollToSpy).toHaveBeenCalledWith({ top: 1000, behavior: 'smooth' });
    expect(screen.queryByTestId('scroll-to-bottom-btn')).toBeNull();
  });
});
