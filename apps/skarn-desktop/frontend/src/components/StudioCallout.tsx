import type { ReactNode } from 'react';
import { CloseIcon } from './icons';

export type StudioCalloutTone = 'neutral' | 'info' | 'warning' | 'danger' | 'ok';

export type StudioCalloutAction = {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
  variant?: 'default' | 'primary';
};

export type StudioCalloutProps = {
  tone?: StudioCalloutTone;
  headline: ReactNode;
  detail?: ReactNode;
  icon?: ReactNode;
  action?: StudioCalloutAction;
  actions?: ReactNode;
  dismissAction?: {
    label?: string;
    onClick: () => void;
  };
  role?: 'alert' | 'status' | 'region';
  ariaLabel?: string;
  compact?: boolean;
  className?: string;
  testId?: string;
};

/**
 * Unified Studio v3 architectural callout strip:
 * matte mineral surface, 1px hairline border, 2px left accent stripe,
 * concise 1-line headline + optional 1-line detail + optional compact action.
 */
export function StudioCallout({
  tone = 'neutral',
  headline,
  detail,
  icon,
  action,
  actions,
  dismissAction,
  role = tone === 'danger' || tone === 'warning' ? 'alert' : 'status',
  ariaLabel,
  compact = false,
  className,
  testId,
}: StudioCalloutProps) {
  const classes = [
    'studio-callout',
    `tone-${tone}`,
    compact ? 'is-compact' : '',
    className ?? '',
  ]
    .filter(Boolean)
    .join(' ');

  return (
    <div
      className={classes}
      role={role}
      aria-label={ariaLabel}
      data-testid={testId}
      data-tone={tone}
    >
      <div className="studio-callout-main">
        {icon ? (
          <span className="studio-callout-icon" aria-hidden="true">
            {icon}
          </span>
        ) : null}
        <div className="studio-callout-copy">
          <div className="studio-callout-headline">{headline}</div>
          {detail ? <div className="studio-callout-detail">{detail}</div> : null}
        </div>
      </div>

      {(action || actions || dismissAction) ? (
        <div className="studio-callout-actions">
          {action ? (
            <button
              type="button"
              className={`studio-callout-btn${action.variant === 'primary' ? ' is-primary' : ''}`}
              disabled={action.disabled}
              title={action.title}
              onClick={action.onClick}
            >
              {action.label}
            </button>
          ) : null}
          {actions}
          {dismissAction ? (
            <button
              type="button"
              className="studio-callout-dismiss"
              aria-label={dismissAction.label ?? 'Dismiss'}
              title={dismissAction.label ?? 'Dismiss'}
              onClick={dismissAction.onClick}
            >
              <CloseIcon size={12} aria-hidden="true" />
            </button>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export type StudioEmptyStateProps = {
  title: ReactNode;
  detail?: ReactNode;
  action?: StudioCalloutAction;
  compact?: boolean;
  role?: 'status';
  className?: string;
  testId?: string;
};

/**
 * Quiet, scannable Studio v3 empty state without decorative icon circles or card clutter.
 */
export function StudioEmptyState({
  title,
  detail,
  action,
  compact = false,
  role,
  className,
  testId,
}: StudioEmptyStateProps) {
  const classes = ['studio-empty', compact ? 'is-compact' : '', className ?? '']
    .filter(Boolean)
    .join(' ');

  return (
    <div className={classes} role={role} data-testid={testId}>
      <p className="studio-empty-title">{title}</p>
      {detail ? <p className="studio-empty-detail">{detail}</p> : null}
      {action ? (
        <div className="studio-empty-actions">
          <button
            type="button"
            className={`studio-callout-btn${action.variant === 'primary' ? ' is-primary' : ''}`}
            disabled={action.disabled}
            title={action.title}
            onClick={action.onClick}
          >
            {action.label}
          </button>
        </div>
      ) : null}
    </div>
  );
}
