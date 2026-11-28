// Skarn — Phase Z5b first-run onboarding overlay.
//
// Three short steps introduce the real merged shell: the workspace tree, the
// CodeMirror editing surface, and the approval-gated agent. The dialog follows
// the same modal contract as the cheat sheet: scrim + blur backdrop, focus
// trap, Escape, and focus restoration. It disappears permanently after Finish
// or Skip (persisted by onboarding-store).
import { useEffect, useRef, useState, useSyncExternalStore } from 'react';
import { Icon } from '../../components/Icon';
import { SkarnMark } from '../../components/SkarnMark';
import { useReducedMotion } from './motion';
import { onboardingStore } from './onboarding-store';

const STEPS = [
  {
    short: 'Open workspace folder',
    detail: 'Starts Restricted by default',
    eyebrow: 'FIRST-RUN WORKSTATION SETUP',
    title: 'Welcome to Skarn',
    body: 'Machined desktop IDE with bounded local intelligence. Open a folder to inspect files, search the tree, review Git diffs, and run approval-gated agent turns.',
  },
  {
    short: 'Pick Local Laya or BYOK',
    detail: 'Keys stay in OS keyring',
    eyebrow: 'INTELLIGENCE & DECISION PROVIDER',
    title: 'Local Laya or BYOK Cloud',
    body: 'Route fast structured decisions through Local Laya on-device, or connect Anthropic, OpenAI, DeepSeek, OpenRouter, Gemini, or Local Ollama using your OS keyring.',
  },
  {
    short: 'Review permission modes',
    detail: 'Cycle anytime with Shift+Tab',
    eyebrow: 'FOUR CANONICAL PERMISSION MODES',
    title: 'Explicit trust boundaries.',
    body: 'Every workspace starts Restricted. High and critical actions never auto-execute without your explicit approval.',
  },
] as const;

const PERMISSION_MODES: ReadonlyArray<{
  label: string;
  icon: 'read-only-eye' | 'ask-shield' | 'auto-edit-bolt' | 'full-access-core';
  desc: string;
  isDefault?: boolean;
}> = [
  {
    label: 'Read-only',
    icon: 'read-only-eye',
    desc: 'Explores & plans · zero writes',
  },
  {
    label: 'Ask before changes',
    icon: 'ask-shield',
    desc: 'Default · writes & bash gate',
    isDefault: true,
  },
  {
    label: 'Auto-edit',
    icon: 'auto-edit-bolt',
    desc: 'Edits auto-apply · bash asks',
  },
  {
    label: 'Full access',
    icon: 'full-access-core',
    desc: 'Trusted runs · high risk asks',
  },
];

export function OnboardingOverlay() {
  const state = useSyncExternalStore(onboardingStore.subscribe, onboardingStore.getSnapshot);
  const [step, setStep] = useState(0);
  const reducedMotion = useReducedMotion();
  const dialogRef = useRef<HTMLElement>(null);
  const nextRef = useRef<HTMLButtonElement>(null);
  const restoreFocusRef = useRef<HTMLElement | null>(null);

  const visible = !state.seen;

  useEffect(() => {
    if (!visible) return;
    restoreFocusRef.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    nextRef.current?.focus();
    return () => {
      const restore = restoreFocusRef.current;
      restoreFocusRef.current = null;
      if (!restore || !restore.isConnected) return;
      const active = document.activeElement;
      const dialogHadFocus = active === document.body || (dialogRef.current?.contains(active) ?? false);
      if (dialogHadFocus) restore.focus();
    };
  }, [visible]);

  if (!visible) return null;

  const isLast = step === STEPS.length - 1;
  const current = STEPS[step];

  const close = () => onboardingStore.skip();
  const finish = () => onboardingStore.complete();

  const handleKeyDown = (event: React.KeyboardEvent<HTMLElement>) => {
    event.stopPropagation();
    if (event.key === 'Escape') {
      event.preventDefault();
      close();
      return;
    }
    if (event.key !== 'Tab') return;
    const focusables = dialogRef.current?.querySelectorAll<HTMLElement>(
      'button:not([disabled]), a[href], input, select, textarea, [tabindex]:not([tabindex="-1"])',
    );
    if (!focusables || focusables.length === 0) return;
    const first = focusables[0];
    const last = focusables[focusables.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  const handlePointerMove = (e: React.PointerEvent<HTMLElement>) => {
    if (reducedMotion || !dialogRef.current) return;
    const rect = dialogRef.current.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    const normX = (x / rect.width - 0.5) * 2;
    const normY = (y / rect.height - 0.5) * 2;
    const tiltX = (normX * 3.5).toFixed(2);
    const tiltY = (normY * -3.5).toFixed(2);
    dialogRef.current.style.setProperty('--tilt-x', `${tiltX}deg`);
    dialogRef.current.style.setProperty('--tilt-y', `${tiltY}deg`);
  };

  const handlePointerLeave = () => {
    if (!dialogRef.current) return;
    dialogRef.current.style.setProperty('--tilt-x', '0deg');
    dialogRef.current.style.setProperty('--tilt-y', '0deg');
  };

  return (
    <div className="onboarding-backdrop" data-testid="onboarding-backdrop">
      <section
        ref={dialogRef}
        className={`onboarding-dialog${reducedMotion ? ' is-reduced-motion' : ''}`}
        role="dialog"
        aria-modal="true"
        aria-labelledby="onboarding-title"
        aria-describedby="onboarding-body"
        data-reduced-motion={reducedMotion ? 'true' : 'false'}
        tabIndex={-1}
        onKeyDown={handleKeyDown}
        onPointerMove={handlePointerMove}
        onPointerLeave={handlePointerLeave}
      >
        <div className="onboarding-visual">
          <div className="onboarding-rail-head">
            <span className="onboarding-brand-badge" aria-hidden="true">
              <SkarnMark size={20} />
            </span>
            <h2 className="onboarding-rail-title">Welcome to Skarn</h2>
            <p className="onboarding-rail-subtitle">
              Machined desktop IDE with bounded local intelligence.
            </p>
          </div>

          <div className="onboarding-step-list" role="tablist" aria-label="Onboarding steps">
            {STEPS.map((item, index) => {
              const active = index === step;
              return (
                <button
                  key={item.short}
                  type="button"
                  role="tab"
                  aria-selected={active}
                  className={`onboarding-step-item${active ? ' is-active' : ''}`}
                  onClick={() => setStep(index)}
                >
                  <span className="onboarding-step-num tabular-nums">
                    {String(index + 1).padStart(2, '0')}
                  </span>
                  <span className="onboarding-step-copy">
                    <span className="onboarding-step-name">{item.short}</span>
                    <span className="onboarding-step-detail">{item.detail}</span>
                  </span>
                </button>
              );
            })}
          </div>

          <div className="onboarding-visual-meta">
            <span className="onboarding-visual-step">
              Esc skips · zero telemetry uploaded
            </span>
          </div>
        </div>

        <div className="onboarding-content">
          <div className="onboarding-topline">
            <span className="onboarding-eyebrow">{current.eyebrow}</span>
            <button type="button" className="onboarding-skip" onClick={close}>
              Skip (Esc)
            </button>
          </div>

          <h1 id="onboarding-title" className="onboarding-title">
            {current.title}
          </h1>
          <p id="onboarding-body" className="onboarding-body">
            {current.body}
          </p>

          {step === 2 ? (
            <div className="onboarding-modes-grid" aria-label="Canonical permission modes">
              {PERMISSION_MODES.map((mode) => (
                <div
                  key={mode.label}
                  className={`onboarding-mode-card${mode.isDefault ? ' is-default' : ''}`}
                >
                  <div className="onboarding-mode-head">
                    <span className="onboarding-mode-pill">
                      <Icon name={mode.icon} size={12} />
                      <span>{mode.label}</span>
                    </span>
                    {mode.isDefault ? (
                      <span className="onboarding-mode-default">DEFAULT</span>
                    ) : null}
                  </div>
                  <span className="onboarding-mode-desc">{mode.desc}</span>
                </div>
              ))}
            </div>
          ) : null}

          <div className="onboarding-dots" aria-label="Onboarding progress">
            {STEPS.map((item, index) => (
              <button
                key={item.short}
                type="button"
                className={`onboarding-dot${index === step ? ' is-active' : ''}`}
                aria-label={`Go to step ${index + 1}: ${item.short}`}
                aria-current={index === step ? 'step' : undefined}
                onClick={() => setStep(index)}
              >
                <span className="onboarding-dot-fill" />
              </button>
            ))}
          </div>

          <footer className="onboarding-actions">
            <button
              type="button"
              className="onboarding-button onboarding-button-quiet"
              onClick={() => setStep((value) => Math.max(0, value - 1))}
              disabled={step === 0}
            >
              Back
            </button>
            <button
              ref={nextRef}
              type="button"
              className="onboarding-button onboarding-button-primary"
              onClick={() => (isLast ? finish() : setStep((value) => value + 1))}
            >
              {isLast ? 'Finish' : 'Next'}
            </button>
          </footer>
        </div>
      </section>
    </div>
  );
}
