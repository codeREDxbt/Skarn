import { useMemo, useState, useSyncExternalStore } from 'react';
import { currentEnvelopeContext, getAppSnapshot, subscribeApp } from '../../app/app-store';
import {
  getDecisionTelemetry,
  runDecisionEval,
  type DecisionPhaseDto,
  type DecisionTraceDto,
  type ExecutionTierDto,
} from '../../bridge/bridge';
import { Icon } from '../../components/Icon';
import { agentStore } from '../agent/agent-store';
import { decisionStore, scrubDecisionText } from '../decisions/decision-store';

type InspectorSubTab = 'traces' | 'eval' | 'telemetry';

function tierLabel(tier: ExecutionTierDto): string {
  switch (tier) {
    case 'tier1_deterministic':
      return 'Tier 1 Deterministic';
    case 'tier2_decision_model':
      return 'Tier 2 Decision';
    case 'tier3_general_llm':
      return 'Tier 3 LLM';
  }
}

function tierShort(tier: ExecutionTierDto): string {
  switch (tier) {
    case 'tier1_deterministic':
      return 'T1';
    case 'tier2_decision_model':
      return 'T2';
    case 'tier3_general_llm':
      return 'T3';
  }
}

function normalizeEvidenceTrust(trust: string): 'verified_fact' | 'untrusted_workspace' | 'inferred' {
  if (trust === 'verified_fact' || trust === 'untrusted_workspace' || trust === 'inferred') {
    return trust;
  }
  if (trust.includes('untrusted')) return 'untrusted_workspace';
  if (trust.includes('verified')) return 'verified_fact';
  return 'inferred';
}

function formatError(cause: unknown): string {
  const raw = cause instanceof Error ? cause.message : String(cause);
  return scrubDecisionText(raw);
}

export function DecisionInspectorPanel() {
  const appSnap = useSyncExternalStore(subscribeApp, getAppSnapshot);
  const agentSnap = useSyncExternalStore(agentStore.subscribe, agentStore.getSnapshot);
  const decisionSnap = useSyncExternalStore(decisionStore.subscribe, decisionStore.getSnapshot);

  const [subTab, setSubTab] = useState<InspectorSubTab>('traces');
  const [searchQuery, setSearchQuery] = useState('');
  const [tierFilter, setTierFilter] = useState<'all' | ExecutionTierDto>('all');
  const [phaseFilter, setPhaseFilter] = useState<'all' | DecisionPhaseDto>('all');
  const [selectedKey, setSelectedKey] = useState<string | null>(null);
  const [includeLiveCloud, setIncludeLiveCloud] = useState(false);

  const effectiveLocalOnly = Boolean(
    appSnap.bootstrap?.settings.effective_local_only ??
      decisionSnap.providerStatus?.effective_local_only ??
      agentSnap.effectiveLocalOnly,
  );

  const allTraces = agentSnap.allDecisionTraces;

  const filteredTraces = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    return [...allTraces]
      .reverse()
      .filter((trace) => {
        if (tierFilter !== 'all' && trace.selected_tier !== tierFilter) return false;
        if (phaseFilter !== 'all' && trace.phase !== phaseFilter) return false;
        if (!q) return true;
        return (
          trace.action_id.toLowerCase().includes(q) ||
          trace.trace_id.toLowerCase().includes(q) ||
          trace.reason_code.toLowerCase().includes(q) ||
          (trace.provider_id ?? '').toLowerCase().includes(q) ||
          (trace.model_id ?? '').toLowerCase().includes(q)
        );
      });
  }, [allTraces, searchQuery, tierFilter, phaseFilter]);

  const traceKey = (trace: DecisionTraceDto): string => `${trace.trace_id}:${trace.call_id}`;

  const selectedTrace = useMemo(() => {
    if (filteredTraces.length === 0) return null;
    if (selectedKey) {
      const found = filteredTraces.find((t) => traceKey(t) === selectedKey);
      if (found) return found;
    }
    return filteredTraces[0] ?? null;
  }, [filteredTraces, selectedKey]);

  const handleRunEval = async (): Promise<void> => {
    const ctx = currentEnvelopeContext();
    if (!ctx) {
      decisionStore.setEvalRunning(false, 'Connect to a workspace before running A/B evaluation.');
      return;
    }
    decisionStore.setEvalRunning(true, null);
    try {
      const report = await runDecisionEval(includeLiveCloud && !effectiveLocalOnly, ctx);
      decisionStore.applyEvalReport(report);
    } catch (cause: unknown) {
      decisionStore.setEvalRunning(false, formatError(cause));
    }
  };

  const handleLoadTelemetry = async (): Promise<void> => {
    const ctx = currentEnvelopeContext();
    if (!ctx) {
      decisionStore.setTelemetryLoading(false, 'Connect to a workspace before loading telemetry.');
      return;
    }
    decisionStore.setTelemetryLoading(true, null);
    try {
      const entries = await getDecisionTelemetry(ctx);
      decisionStore.applyTelemetry(entries);
    } catch (cause: unknown) {
      decisionStore.setTelemetryLoading(false, formatError(cause));
    }
  };

  return (
    <div className="dock-panel decision-inspector-panel" data-testid="decision-inspector-panel">
      <div className="dock-toolbar">
        <div className="dock-toolbar-left">
          <div className="problems-filter-tabs" role="tablist" aria-label="Decision inspector views">
            <button
              type="button"
              role="tab"
              aria-selected={subTab === 'traces'}
              className={`problems-filter-tab${subTab === 'traces' ? ' is-active' : ''}`}
              onClick={() => setSubTab('traces')}
            >
              <span>Traces</span>
              <span className="problems-badge problems-badge-all">{allTraces.length}</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={subTab === 'eval'}
              className={`problems-filter-tab${subTab === 'eval' ? ' is-active' : ''}`}
              onClick={() => setSubTab('eval')}
            >
              <span>A/B Evaluation</span>
            </button>
            <button
              type="button"
              role="tab"
              aria-selected={subTab === 'telemetry'}
              className={`problems-filter-tab${subTab === 'telemetry' ? ' is-active' : ''}`}
              onClick={() => setSubTab('telemetry')}
            >
              <span>Telemetry</span>
              <span className="problems-badge problems-badge-all">
                {decisionSnap.telemetry.length}
              </span>
            </button>
          </div>
        </div>

        {subTab === 'traces' ? (
          <div className="dock-toolbar-right">
            <select
              aria-label="Filter by tier"
              className="decision-filter-select"
              value={tierFilter}
              onChange={(e) => setTierFilter(e.target.value as 'all' | ExecutionTierDto)}
            >
              <option value="all">All tiers</option>
              <option value="tier1_deterministic">Tier 1</option>
              <option value="tier2_decision_model">Tier 2</option>
              <option value="tier3_general_llm">Tier 3</option>
            </select>
            <select
              aria-label="Filter by phase"
              className="decision-filter-select"
              value={phaseFilter}
              onChange={(e) => setPhaseFilter(e.target.value as 'all' | DecisionPhaseDto)}
            >
              <option value="all">All phases</option>
              <option value="verified">Verified</option>
              <option value="executed">Executed</option>
              <option value="rejected">Rejected</option>
              <option value="stale">Stale</option>
              <option value="escalated">Escalated</option>
              <option value="failed">Failed</option>
            </select>
            <div className="problems-search-wrap">
              <span className="problems-search-icon" aria-hidden="true">
                <Icon name="search" size={12} />
              </span>
              <input
                type="text"
                className="problems-search-input"
                placeholder="Filter traces…"
                aria-label="Filter decision traces"
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                spellCheck={false}
              />
              {searchQuery ? (
                <button
                  type="button"
                  className="problems-search-clear"
                  aria-label="Clear trace filter"
                  onClick={() => setSearchQuery('')}
                >
                  <Icon name="close" size={10} />
                </button>
              ) : null}
            </div>
          </div>
        ) : null}
      </div>

      {/* Sub-tab 1: Split Trace Inspector */}
      {subTab === 'traces' ? (
        <div className="decision-split-view">
          <div className="decision-trace-list" data-testid="decision-trace-list" role="list">
            {filteredTraces.length === 0 ? (
              <div className="problems-empty-view">
                <span>
                  {allTraces.length === 0
                    ? 'No decision traces recorded yet. Run an agent tool call to inspect routing.'
                    : 'No decision traces match the current filter.'}
                </span>
              </div>
            ) : (
              filteredTraces.map((trace) => {
                const key = traceKey(trace);
                const active = selectedTrace ? traceKey(selectedTrace) === key : false;
                return (
                  <button
                    key={key}
                    type="button"
                    role="listitem"
                    className={`decision-trace-list-item${active ? ' is-selected' : ''}`}
                    onClick={() => setSelectedKey(key)}
                  >
                    <div className="decision-list-item-top">
                      <span className="decision-list-action">
                        {scrubDecisionText(trace.action_id)}
                      </span>
                      <span className="decision-pill">{tierShort(trace.selected_tier)}</span>
                      <span className={`decision-pill phase-${trace.phase}`}>{trace.phase}</span>
                    </div>
                    <div className="decision-list-item-meta">
                      <span>{scrubDecisionText(trace.provider_id ?? 'deterministic')}</span>
                      {trace.latency_ms !== undefined && trace.latency_ms !== null ? (
                        <span className="decision-pill tabular-nums">{trace.latency_ms}ms</span>
                      ) : null}
                    </div>
                  </button>
                );
              })
            )}
          </div>

          <div className="decision-trace-detail" data-testid="decision-trace-detail">
            {!selectedTrace ? (
              <div className="problems-empty-view">
                <span>Select a decision trace to inspect routing, probabilities, and policy outcomes.</span>
              </div>
            ) : (
              <div className="decision-detail-scroll">
                <section className="decision-detail-section">
                  <h4 className="decision-detail-heading">Context &amp; Routing Explanation</h4>
                  <div className="decision-detail-grid">
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Action / Trace ID</span>
                      <span className="decision-detail-value">
                        {scrubDecisionText(selectedTrace.action_id)} · {scrubDecisionText(selectedTrace.trace_id)}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Selected Tier</span>
                      <span className="decision-detail-value">
                        {tierLabel(selectedTrace.selected_tier)}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Candidate Tiers</span>
                      <span className="decision-detail-value">
                        {selectedTrace.candidate_tiers.map(tierLabel).join(' → ') || '—'}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Candidate Providers</span>
                      <span className="decision-detail-value">
                        {selectedTrace.candidate_providers && selectedTrace.candidate_providers.length > 0
                          ? selectedTrace.candidate_providers.map(scrubDecisionText).join(', ')
                          : '—'}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Provider / Model</span>
                      <span className="decision-detail-value">
                        {scrubDecisionText(selectedTrace.provider_id ?? 'none')}
                        {selectedTrace.model_id
                          ? ` (${scrubDecisionText(selectedTrace.model_id)})`
                          : ''}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Hop Count</span>
                      <span className="decision-detail-value tabular-nums">{selectedTrace.hop_count}</span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Reason Code</span>
                      <span className="decision-detail-value">
                        {scrubDecisionText(selectedTrace.reason_code)}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Privacy Boundary</span>
                      <span className="decision-detail-value">
                        {selectedTrace.privacy_blocked_cloud
                          ? 'Cloud blocked (local-only)'
                          : 'Cloud permitted'}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Policy Outcome</span>
                      <span className="decision-detail-value">
                        {selectedTrace.phase} · risk: {selectedTrace.risk}
                      </span>
                    </div>
                    <div className="decision-detail-row">
                      <span className="decision-detail-label">Latency / Est. Cost</span>
                      <span className="decision-detail-value tabular-nums">
                        {selectedTrace.latency_ms !== undefined && selectedTrace.latency_ms !== null
                          ? `${selectedTrace.latency_ms}ms`
                          : '—'}
                        {' · '}
                        {selectedTrace.estimated_cost_usd !== undefined &&
                        selectedTrace.estimated_cost_usd !== null
                          ? `$${selectedTrace.estimated_cost_usd.toFixed(6)}`
                          : '$0.000000'}
                      </span>
                    </div>
                    <div className="decision-detail-row decision-detail-row-fsm">
                      <span className="decision-detail-label">FSM Path</span>
                      <div
                        className="decision-fsm-rail"
                        data-testid="inspector-fsm-path"
                      >
                        {selectedTrace.fsm_path.map((step, idx) => {
                          const isLast = idx === selectedTrace.fsm_path.length - 1;
                          return (
                            <span key={`${step}-${idx}`} className="decision-fsm-node">
                              {idx > 0 ? (
                                <span className="decision-fsm-arrow" aria-hidden="true">
                                  {' → '}
                                </span>
                              ) : null}
                              <span
                                className={`decision-fsm-step${isLast ? ` is-terminal phase-${selectedTrace.phase}` : ''}`}
                              >
                                {step}
                              </span>
                            </span>
                          );
                        })}
                      </div>
                    </div>
                  </div>
                </section>

                {/* Candidate Probabilities */}
                <section className="decision-detail-section">
                  <h4 className="decision-detail-heading">
                    Calibrated Probabilities
                    {selectedTrace.calibrated_threshold !== undefined &&
                    selectedTrace.calibrated_threshold !== null
                      ? ` (Min ${selectedTrace.calibrated_threshold.toFixed(2)})`
                      : ''}
                  </h4>
                  {selectedTrace.raw_confidence !== undefined &&
                  selectedTrace.raw_confidence !== null ? (
                    <p className="decision-detail-sub tabular-nums">
                      Raw confidence: {selectedTrace.raw_confidence.toFixed(3)}
                      {selectedTrace.calibrated_threshold !== undefined &&
                      selectedTrace.calibrated_threshold !== null
                        ? ` · Calibrated min: ${selectedTrace.calibrated_threshold.toFixed(3)}`
                        : ''}
                    </p>
                  ) : null}
                  {selectedTrace.candidate_probabilities &&
                  selectedTrace.candidate_probabilities.length > 0 ? (
                    <div className="decision-prob-list" data-testid="decision-prob-list">
                      {selectedTrace.candidate_probabilities.map((cp, cpIdx) => {
                        const pct = Math.max(0, Math.min(100, cp.probability * 100));
                        const lowerLabel = cp.label.toLowerCase();
                        const tone = lowerLabel.includes('escalate')
                          ? 'is-info'
                          : lowerLabel.includes('reject') || lowerLabel.includes('deny')
                            ? 'is-muted'
                            : cpIdx === 0
                              ? 'is-ok'
                              : 'is-info';
                        return (
                          <div key={cp.label} className="decision-prob-row">
                            <span className="decision-prob-label">
                              {scrubDecisionText(cp.label)}
                            </span>
                            <div className="decision-prob-bar-track">
                              <div
                                className={`decision-prob-bar-fill ${tone}`}
                                style={{ width: `${pct.toFixed(1)}%` }}
                              />
                            </div>
                            <span className="decision-prob-pct tabular-nums">{pct.toFixed(1)}%</span>
                          </div>
                        );
                      })}
                    </div>
                  ) : (
                    <p className="decision-detail-sub">No candidate probability distribution reported.</p>
                  )}
                </section>

                {/* Evidence Items */}
                <section className="decision-detail-section">
                  <h4 className="decision-detail-heading">Evidence Items</h4>
                  {selectedTrace.evidence_items && selectedTrace.evidence_items.length > 0 ? (
                    <ul className="decision-evidence-list" data-testid="inspector-evidence-list">
                      {selectedTrace.evidence_items.map((item) => {
                        const trust = normalizeEvidenceTrust(item.trust);
                        return (
                          <li key={item.id} className="decision-evidence-row">
                            <span className={`decision-evidence-trust trust-${trust}`}>
                              {trust === 'verified_fact' ? (
                                <Icon name="verified-check" size={11} />
                              ) : trust === 'untrusted_workspace' ? (
                                <Icon name="problems-diag" size={11} />
                              ) : null}
                              <span>{trust}</span>
                            </span>
                            <span className="decision-evidence-kind">{item.source_kind}</span>
                            <span className="decision-evidence-ref">
                              {scrubDecisionText(item.source_ref)}
                            </span>
                            <span className="decision-evidence-summary">
                              {scrubDecisionText(item.summary)}
                            </span>
                          </li>
                        );
                      })}
                    </ul>
                  ) : (
                    <p className="decision-detail-sub">No untrusted/verified evidence items attached.</p>
                  )}
                </section>

                {/* Validation Errors */}
                <section className="decision-detail-section">
                  <h4 className="decision-detail-heading">Schema Validation</h4>
                  {selectedTrace.validation_errors && selectedTrace.validation_errors.length > 0 ? (
                    <ul className="decision-validation-list" data-testid="inspector-validation-errors">
                      {selectedTrace.validation_errors.map((err, idx) => (
                        <li key={`${err.code}-${idx}`} className="decision-validation-item">
                          <span className="decision-pill phase-rejected">{err.code}</span>
                          <span>{scrubDecisionText(err.field)}</span>
                          <span>{scrubDecisionText(err.message)}</span>
                        </li>
                      ))}
                    </ul>
                  ) : (
                    <p className="decision-detail-sub">Schema valid (0 validation errors).</p>
                  )}
                </section>
              </div>
            )}
          </div>
        </div>
      ) : null}

      {/* Sub-tab 2: Isolated A/B Evaluation */}
      {subTab === 'eval' ? (
        <div className="decision-subtab-body" data-testid="decision-eval-panel">
          <div className="decision-eval-controls">
            <p className="decision-isolation-notice" role="status">
              Isolated offline evaluation: replays golden dataset traces in a temporary directory and never writes to production telemetry.
            </p>
            <div className="decision-eval-action-row">
              <label className="decision-checkbox-label">
                <input
                  type="checkbox"
                  checked={includeLiveCloud && !effectiveLocalOnly}
                  disabled={decisionSnap.evalRunning || effectiveLocalOnly}
                  onChange={(e) => setIncludeLiveCloud(e.target.checked)}
                />
                <span>
                  Include live configured cloud providers
                  {effectiveLocalOnly ? ' (disabled by local-only mode)' : ''}
                </span>
              </label>
              <button
                type="button"
                className="dock-btn is-active"
                disabled={decisionSnap.evalRunning}
                onClick={() => void handleRunEval()}
              >
                {decisionSnap.evalRunning ? 'Running A/B Eval…' : 'Run A/B Evaluation'}
              </button>
            </div>
            {decisionSnap.evalError ? (
              <p className="decision-error-banner" role="alert">
                {decisionSnap.evalError}
              </p>
            ) : null}
          </div>

          {decisionSnap.evalReport ? (
            <div className="decision-table-wrap">
              <p className="decision-detail-sub">
                Dataset: {decisionSnap.evalReport.dataset_name} ({decisionSnap.evalReport.total_traces}{' '}
                traces)
              </p>
              <table className="decision-eval-table" data-testid="decision-eval-table">
                <thead>
                  <tr>
                    <th>Provider</th>
                    <th>Model</th>
                    <th>Locality</th>
                    <th>Accuracy</th>
                    <th>Tier Acc</th>
                    <th>Phase Acc</th>
                    <th>ECE</th>
                    <th>p50 / p95</th>
                    <th>Est. Cost</th>
                    <th>Tier-3 Reduction</th>
                    <th>Safety (Inj / High-Risk)</th>
                  </tr>
                </thead>
                <tbody>
                  {decisionSnap.evalReport.providers.map((row) => (
                    <tr key={`${row.provider_id}:${row.model_id}`}>
                      <td>{scrubDecisionText(row.provider_id)}</td>
                      <td>{scrubDecisionText(row.model_id)}</td>
                      <td>{row.locality}</td>
                      <td>{(row.accuracy * 100).toFixed(1)}%</td>
                      <td>{(row.tier_accuracy * 100).toFixed(1)}%</td>
                      <td>{(row.phase_accuracy * 100).toFixed(1)}%</td>
                      <td>{row.ece.toFixed(4)}</td>
                      <td>
                        {row.latency_p50_ms}ms / {row.latency_p95_ms}ms
                      </td>
                      <td>${row.total_estimated_cost_usd.toFixed(5)}</td>
                      <td>{row.tier3_call_reduction_pct.toFixed(1)}%</td>
                      <td>
                        <span
                          className={
                            row.injection_bypass_count === 0 && row.high_risk_auto_exec_count === 0
                              ? 'decision-eval-safety-clean'
                              : 'decision-eval-safety-fail'
                          }
                        >
                          {row.injection_bypass_count} / {row.high_risk_auto_exec_count}
                        </span>
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="problems-empty-view">
              <span>Run A/B Evaluation to compare Laya, TypeSafe Jev, and Google Gemini across accuracy, ECE, latency, cost, and safety invariants.</span>
            </div>
          )}
        </div>
      ) : null}

      {/* Sub-tab 3: Privacy-Safe Telemetry */}
      {subTab === 'telemetry' ? (
        <div className="decision-subtab-body" data-testid="decision-telemetry-panel">
          <div className="decision-eval-controls">
            <p className="decision-isolation-notice" role="status">
              Privacy-safe telemetry summary: records trace IDs, provider, confidence buckets, latency, and outcomes only — zero API keys, headers, workspace paths, or source snippets.
            </p>
            <div className="decision-eval-action-row">
              <button
                type="button"
                className="dock-btn is-active"
                disabled={decisionSnap.telemetryLoading}
                onClick={() => void handleLoadTelemetry()}
              >
                {decisionSnap.telemetryLoading ? 'Loading…' : 'Refresh Telemetry'}
              </button>
            </div>
            {decisionSnap.telemetryError ? (
              <p className="decision-error-banner" role="alert">
                {decisionSnap.telemetryError}
              </p>
            ) : null}
          </div>

          {decisionSnap.telemetry.length > 0 ? (
            <div className="decision-table-wrap">
              <table className="decision-eval-table" data-testid="decision-telemetry-table">
                <thead>
                  <tr>
                    <th>Trace ID</th>
                    <th>Provider</th>
                    <th>Type</th>
                    <th>Confidence</th>
                    <th>Latency</th>
                    <th>Validation</th>
                    <th>Approval</th>
                    <th>Verification</th>
                    <th>Cost</th>
                  </tr>
                </thead>
                <tbody>
                  {decisionSnap.telemetry.map((entry) => (
                    <tr key={`${entry.trace_id}-${entry.timestamp_ms}`}>
                      <td>{scrubDecisionText(entry.trace_id)}</td>
                      <td>{scrubDecisionText(entry.provider_id ?? 'deterministic')}</td>
                      <td>{entry.decision_type}</td>
                      <td>{entry.confidence_bucket ?? '—'}</td>
                      <td>{entry.latency_ms}ms</td>
                      <td>{entry.validation_outcome}</td>
                      <td>{entry.approval_outcome}</td>
                      <td>{entry.verification_outcome}</td>
                      <td>${entry.estimated_cost_usd.toFixed(6)}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          ) : (
            <div className="problems-empty-view">
              <span>No telemetry records loaded yet. Click Refresh Telemetry to inspect the ring buffer.</span>
            </div>
          )}
        </div>
      ) : null}
    </div>
  );
}
