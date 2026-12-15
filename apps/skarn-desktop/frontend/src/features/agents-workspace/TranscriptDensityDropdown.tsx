import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { ChevronDown, VerifiedCheckGlyph } from '../../components/icons';
import {
  computeClampedPopoverPosition,
  type ClampedPopoverStyle,
} from '../agent/components/popover-clamp';
import type { TranscriptDensity } from './agents-workspace-store';

export const DENSITY_OPTIONS: Array<{ value: TranscriptDensity; label: string }> = [
  { value: 'normal', label: 'Normal' },
  { value: 'thinking', label: 'Thinking' },
  { value: 'verbose', label: 'Verbose' },
  { value: 'summary', label: 'Summary' },
];

export type TranscriptDensityDropdownProps = {
  density: TranscriptDensity;
  onSelect: (density: TranscriptDensity) => void;
  align?: 'left' | 'right';
  className?: string;
};

export function TranscriptDensityDropdown({
  density,
  onSelect,
  align = 'right',
  className,
}: TranscriptDensityDropdownProps) {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const [popoverPos, setPopoverPos] = useState<ClampedPopoverStyle | null>(null);

  const activeOption =
    DENSITY_OPTIONS.find((option) => option.value === density) ?? DENSITY_OPTIONS[0];

  const updatePosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl || typeof window === 'undefined') return;
    const triggerRect = triggerEl.getBoundingClientRect();
    const popRect = menuRef.current?.getBoundingClientRect();
    const popWidth = popRect && popRect.width > 0 ? popRect.width : 196;
    const popHeight = popRect && popRect.height > 0 ? popRect.height : 176;
    setPopoverPos(
      computeClampedPopoverPosition(
        triggerRect,
        { width: popWidth, height: popHeight },
        { width: window.innerWidth, height: window.innerHeight },
        {
          preferredPlacement: 'down',
          align,
          maxWidthCap: 240,
          margin: 8,
          gap: 6,
        },
      ),
    );
  }, [align]);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target;
      if (!(target instanceof Node)) return;
      if (rootRef.current?.contains(target) || menuRef.current?.contains(target)) return;
      setOpen(false);
    };
    window.addEventListener('pointerdown', onPointerDown);
    return () => window.removeEventListener('pointerdown', onPointerDown);
  }, [open]);

  useLayoutEffect(() => {
    if (!open) {
      setPopoverPos(null);
      return;
    }
    updatePosition();
    const reclamp = () => updatePosition();
    window.addEventListener('resize', reclamp);
    window.addEventListener('scroll', reclamp, true);
    return () => {
      window.removeEventListener('resize', reclamp);
      window.removeEventListener('scroll', reclamp, true);
    };
  }, [open, updatePosition]);

  useEffect(() => {
    if (!open) return;
    const timer = window.setTimeout(() => {
      const checked =
        menuRef.current?.querySelector<HTMLButtonElement>('[role="menuitemradio"][aria-checked="true"]') ??
        menuRef.current?.querySelector<HTMLButtonElement>('[role="menuitemradio"]');
      checked?.focus();
    }, 0);
    return () => window.clearTimeout(timer);
  }, [open]);

  const closeAndFocusTrigger = () => {
    setOpen(false);
    triggerRef.current?.focus();
  };

  const handleMenuKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAndFocusTrigger();
      return;
    }
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
    const items = Array.from(
      menuRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? [],
    );
    if (items.length === 0) return;
    event.preventDefault();
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    let next = current;
    if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = items.length - 1;
    else if (event.key === 'ArrowDown') next = current < 0 ? 0 : (current + 1) % items.length;
    else if (event.key === 'ArrowUp')
      next = current < 0 ? items.length - 1 : (current - 1 + items.length) % items.length;
    items[next]?.focus();
  };

  const menuStyle: React.CSSProperties = popoverPos
    ? {
        position: 'fixed',
        left: `${popoverPos.left}px`,
        top: `${popoverPos.top}px`,
        maxWidth: `${popoverPos.maxWidth}px`,
        maxHeight: `${popoverPos.maxHeight}px`,
      }
    : {
        position: 'fixed',
        left: '8px',
        top: '44px',
      };

  const menuNode = open ? (
    <div
      ref={menuRef}
      style={menuStyle}
      className="studio-menu-popover"
      role="menu"
      aria-label="Transcript view"
      onKeyDown={handleMenuKeyDown}
    >
      <div className="studio-menu-header">
        <span>Transcript view</span>
        <span className="studio-menu-shortcut">Ctrl+O</span>
      </div>
      {DENSITY_OPTIONS.map((option) => {
        const selected = option.value === density;
        return (
          <button
            key={option.value}
            type="button"
            role="menuitemradio"
            aria-checked={selected}
            className={`studio-menu-item${selected ? ' is-selected' : ''}`}
            onClick={() => {
              onSelect(option.value);
              closeAndFocusTrigger();
            }}
          >
            <span className="studio-menu-check" aria-hidden="true">
              {selected ? <VerifiedCheckGlyph size={12} /> : null}
            </span>
            <span className="studio-menu-label">{option.label}</span>
          </button>
        );
      })}
    </div>
  ) : null;

  return (
    <div ref={rootRef} className={`studio-menu-root${className ? ` ${className}` : ''}`}>
      <button
        ref={triggerRef}
        type="button"
        className={`studio-menu-trigger${open ? ' is-open' : ''}`}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`Transcript view: ${activeOption.label}`}
        title="Transcript view (Ctrl+O)"
        onClick={() => setOpen((value) => !value)}
      >
        <span>{activeOption.label}</span>
        <ChevronDown size={11} aria-hidden="true" />
      </button>
      {menuNode &&
        (typeof document !== 'undefined' ? createPortal(menuNode, document.body) : menuNode)}
    </div>
  );
}
