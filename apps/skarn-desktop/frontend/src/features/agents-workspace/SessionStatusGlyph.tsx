import { ProblemsDiagGlyph } from '../../components/icons';
import type { SessionRowStatus } from './session-navigation';

export type SessionStatusGlyphProps = {
  status: SessionRowStatus;
};

/**
 * Fixed 14px leading status slot for Antigravity-clean sidebar session rows.
 * Zero bordered text badges; strictly mutually exclusive status glyphs.
 */
export function SessionStatusGlyph({ status }: SessionStatusGlyphProps) {
  if (status === 'working') {
    return (
      <span
        className="session-status-slot is-working"
        data-status="working"
        title="Running"
      >
        <svg
          className="session-status-spinner"
          width="12"
          height="12"
          viewBox="0 0 16 16"
          fill="none"
          aria-hidden="true"
        >
          <circle cx="8" cy="8" r="5.5" stroke="var(--grid-major)" strokeWidth="1.5" />
          <path
            d="M 8 2.5 A 5.5 5.5 0 1 1 2.5 8"
            stroke="currentColor"
            strokeWidth="1.6"
            strokeLinecap="round"
          />
        </svg>
      </span>
    );
  }

  if (status === 'needs_approval') {
    return (
      <span
        className="session-status-slot is-needs-approval"
        data-status="needs_approval"
        title="Action required"
      >
        <ProblemsDiagGlyph size={12} aria-hidden="true" />
      </span>
    );
  }

  if (status === 'error') {
    return (
      <span
        className="session-status-slot is-error"
        data-status="error"
        title="Last turn failed"
      >
        <svg
          width="12"
          height="12"
          viewBox="0 0 16 16"
          fill="none"
          aria-hidden="true"
        >
          <circle cx="8" cy="8" r="5.5" stroke="currentColor" strokeWidth="1.5" />
          <path d="M8 5.2V8.6" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
          <circle cx="8" cy="11" r="0.85" fill="currentColor" />
        </svg>
      </span>
    );
  }

  if (status === 'unread') {
    return (
      <span
        className="session-status-slot is-unread"
        data-status="unread"
        title="Unread"
      >
        <span className="session-status-unread-dot" aria-hidden="true" />
      </span>
    );
  }

  return (
    <span
      className="session-status-slot is-idle"
      data-status="idle"
      aria-hidden="true"
    />
  );
}
