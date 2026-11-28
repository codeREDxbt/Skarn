// Skarn — Studio v3 Geometric Icon Registry.
//
// Exposes all 49 canonical v3 vector icons from Skarn-Studio-v3.figcraft
// Board 03 (`16×16` / `20×20` dual grid, `1.5px` optical stroke, round caps
// and joins) plus preserved legacy IconName aliases so zero callers break.
import type { ReactNode } from 'react';
import { V3_ICONS, type V3IconName, type V3IconSpec } from './icons/v3-icons';

export type LegacyIconName =
  | 'file'
  | 'error'
  | 'settings'
  | 'chat'
  | 'close'
  | 'check'
  | 'command'
  | 'win-min'
  | 'win-max'
  | 'win-restore'
  | 'toast-info'
  | 'toast-warning'
  | 'plus'
  | 'split'
  | 'trash'
  | 'clear'
  | 'copy'
  | 'lock'
  | 'lock-open'
  | 'word-wrap'
  | 'quick-fix'
  | 'severity-error'
  | 'severity-warning'
  | 'severity-info'
  | 'terminal'
  | 'paste'
  | 'play';

export type IconName = V3IconName | LegacyIconName;

const LEGACY_TO_V3: Partial<Record<LegacyIconName, V3IconName>> = {
  file: 'explorer-files',
  error: 'problems-diag',
  settings: 'settings-gear',
  chat: 'agent-spark',
  close: 'win-close',
  check: 'verified-check',
  command: 'terminal-prompt',
  'win-min': 'win-minimize',
  'win-max': 'win-maximize',
  lock: 'local-only-lock',
  'lock-open': 'full-access-core',
  terminal: 'terminal-prompt',
  play: 'resume',
};

const UTILITY_PATHS: Record<
  Exclude<LegacyIconName, keyof typeof LEGACY_TO_V3>,
  ReactNode
> = {
  'win-restore': (
    <>
      <rect x="6" y="3.5" width="6.5" height="6.5" strokeLinejoin="miter" />
      <path d="M 3.5 6.5 V 12.5 H 9.5" />
    </>
  ),
  'toast-info': (
    <>
      <circle cx="8" cy="4" r="1" fill="currentColor" stroke="none" />
      <path d="M 8 7 V 12.5" />
    </>
  ),
  'toast-warning': (
    <>
      <path d="M 8 3.5 V 9.5" />
      <circle cx="8" cy="12.25" r="1" fill="currentColor" stroke="none" />
    </>
  ),
  plus: <path d="M 8 3 V 13 M 3 8 H 13" />,
  split: (
    <>
      <rect x="2.5" y="2.5" width="11" height="11" strokeLinejoin="miter" />
      <path d="M 8 2.5 V 13.5" />
    </>
  ),
  trash: (
    <>
      <path d="M 3 4.5 H 13 M 6 4.5 V 2.8 H 10 V 4.5 M 4.5 4.5 V 13 C 4.5 13.4 4.8 13.7 5.2 13.7 H 10.8 C 11.2 13.7 11.5 13.4 11.5 13 V 4.5" />
      <path d="M 6.5 7.5 V 11 M 9.5 7.5 V 11" />
    </>
  ),
  clear: (
    <>
      <circle cx="8" cy="8" r="5.5" />
      <path d="M 4.5 11.5 L 11.5 4.5" />
    </>
  ),
  copy: (
    <>
      <rect x="5.5" y="5.5" width="8" height="8" strokeLinejoin="miter" />
      <path d="M 3.5 10.5 H 2.5 V 2.5 H 10.5 V 3.5" />
    </>
  ),
  paste: (
    <>
      <path d="M 5.5 2.5 H 10.5 V 4.5 H 5.5 Z" />
      <path d="M 4.5 3.5 H 3 V 13.5 H 13 V 3.5 H 11.5" />
      <path d="M 5.5 7.5 H 10.5 M 5.5 10.25 H 10.5" />
    </>
  ),
  'word-wrap': (
    <>
      <path d="M 2.5 4.5 H 13.5 M 2.5 8.5 H 10.5 C 12 8.5 13 9.5 13 10.75 C 13 12 12 13 10.5 13 H 7.5" />
      <path d="M 9 11 L 7 13 L 9 15" />
    </>
  ),
  'quick-fix': (
    <>
      <path d="M 8 2 V 5 M 8 11 V 14 M 2 8 H 5 M 11 8 H 14" />
      <circle cx="8" cy="8" r="1.4" fill="currentColor" stroke="none" />
    </>
  ),
  'severity-error': (
    <>
      <circle cx="8" cy="8" r="5.8" />
      <path d="M 5.75 5.75 L 10.25 10.25 M 10.25 5.75 L 5.75 10.25" />
    </>
  ),
  'severity-warning': (
    <>
      <path d="M 8 2.2 L 14.2 13 L 1.8 13 L 8 2.2 Z" />
      <path d="M 8 6.2 V 9.2" />
      <circle cx="8" cy="11.1" r="0.85" fill="currentColor" stroke="none" />
    </>
  ),
  'severity-info': (
    <>
      <circle cx="8" cy="8" r="5.8" />
      <circle cx="8" cy="5.4" r="0.85" fill="currentColor" stroke="none" />
      <path d="M 8 7.8 V 11.3" />
    </>
  ),
};

export function resolveIconSpec(name: IconName): V3IconSpec | null {
  if (name in V3_ICONS) {
    return V3_ICONS[name as V3IconName];
  }
  const mapped = LEGACY_TO_V3[name as LegacyIconName];
  if (mapped) {
    return V3_ICONS[mapped];
  }
  return null;
}

export function Icon({
  name,
  size = 16,
  className,
}: {
  name: IconName;
  size?: number;
  className?: string;
}) {
  const v3 = resolveIconSpec(name);
  const use20 = Boolean(v3 && size >= 20);
  const aspect = v3?.aspect ?? 1;
  const baseW = (use20 ? 20 : 16) * aspect;
  const baseH = use20 ? 20 : 16;

  return (
    <svg
      width={size * aspect}
      height={size}
      viewBox={`0 0 ${baseW} ${baseH}`}
      fill="none"
      stroke="currentColor"
      strokeWidth="1.5"
      strokeLinecap="round"
      strokeLinejoin="round"
      className={className}
      aria-hidden="true"
      focusable="false"
    >
      {v3
        ? use20
          ? v3.s20
          : v3.s16
        : UTILITY_PATHS[name as keyof typeof UTILITY_PATHS]}
    </svg>
  );
}
