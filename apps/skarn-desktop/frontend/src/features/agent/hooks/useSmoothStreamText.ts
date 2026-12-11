// Skarn Studio v3 — Adaptive rAF Stream Smoother
//
// Smoothly advances a displayed character cursor toward `rawText.length` on
// `requestAnimationFrame` while streaming, adapting velocity to backlog so
// fast providers are never throttled and UTF-16 surrogate pairs are never split.
// When `isStreaming === false` or reduced motion is active, returns `rawText`
// synchronously with zero timers or trailing animation.
import { useEffect, useRef, useState } from 'react';

export function prefersReducedMotionActive(): boolean {
  if (typeof document !== 'undefined') {
    if (document.documentElement?.getAttribute('data-reduced-motion') === 'true') {
      return true;
    }
  }
  if (typeof window !== 'undefined' && typeof window.matchMedia === 'function') {
    return window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  }
  return false;
}

/**
 * Ensure the slice boundary never splits a UTF-16 surrogate pair.
 */
export function safeUtf16SliceEnd(text: string, targetLength: number): number {
  if (targetLength <= 0) return 0;
  if (targetLength >= text.length) return text.length;
  let end = targetLength;
  const lastCode = text.charCodeAt(end - 1);
  if (lastCode >= 0xd800 && lastCode <= 0xdbff && end < text.length) {
    const nextCode = text.charCodeAt(end);
    if (nextCode >= 0xdc00 && nextCode <= 0xdfff) {
      end += 1;
    }
  }
  return end;
}

/**
 * Adaptive catch-up step per animation frame:
 * - Small trickle (backlog <= 12): smooth 3 chars/frame (or remaining <= 3).
 * - Burst backlog (backlog > 12): ~28% of backlog per frame, bounding latency
 *   to ~100-160ms even for fast providers.
 */
export function computeSmoothStep(backlog: number): number {
  if (backlog <= 0) return 0;
  if (backlog <= 3) return backlog;
  if (backlog <= 12) return 3;
  return Math.min(backlog, Math.max(4, Math.ceil(backlog * 0.28)));
}

export function useSmoothStreamText(rawText: string, isStreaming: boolean): string {
  const reducedMotion = prefersReducedMotionActive();
  const bypass = !isStreaming || reducedMotion;

  const rawTextRef = useRef(rawText);
  rawTextRef.current = rawText;

  const [displayedLength, setDisplayedLength] = useState<number>(() => {
    if (bypass) return rawText.length;
    return rawText.length > 2000 ? rawText.length : 0;
  });

  const displayedLengthRef = useRef(displayedLength);
  const rafIdRef = useRef<number | null>(null);

  if (bypass) {
    displayedLengthRef.current = rawText.length;
  } else if (rawText.length < displayedLengthRef.current) {
    displayedLengthRef.current = rawText.length;
  }

  useEffect(() => {
    if (bypass) {
      if (rafIdRef.current !== null && typeof window !== 'undefined') {
        window.cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
      displayedLengthRef.current = rawText.length;
      setDisplayedLength(rawText.length);
      return;
    }

    if (rawText.length < displayedLengthRef.current) {
      displayedLengthRef.current = rawText.length;
      setDisplayedLength(rawText.length);
    }

    if (displayedLengthRef.current >= rawText.length) {
      return;
    }

    if (typeof window === 'undefined' || typeof window.requestAnimationFrame !== 'function') {
      displayedLengthRef.current = rawText.length;
      setDisplayedLength(rawText.length);
      return;
    }

    if (rafIdRef.current !== null) {
      return;
    }

    const tick = () => {
      const latest = rawTextRef.current;
      const current = displayedLengthRef.current;
      const backlog = latest.length - current;
      if (backlog <= 0) {
        rafIdRef.current = null;
        return;
      }
      const step = computeSmoothStep(backlog);
      const nextLen = safeUtf16SliceEnd(latest, current + step);
      displayedLengthRef.current = nextLen;
      setDisplayedLength(nextLen);
      if (nextLen < latest.length) {
        rafIdRef.current = window.requestAnimationFrame(tick);
      } else {
        rafIdRef.current = null;
      }
    };

    rafIdRef.current = window.requestAnimationFrame(tick);
  }, [bypass, rawText]);

  useEffect(() => {
    return () => {
      if (rafIdRef.current !== null && typeof window !== 'undefined') {
        window.cancelAnimationFrame(rafIdRef.current);
        rafIdRef.current = null;
      }
    };
  }, []);

  if (bypass) {
    return rawText;
  }

  const bounded = Math.min(displayedLength, rawText.length);
  const safeEnd = safeUtf16SliceEnd(rawText, bounded);
  return safeEnd >= rawText.length ? rawText : rawText.slice(0, safeEnd);
}
