// Skarn Studio v3 — Non-Hijacking Sticky-Bottom Scroll Hook
//
// Keeps the transcript anchored to the bottom while `isPinnedToBottom === true`
// without fighting user scroll or triggering CSS smooth-scroll oscillation.
// Immediately disengages on any upward user input (wheel, touch, key, drag)
// and stays paused until the reader scrolls back to bottom or clicks "Jump to latest".
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type React from 'react';

export const NEAR_BOTTOM_THRESHOLD_PX = 48;

const scrollPositions = new Map<string, { top: number; following: boolean }>();

export function clearStickyScrollPositionsForTest(): void {
  scrollPositions.clear();
}

export type UseStickyAutoScrollOptions = {
  scrollKey?: string;
  isStreaming: boolean;
  contentSignature: string | number;
  resetSignal?: unknown;
  onReset?: () => void;
};

export function useStickyAutoScroll({
  scrollKey,
  isStreaming,
  contentSignature,
  resetSignal,
  onReset,
}: UseStickyAutoScrollOptions) {
  const listRef = useRef<HTMLDivElement>(null);
  const bottomRef = useRef<HTMLDivElement>(null);
  const nearBottomRef = useRef(true);
  const lastScrollTopRef = useRef(0);
  const lastUserScrollUpAtRef = useRef(0);
  const followRafRef = useRef<number | null>(null);
  const [showJumpToLatest, setShowJumpToLatest] = useState(false);

  const updateScrollIndicators = useCallback(
    (list: HTMLDivElement | null, userScrolledUp = false) => {
      if (!list) {
        nearBottomRef.current = true;
        setShowJumpToLatest(false);
        return;
      }
      const scrollable = list.scrollHeight - list.clientHeight > 8;
      const distanceFromBottom = list.scrollHeight - list.scrollTop - list.clientHeight;
      const atBottom =
        distanceFromBottom <= NEAR_BOTTOM_THRESHOLD_PX &&
        (!userScrolledUp || distanceFromBottom <= 8);
      nearBottomRef.current = scrollable ? atBottom : true;
      setShowJumpToLatest(scrollable && !atBottom);
    },
    [],
  );

  const cancelPendingFollowRaf = useCallback(() => {
    if (followRafRef.current !== null && typeof window !== 'undefined') {
      window.cancelAnimationFrame(followRafRef.current);
      followRafRef.current = null;
    }
  }, []);

  const pauseAutoFollowOnUserUp = useCallback(() => {
    lastUserScrollUpAtRef.current = Date.now();
    cancelPendingFollowRaf();
    const list = listRef.current;
    if (!list) return;
    if (list.scrollHeight - list.clientHeight > 8) {
      nearBottomRef.current = false;
      setShowJumpToLatest(true);
      if (scrollKey) {
        scrollPositions.set(scrollKey, { top: list.scrollTop, following: false });
      }
    }
  }, [cancelPendingFollowRaf, scrollKey]);

  const handleScroll = useCallback(() => {
    const list = listRef.current;
    if (!list) return;
    const recentWheelUp = Date.now() - lastUserScrollUpAtRef.current < 250;
    const scrolledUp = list.scrollTop < lastScrollTopRef.current - 2 || recentWheelUp;
    lastScrollTopRef.current = list.scrollTop;
    updateScrollIndicators(list, scrolledUp);
    if (scrollKey) {
      scrollPositions.set(scrollKey, { top: list.scrollTop, following: nearBottomRef.current });
      if (scrollPositions.size > 100) {
        const firstKey = scrollPositions.keys().next().value;
        if (firstKey !== undefined) scrollPositions.delete(firstKey);
      }
    }
  }, [scrollKey, updateScrollIndicators]);

  const handleWheel = useCallback(
    (event: React.WheelEvent) => {
      if (event.deltaY < 0) {
        pauseAutoFollowOnUserUp();
      }
    },
    [pauseAutoFollowOnUserUp],
  );

  const handleTouchMove = useCallback(() => {
    pauseAutoFollowOnUserUp();
  }, [pauseAutoFollowOnUserUp]);

  const handleKeyDown = useCallback(
    (event: React.KeyboardEvent) => {
      if (event.key === 'PageUp' || event.key === 'ArrowUp' || event.key === 'Home') {
        pauseAutoFollowOnUserUp();
      }
    },
    [pauseAutoFollowOnUserUp],
  );

  const handlePointerDown = useCallback(
    (event: React.PointerEvent<HTMLDivElement>) => {
      const list = listRef.current;
      if (!list || event.target !== list) return;
      const rect = list.getBoundingClientRect();
      if (event.clientX >= rect.left + list.clientWidth) {
        pauseAutoFollowOnUserUp();
      }
    },
    [pauseAutoFollowOnUserUp],
  );

  const jumpToLatest = useCallback(() => {
    const list = listRef.current;
    cancelPendingFollowRaf();
    nearBottomRef.current = true;
    setShowJumpToLatest(false);
    if (list) {
      if (typeof list.scrollTo === 'function') {
        list.scrollTo({ top: list.scrollHeight, behavior: 'smooth' });
      } else {
        list.scrollTop = list.scrollHeight;
      }
      lastScrollTopRef.current = list.scrollHeight;
      if (scrollKey) {
        scrollPositions.set(scrollKey, { top: list.scrollHeight, following: true });
      }
    }
    bottomRef.current?.scrollIntoView?.({ behavior: 'smooth', block: 'end' });
  }, [cancelPendingFollowRaf, scrollKey]);

  useLayoutEffect(() => {
    const list = listRef.current;
    const saved = scrollKey ? scrollPositions.get(scrollKey) : undefined;
    nearBottomRef.current = saved?.following ?? true;
    if (list) {
      list.scrollTop = saved && !saved.following ? saved.top : list.scrollHeight;
      lastScrollTopRef.current = list.scrollTop;
    }
    updateScrollIndicators(list);
    onReset?.();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scrollKey]);

  useEffect(() => {
    const list = listRef.current;
    if (nearBottomRef.current && list) {
      list.scrollTop = list.scrollHeight;
      lastScrollTopRef.current = list.scrollTop;
      if (
        isStreaming &&
        followRafRef.current === null &&
        typeof window !== 'undefined' &&
        typeof window.requestAnimationFrame === 'function'
      ) {
        followRafRef.current = window.requestAnimationFrame(() => {
          followRafRef.current = null;
          if (nearBottomRef.current && listRef.current) {
            listRef.current.scrollTop = listRef.current.scrollHeight;
            lastScrollTopRef.current = listRef.current.scrollTop;
          }
          updateScrollIndicators(listRef.current);
        });
      }
    }
    updateScrollIndicators(list);
  }, [contentSignature, isStreaming, resetSignal, scrollKey, updateScrollIndicators]);

  useEffect(() => {
    const list = listRef.current;
    if (!list || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (nearBottomRef.current) {
        list.scrollTop = list.scrollHeight;
        lastScrollTopRef.current = list.scrollTop;
      }
      updateScrollIndicators(list);
    });
    for (const child of Array.from(list.children)) observer.observe(child);
    return () => observer.disconnect();
  }, [contentSignature, scrollKey, updateScrollIndicators]);

  useEffect(() => cancelPendingFollowRaf, [cancelPendingFollowRaf]);

  return {
    listRef,
    bottomRef,
    isPinnedToBottom: !showJumpToLatest,
    showJumpToLatest,
    handleScroll,
    handleWheel,
    handleTouchMove,
    handleKeyDown,
    handlePointerDown,
    jumpToLatest,
  };
}
