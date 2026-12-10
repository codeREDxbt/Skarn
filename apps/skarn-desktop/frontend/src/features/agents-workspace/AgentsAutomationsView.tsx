import { useSyncExternalStore } from 'react';
import { WorkflowsGlyph } from '../../components/icons';
import { WorkflowsPanel } from '../workflows/WorkflowsPanel';
import { workflowsStore, type WorkflowsStore } from '../workflows/workflows-store';
import './agents-customizations.css';

export type AgentsAutomationsViewProps = {
  store?: WorkflowsStore;
};

export function AgentsAutomationsView({ store }: AgentsAutomationsViewProps) {
  const activeStore = store ?? workflowsStore;
  const state = useSyncExternalStore(activeStore.subscribe, activeStore.getSnapshot);
  const activeCount = state.runs.filter(
    (run) => run.status === 'running' || run.status === 'queued' || run.status === 'awaiting_approval',
  ).length;
  const totalRuns = state.runs.length;
  const statusTone = activeCount > 0 ? 'is-info' : 'is-neutral';

  return (
    <section className="agents-automations" aria-label="Automations">
      <div className="agents-view-container">
        <header className="agents-view-header">
          <div className="agents-view-header-main">
            <span className="agents-view-icon-badge" aria-hidden="true">
              <WorkflowsGlyph size={16} />
            </span>
            <div className="agents-view-heading">
              <h1>Automations</h1>
              <p>
                Follow approved workflow runs, review approvals, and inspect results. Start workflows by approving a workflow script in chat.
              </p>
            </div>
          </div>
          <div className="agents-view-header-actions">
            <span className={`agents-view-status-pill tabular-nums ${statusTone}`}>
              {activeCount > 0
                ? `${activeCount} active · ${totalRuns} ${totalRuns === 1 ? 'run' : 'runs'}`
                : `${totalRuns} ${totalRuns === 1 ? 'run' : 'runs'}`}
            </span>
          </div>
        </header>
        <div className="agents-automations-surface">
          <WorkflowsPanel store={store} />
        </div>
      </div>
    </section>
  );
}
