import { useEffect, useId, useState, useSyncExternalStore } from 'react';
import type { BootstrapState } from '../../bridge/bridge';
import {
  BlockedShieldGlyph,
  ProblemsDiagGlyph,
  RulesScrollGlyph,
  Setting2,
  VerifiedCheckGlyph,
} from '../../components/icons';
import { agentStore } from '../agent/agent-store';
import './agents-customizations.css';

export type AgentsCustomizationsViewProps = {
  bootstrap?: BootstrapState;
  onOpenConnect?: () => void;
  onOpenSettings?: () => void;
};

/**
 * Single surviving Customizations scope: global agent instructions saved in
 * `agent-preferences.json`. Providers live in `Settings -> Providers`, and
 * model + reasoning effort live in the Composer.
 */
export function AgentsCustomizationsView({ onOpenSettings }: AgentsCustomizationsViewProps) {
  const agent = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const id = useId();
  const sharedInstructions = agent.modelSettings.systemInstructions;
  const [instructionsDraft, setInstructionsDraft] = useState({
    value: sharedInstructions,
    base: sharedInstructions,
  });
  const instructions = instructionsDraft.value;
  const instructionsConflict =
    instructionsDraft.base !== sharedInstructions && instructions !== sharedInstructions;
  const isDirty = instructions !== sharedInstructions;
  const [feedback, setFeedback] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    setInstructionsDraft((draft) =>
      draft.value === draft.base || draft.value === sharedInstructions
        ? { value: sharedInstructions, base: sharedInstructions }
        : draft,
    );
  }, [sharedInstructions]);

  const saveInstructions = async () => {
    setFeedback(null);
    setError(null);
    setBusy(true);
    try {
      await agentStore.updateModelSettings({ systemInstructions: instructions });
      setInstructionsDraft({ value: instructions, base: instructions });
      setFeedback('Instructions saved for subsequent requests.');
    } catch (cause) {
      setError(`Preference update failed: ${cause instanceof Error ? cause.message : String(cause)}`);
    } finally {
      setBusy(false);
    }
  };

  const handleOpenSettings = () => {
    if (onOpenSettings) {
      onOpenSettings();
    } else {
      window.dispatchEvent(new CustomEvent('skarn:open-settings'));
    }
  };

  const lineCount = instructions ? instructions.split(/\r?\n/).length : 0;
  const statusTone = instructionsConflict
    ? 'is-warn'
    : busy
      ? 'is-info'
      : isDirty
        ? 'is-warn'
        : 'is-ok';
  const statusLabel = instructionsConflict
    ? 'Sync conflict'
    : busy
      ? 'Saving…'
      : isDirty
        ? 'Unsaved changes'
        : 'Synced';

  return (
    <section className="agents-customizations" aria-labelledby={`${id}-title`}>
      <div className="agents-view-container">
        <header className="agents-view-header">
          <div className="agents-view-header-main">
            <span className="agents-view-icon-badge" aria-hidden="true">
              <RulesScrollGlyph size={16} />
            </span>
            <div className="agents-view-heading">
              <h1 id={`${id}-title`}>Customizations</h1>
              <p>Global agent instructions. Changes apply to subsequent requests, not an ongoing turn.</p>
            </div>
          </div>
          <div className="agents-view-header-actions">
            <button
              type="button"
              className="agents-customizations-secondary-btn"
              onClick={handleOpenSettings}
            >
              <Setting2 size={13} aria-hidden="true" />
              <span>Settings</span>
            </button>
          </div>
        </header>

        {error ? (
          <div className="agents-customizations-banner is-error" role="alert">
            <BlockedShieldGlyph size={14} aria-hidden="true" />
            <span>{error}</span>
          </div>
        ) : null}
        {feedback ? (
          <div className="agents-customizations-banner is-success" role="status">
            <VerifiedCheckGlyph size={14} aria-hidden="true" />
            <span>{feedback}</span>
          </div>
        ) : null}

        <fieldset className="agents-customizations-card" disabled={busy}>
          <legend className="agents-sr-only">Global instructions</legend>
          <div className="agents-customizations-card-header">
            <div className="agents-customizations-card-title-group">
              <h2>Global instructions</h2>
              <span className="agents-customizations-card-subtitle">
                Saved to agent-preferences.json and shared between peer windows.
              </span>
            </div>
            <span className={`agents-view-status-pill ${statusTone}`}>{statusLabel}</span>
          </div>

          <label className="agents-customizations-field-label" htmlFor={`${id}-instructions`}>
            Instructions
          </label>
          <textarea
            id={`${id}-instructions`}
            rows={8}
            value={instructions}
            onChange={(event) => {
              setFeedback(null);
              setInstructionsDraft({ ...instructionsDraft, value: event.target.value });
            }}
            placeholder="Describe your preferred coding style, constraints, and workflow."
            aria-describedby={instructionsConflict ? `${id}-instructions-conflict` : `${id}-instructions-hint`}
          />

          {instructionsConflict ? (
            <div className="agents-customizations-conflict">
              <div className="agents-customizations-conflict-body">
                <ProblemsDiagGlyph size={14} aria-hidden="true" />
                <p id={`${id}-instructions-conflict`} role="status">
                  Shared instructions changed while you were editing. Your unsaved draft is preserved. Saving replaces the shared instructions.
                </p>
              </div>
              <button
                type="button"
                className="agents-customizations-secondary-btn"
                onClick={() =>
                  setInstructionsDraft({ value: sharedInstructions, base: sharedInstructions })
                }
              >
                Use shared instructions
              </button>
            </div>
          ) : null}

          <div className="agents-customizations-card-footer">
            <div className="agents-customizations-footer-meta">
              <span id={`${id}-instructions-hint`}>
                Saved to agent-preferences.json and shared between windows. Changes apply to subsequent requests.
              </span>
              <span className="agents-customizations-counter tabular-nums">
                {instructions.length} chars · {lineCount} {lineCount === 1 ? 'line' : 'lines'}
              </span>
            </div>
            <div className="agents-customizations-actions">
              {isDirty && !instructionsConflict ? (
                <button
                  type="button"
                  className="agents-customizations-secondary-btn"
                  onClick={() => {
                    setFeedback(null);
                    setError(null);
                    setInstructionsDraft({ value: sharedInstructions, base: sharedInstructions });
                  }}
                >
                  Reset draft
                </button>
              ) : null}
              <button
                type="button"
                className="agents-customizations-primary-btn"
                disabled={!isDirty}
                onClick={() => void saveInstructions()}
              >
                Save instructions
              </button>
            </div>
          </div>
        </fieldset>
      </div>
    </section>
  );
}
