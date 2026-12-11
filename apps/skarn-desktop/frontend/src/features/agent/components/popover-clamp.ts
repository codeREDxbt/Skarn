// Skarn Studio v3 — Shared Viewport-Clamped Popover Positioning Helper
//
// Ensures floating popovers (Project Switcher, Context Window Indicator, etc.)
// never overflow left/right/bottom viewport edges even inside narrow sidebars.

export type TriggerRectLike = {
  left: number;
  right: number;
  top: number;
  bottom: number;
  width: number;
  height: number;
};

export type ClampedPopoverStyle = {
  left: number;
  top: number;
  maxWidth: number;
  maxHeight: number;
  placement: 'up' | 'down';
};

export type ClampPopoverOptions = {
  preferredPlacement?: 'up' | 'down';
  align?: 'left' | 'right';
  maxWidthCap?: number;
  margin?: number;
  gap?: number;
};

export function clamp(value: number, min: number, max: number): number {
  if (max < min) return min;
  return Math.min(Math.max(value, min), max);
}

export function computeClampedPopoverPosition(
  triggerRect: TriggerRectLike,
  popoverSize: { width: number; height: number },
  viewport: { width: number; height: number },
  options: ClampPopoverOptions = {},
): ClampedPopoverStyle {
  const margin = options.margin ?? 8;
  const gap = options.gap ?? 6;
  const maxWidthCap = options.maxWidthCap ?? 300;
  const preferredPlacement = options.preferredPlacement ?? 'down';
  const align = options.align ?? 'left';

  const viewportW = Math.max(0, viewport.width);
  const viewportH = Math.max(0, viewport.height);
  const maxWidth = Math.max(0, Math.min(maxWidthCap, viewportW - margin * 2));
  const effectiveWidth =
    popoverSize.width > 0 ? Math.min(popoverSize.width, maxWidth) : maxWidth;

  const idealLeft =
    align === 'right' ? triggerRect.right - effectiveWidth : triggerRect.left;
  const maxLeft = Math.max(margin, viewportW - effectiveWidth - margin);
  const left = clamp(idealLeft, margin, maxLeft);

  const spaceBelow = Math.max(0, viewportH - triggerRect.bottom - gap - margin);
  const spaceAbove = Math.max(0, triggerRect.top - gap - margin);
  const estimatedHeight = popoverSize.height > 0 ? popoverSize.height : 280;

  let placement: 'up' | 'down' = preferredPlacement;
  if (preferredPlacement === 'down') {
    if (spaceBelow < estimatedHeight && spaceAbove > spaceBelow) {
      placement = 'up';
    }
  } else if (spaceAbove < estimatedHeight && spaceBelow > spaceAbove) {
    placement = 'down';
  }

  let top: number;
  let maxHeight: number;
  if (placement === 'down') {
    maxHeight = Math.max(0, spaceBelow);
    const renderedH = Math.min(estimatedHeight, spaceBelow);
    const rawTop = triggerRect.bottom + gap;
    const maxTop = Math.max(margin, viewportH - renderedH - margin);
    top = clamp(rawTop, margin, maxTop);
  } else {
    maxHeight = Math.max(0, spaceAbove);
    const renderedH = Math.min(estimatedHeight, spaceAbove);
    const rawTop = triggerRect.top - gap - renderedH;
    const maxTop = Math.max(margin, viewportH - renderedH - margin);
    top = clamp(rawTop, margin, maxTop);
  }

  return {
    left: Math.round(left),
    top: Math.round(top),
    maxWidth: Math.round(maxWidth),
    maxHeight: Math.round(maxHeight),
    placement,
  };
}
