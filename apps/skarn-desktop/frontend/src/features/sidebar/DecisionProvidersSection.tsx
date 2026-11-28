import { useEffect, useMemo, useState, useSyncExternalStore, type FC } from 'react';
import {
  deleteDecisionProviderKey,
  getDecisionTelemetry,
  installLaya,
  probeLayaHardware,
  rollbackLaya,
  selfTestLaya,
  setDecisionProviderKey,
  testDecisionProvider,
  uninstallLaya,
  type BootstrapState,
  type CustomAuthHeaderModeDto,
  type DecisionProviderConfigPatchDto,
  type DecisionProviderKindDto,
  type DecisionProviderStatusDto,
  type EnvelopeContext,
  type GeminiTierModeDto,
  type LayaProfileDto,
} from '../../bridge/bridge';
import { decisionStore, scrubDecisionText } from '../decisions/decision-store';

export interface DecisionProvidersSectionProps {
  bootstrap: BootstrapState;
  context: EnvelopeContext;
  effectiveLocalOnly: boolean;
  saving: boolean;
  onPatchDecisionProviders: (patch: DecisionProviderConfigPatchDto) => Promise<void> | void;
}

const DEFAULT_PROVIDER_ORDER: DecisionProviderKindDto[] = ['laya', 'jev', 'gemini', 'custom'];

const PROVIDER_LABELS: Record<DecisionProviderKindDto, string> = {
  laya: 'Laya (Local)',
  jev: 'TypeSafe Jev',
  gemini: 'Google Gemini Decisions',
  custom: 'Custom Decision Endpoint',
};

const LAYA_PROFILE_OPTIONS: Array<{ value: LayaProfileDto; label: string }> = [
  { value: 'recommended', label: 'Recommended' },
  { value: 'cpu_only', label: 'CPU-only' },
  { value: 'gpu_accelerated', label: 'GPU-accelerated' },
  { value: 'custom_model', label: 'Custom model' },
  { value: 'not_now', label: 'Not now' },
];

function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return '0 B';
  const gb = bytes / (1024 * 1024 * 1024);
  if (gb >= 1) return `${gb.toFixed(1)} GB`;
  const mb = bytes / (1024 * 1024);
  return `${Math.round(mb)} MB`;
}

function defaultStatusFromBootstrap(bootstrap: BootstrapState, effectiveLocalOnly: boolean): DecisionProviderStatusDto {
  const s = bootstrap.settings;
  if (s.decision_providers) return s.decision_providers;
  return {
    laya: {
      lifecycle: { state: 'not_installed' },
      selected_profile: 'recommended',
      active_version: null,
      previous_version: null,
      hardware: null,
      last_self_test: null,
    },
    laya_enabled: true,
    jev_enabled: false,
    jev_model: 'jev-latest',
    jev_base_url: 'https://api.typesafe.ai/v1/systemone',
    jev_key_configured: Boolean(s.jev_key_configured),
    gemini_enabled: false,
    gemini_model: 'gemini-decision-1',
    gemini_base_url: 'https://generativelanguage.googleapis.com/v1beta/decisions',
    gemini_tier_mode: 'paid',
    gemini_free_tier_acknowledged: false,
    gemini_key_configured: Boolean(s.gemini_key_configured),
    custom_enabled: false,
    custom_endpoint_url: '',
    custom_model_id: '',
    custom_auth_header_mode: 'bearer',
    custom_decision_key_configured: Boolean(s.custom_decision_key_configured),
    provider_order: [...DEFAULT_PROVIDER_ORDER],
    workspace_provider_order: null,
    effective_provider_order: [...DEFAULT_PROVIDER_ORDER],
    effective_local_only: effectiveLocalOnly,
  };
}

function formatError(cause: unknown): string {
  const raw = cause instanceof Error ? cause.message : String(cause);
  return scrubDecisionText(raw);
}

function normalizeOrder(order: string[] | null | undefined): DecisionProviderKindDto[] {
  const seen = new Set<DecisionProviderKindDto>();
  const out: DecisionProviderKindDto[] = [];
  for (const item of order ?? []) {
    if (
      (item === 'laya' || item === 'jev' || item === 'gemini' || item === 'custom') &&
      !seen.has(item)
    ) {
      seen.add(item);
      out.push(item);
    }
  }
  for (const fallback of DEFAULT_PROVIDER_ORDER) {
    if (!seen.has(fallback)) out.push(fallback);
  }
  return out;
}

export const DecisionProvidersSection: FC<DecisionProvidersSectionProps> = ({
  bootstrap,
  context,
  effectiveLocalOnly,
  saving,
  onPatchDecisionProviders,
}) => {
  const decisionSnap = useSyncExternalStore(decisionStore.subscribe, decisionStore.getSnapshot);
  const bootstrapStatus = defaultStatusFromBootstrap(bootstrap, effectiveLocalOnly);
  const status = decisionSnap.providerStatus ?? bootstrapStatus;
  const hardware = status.laya.hardware ?? decisionSnap.hardwareProbe ?? null;
  const lastSelfTest = status.laya.last_self_test ?? decisionSnap.lastSelfTest ?? null;
  const localOnlyLocked = effectiveLocalOnly || status.effective_local_only;

  const [busyAction, setBusyAction] = useState<string | null>(null);
  const [actionError, setActionError] = useState<string | null>(null);

  // Ephemeral write-only secret input drafts (cleared immediately on save; never persisted).
  const [jevKeyDraft, setJevKeyDraft] = useState('');
  const [geminiKeyDraft, setGeminiKeyDraft] = useState('');
  const [customKeyDraft, setCustomKeyDraft] = useState('');

  // Editable config drafts synced from authoritative status.
  const [layaProfile, setLayaProfile] = useState<LayaProfileDto>(status.laya.selected_profile);
  const [jevModelDraft, setJevModelDraft] = useState(status.jev_model);
  const [jevBaseUrlDraft, setJevBaseUrlDraft] = useState(status.jev_base_url);
  const [geminiModelDraft, setGeminiModelDraft] = useState(status.gemini_model);
  const [geminiBaseUrlDraft, setGeminiBaseUrlDraft] = useState(status.gemini_base_url);
  const [customEndpointDraft, setCustomEndpointDraft] = useState(status.custom_endpoint_url);
  const [customModelDraft, setCustomModelDraft] = useState(status.custom_model_id);

  useEffect(() => {
    setLayaProfile(status.laya.selected_profile);
    setJevModelDraft(status.jev_model);
    setJevBaseUrlDraft(status.jev_base_url);
    setGeminiModelDraft(status.gemini_model);
    setGeminiBaseUrlDraft(status.gemini_base_url);
    setCustomEndpointDraft(status.custom_endpoint_url);
    setCustomModelDraft(status.custom_model_id);
  }, [
    status.laya.selected_profile,
    status.jev_model,
    status.jev_base_url,
    status.gemini_model,
    status.gemini_base_url,
    status.custom_endpoint_url,
    status.custom_model_id,
  ]);

  const globalOrder = useMemo(() => normalizeOrder(status.provider_order), [status.provider_order]);
  const workspaceOrder = useMemo(
    () => (status.workspace_provider_order ? normalizeOrder(status.workspace_provider_order) : null),
    [status.workspace_provider_order],
  );

  const jevTelemetry = useMemo(() => {
    const entries = decisionSnap.telemetry.filter((e) =>
      (e.provider_id ?? '').toLowerCase().includes('jev'),
    );
    const totalCost = entries.reduce((sum, e) => sum + e.estimated_cost_usd, 0);
    const avgLatency =
      entries.length > 0
        ? Math.round(entries.reduce((sum, e) => sum + e.latency_ms, 0) / entries.length)
        : null;
    return { count: entries.length, totalCost, avgLatency };
  }, [decisionSnap.telemetry]);

  const geminiTelemetry = useMemo(() => {
    const entries = decisionSnap.telemetry.filter((e) =>
      (e.provider_id ?? '').toLowerCase().includes('gemini'),
    );
    const totalCost = entries.reduce((sum, e) => sum + e.estimated_cost_usd, 0);
    return { count: entries.length, totalCost };
  }, [decisionSnap.telemetry]);

  const runAction = async (label: string, fn: () => Promise<void>): Promise<void> => {
    setActionError(null);
    setBusyAction(label);
    try {
      await fn();
    } catch (cause: unknown) {
      setActionError(formatError(cause));
    } finally {
      setBusyAction(null);
    }
  };

  const handleSaveKey = async (
    provider: DecisionProviderKindDto,
    draft: string,
    clearDraft: () => void,
  ): Promise<void> => {
    const trimmed = draft.trim();
    if (!trimmed) {
      setActionError('Enter a key before saving.');
      return;
    }
    await runAction(`save-${provider}-key`, async () => {
      const nextStatus = await setDecisionProviderKey(provider, trimmed, context);
      clearDraft();
      decisionStore.applyProviderStatus(nextStatus);
    });
  };

  const handleClearKey = async (
    provider: DecisionProviderKindDto,
    clearDraft: () => void,
  ): Promise<void> => {
    await runAction(`clear-${provider}-key`, async () => {
      const nextStatus = await deleteDecisionProviderKey(provider, context);
      clearDraft();
      decisionStore.applyProviderStatus(nextStatus);
    });
  };

  const handleTestProvider = async (provider: DecisionProviderKindDto): Promise<void> => {
    await runAction(`test-${provider}`, async () => {
      const res = await testDecisionProvider(provider, context);
      decisionStore.applyTestResult({
        ...res,
        message: scrubDecisionText(res.message),
      });
    });
  };

  const moveOrder = (
    list: DecisionProviderKindDto[],
    index: number,
    delta: -1 | 1,
    scope: 'global' | 'workspace',
  ): void => {
    const target = index + delta;
    if (target < 0 || target >= list.length) return;
    const next = [...list];
    const [item] = next.splice(index, 1);
    if (!item) return;
    next.splice(target, 0, item);
    if (scope === 'global') {
      void onPatchDecisionProviders({ provider_order: next });
    } else {
      void onPatchDecisionProviders({ workspace_provider_order: next });
    }
  };

  const lifecycle = status.laya.lifecycle;
  const lifecycleLabel =
    lifecycle.state === 'not_installed'
      ? 'Not Installed'
      : lifecycle.state === 'installing'
        ? `Installing ${lifecycle.progress_pct}%`
        : lifecycle.state === 'ready'
          ? `Ready (${lifecycle.version})`
          : 'Failed';
  const lifecycleClass =
    lifecycle.state === 'ready'
      ? 'is-connected'
      : lifecycle.state === 'failed'
        ? 'is-error'
        : 'is-disconnected';

  const geminiFreeBlocked =
    status.gemini_tier_mode === 'free' && !status.gemini_free_tier_acknowledged;

  const isBusy = saving || busyAction !== null;

  return (
    <div className="settings-decision-providers" data-testid="decision-providers-section">
      <div className="settings-card-header">
        <span className="settings-card-title">Decision Providers (Tier 2)</span>
        <span className="settings-card-hint">
          Effective order: {status.effective_provider_order.join(' → ')}
        </span>
      </div>

      {localOnlyLocked ? (
        <p
          className="settings-card-hint is-warning"
          role="status"
          data-testid="decision-local-only-lock"
        >
          Local-only privacy mode is active: cloud decision providers (TypeSafe Jev, Google Gemini, Custom) are blocked at the orchestrator boundary.
        </p>
      ) : null}

      {actionError ? (
        <p className="settings-card-hint is-warning" role="alert">
          {actionError}
        </p>
      ) : null}

      {/* 1. Laya (Local Default) Hardware Plate */}
      <div className="settings-card settings-decision-plate" data-testid="decision-provider-laya-card">
        <div className="settings-card-header settings-decision-plate-header">
          <span className="settings-card-title">Laya (Local Default)</span>
          <span
            className={`settings-status-pill ${lifecycleClass}`}
            data-testid="laya-lifecycle-pill"
          >
            {lifecycleLabel}
          </span>
        </div>
        <p className="settings-card-hint">
          On-device Tier 2 decision runtime. Workspace source is never uploaded.
        </p>
        {lifecycle.state === 'failed' ? (
          <p className="settings-card-hint is-warning" role="alert">
            {scrubDecisionText(lifecycle.reason)}
          </p>
        ) : null}
        {lifecycle.state === 'installing' ? (
          <p className="settings-card-hint" role="status">
            Stage: {lifecycle.stage} ({lifecycle.progress_pct}%)
          </p>
        ) : null}

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-laya-enabled">
            Enable Laya
          </label>
          <label className="settings-switch">
            <input
              id="decision-laya-enabled"
              type="checkbox"
              checked={status.laya_enabled}
              disabled={isBusy}
              onChange={(e) => void onPatchDecisionProviders({ laya_enabled: e.target.checked })}
            />
            <span className="switch-slider" />
          </label>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-laya-profile">
            Laya profile
          </label>
          <select
            id="decision-laya-profile"
            aria-label="Laya profile"
            className="settings-select"
            value={layaProfile}
            disabled={isBusy}
            onChange={(e) => {
              const nextProfile = e.target.value as LayaProfileDto;
              setLayaProfile(nextProfile);
              void onPatchDecisionProviders({ laya_profile: nextProfile });
            }}
          >
            {LAYA_PROFILE_OPTIONS.map((opt) => (
              <option key={opt.value} value={opt.value}>
                {opt.label}
              </option>
            ))}
          </select>
        </div>

        <div className="settings-decision-plate-footer">
          <div className="settings-decision-actions">
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy}
              onClick={() =>
                void runAction('probe-laya', async () => {
                  const probe = await probeLayaHardware(context);
                  decisionStore.applyHardwareProbe(probe);
                })
              }
            >
              Probe Hardware
            </button>
            <button
              type="button"
              className="settings-primary-btn"
              disabled={isBusy}
              onClick={() =>
                void runAction('install-laya', async () => {
                  const laya = await installLaya(layaProfile, context);
                  decisionStore.applyLayaStatus(laya);
                })
              }
            >
              Install / Update
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || lifecycle.state !== 'ready'}
              onClick={() =>
                void runAction('selftest-laya', async () => {
                  const report = await selfTestLaya(context);
                  decisionStore.applySelfTestReport(report);
                })
              }
            >
              Self-Test
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !status.laya.previous_version}
              onClick={() =>
                void runAction('rollback-laya', async () => {
                  const laya = await rollbackLaya(context);
                  decisionStore.applyLayaStatus(laya);
                })
              }
            >
              Rollback
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || lifecycle.state === 'not_installed'}
              onClick={() =>
                void runAction('uninstall-laya', async () => {
                  const laya = await uninstallLaya(context);
                  decisionStore.applyLayaStatus(laya);
                })
              }
            >
              Uninstall
            </button>
          </div>

          {hardware ? (
            <div className="settings-decision-meta" data-testid="laya-hardware-summary">
              <span>
                Host: {hardware.os}/{hardware.arch} · {hardware.logical_cpu_cores} cores
              </span>
              <span>
                RAM: {formatBytes(hardware.available_ram_bytes)} free /{' '}
                {formatBytes(hardware.total_ram_bytes)} total
              </span>
              <span>
                GPU: {hardware.gpu_present ? hardware.gpu_name ?? 'Accelerator detected' : 'None'} · Free disk: {formatBytes(hardware.free_disk_bytes)}
              </span>
              <span>Recommended: {hardware.recommended_profile}</span>
            </div>
          ) : null}

          {lastSelfTest ? (
            <p className="settings-card-hint tabular-nums" data-testid="laya-selftest-summary" role="status">
              Self-Test: {lastSelfTest.passed ? 'Passed' : 'Failed'} ({lastSelfTest.checks_run}{' '}
              checks, {lastSelfTest.latency_ms}ms) — {scrubDecisionText(lastSelfTest.detail)}
            </p>
          ) : null}
        </div>
      </div>

      {/* 2. TypeSafe Jev (BYOK) Hardware Plate */}
      <div className="settings-card settings-decision-plate" data-testid="decision-provider-jev-card">
        <div className="settings-card-header settings-decision-plate-header">
          <span className="settings-card-title">TypeSafe Jev (BYOK)</span>
          <span
            className={`settings-status-pill ${
              status.jev_key_configured ? 'is-connected' : 'is-disconnected'
            }`}
            data-testid="jev-key-status-pill"
          >
            {status.jev_key_configured ? 'Key configured' : 'No key'}
          </span>
        </div>
        {localOnlyLocked ? (
          <p className="settings-card-hint is-warning" data-testid="jev-local-only-blocked">
            Blocked by local-only privacy mode.
          </p>
        ) : null}
        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-jev-enabled">
            Enable TypeSafe Jev
          </label>
          <label className="settings-switch">
            <input
              id="decision-jev-enabled"
              type="checkbox"
              checked={status.jev_enabled}
              disabled={isBusy}
              onChange={(e) => void onPatchDecisionProviders({ jev_enabled: e.target.checked })}
            />
            <span className="switch-slider" />
          </label>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-jev-key">
            Jev API key (write-only)
          </label>
          <div className="settings-decision-key-row">
            <input
              id="decision-jev-key"
              aria-label="Jev API key"
              type="password"
              autoComplete="off"
              className="settings-text-input"
              placeholder={status.jev_key_configured ? '•••••••• (saved in keyring)' : 'Enter Jev API key'}
              value={jevKeyDraft}
              disabled={isBusy}
              onChange={(e) => setJevKeyDraft(e.target.value)}
            />
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !jevKeyDraft.trim()}
              onClick={() => void handleSaveKey('jev', jevKeyDraft, () => setJevKeyDraft(''))}
            >
              Save Jev Key
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !status.jev_key_configured}
              onClick={() => void handleClearKey('jev', () => setJevKeyDraft(''))}
            >
              Clear Jev Key
            </button>
          </div>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-jev-model">
            Jev model
          </label>
          <input
            id="decision-jev-model"
            aria-label="Jev model"
            type="text"
            className="settings-text-input"
            value={jevModelDraft}
            disabled={isBusy}
            onChange={(e) => setJevModelDraft(e.target.value)}
            onBlur={() => {
              if (jevModelDraft.trim() && jevModelDraft !== status.jev_model) {
                void onPatchDecisionProviders({ jev_model: jevModelDraft.trim() });
              }
            }}
          />
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-jev-base-url">
            Jev base URL
          </label>
          <input
            id="decision-jev-base-url"
            aria-label="Jev base URL"
            type="text"
            className="settings-text-input"
            value={jevBaseUrlDraft}
            disabled={isBusy}
            onChange={(e) => setJevBaseUrlDraft(e.target.value)}
            onBlur={() => {
              if (jevBaseUrlDraft.trim() && jevBaseUrlDraft !== status.jev_base_url) {
                void onPatchDecisionProviders({ jev_base_url: jevBaseUrlDraft.trim() });
              }
            }}
          />
        </div>

        <div className="settings-decision-plate-footer">
          <div className="settings-decision-actions">
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || localOnlyLocked}
              onClick={() => void handleTestProvider('jev')}
            >
              Test Jev Connection
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy}
              onClick={() =>
                void runAction('load-telemetry', async () => {
                  const entries = await getDecisionTelemetry(context);
                  decisionStore.applyTelemetry(entries);
                })
              }
            >
              Refresh Usage
            </button>
          </div>

          {decisionSnap.testResults.jev ? (
            <p className="settings-card-hint tabular-nums" data-testid="jev-test-result" role="status">
              {decisionSnap.testResults.jev.ok ? 'Connected' : 'Failed'} (
              {decisionSnap.testResults.jev.latency_ms}ms):{' '}
              {scrubDecisionText(decisionSnap.testResults.jev.message)}
            </p>
          ) : null}

          <p className="settings-card-hint tabular-nums">
            Telemetry usage: {jevTelemetry.count} traced call(s)
            {jevTelemetry.avgLatency !== null ? ` · avg ${jevTelemetry.avgLatency}ms` : ''}
            {` · est. $${jevTelemetry.totalCost.toFixed(5)}`}
          </p>
        </div>
      </div>

      {/* 3. Google Gemini Decisions API (BYOK) Hardware Plate */}
      <div className="settings-card settings-decision-plate" data-testid="decision-provider-gemini-card">
        <div className="settings-card-header settings-decision-plate-header">
          <span className="settings-card-title">Google Gemini Decisions API (BYOK)</span>
          <span
            className={`settings-status-pill ${
              status.gemini_key_configured ? 'is-connected' : 'is-disconnected'
            }`}
            data-testid="gemini-key-status-pill"
          >
            {status.gemini_key_configured ? 'Key configured' : 'No key'}
          </span>
        </div>
        {localOnlyLocked ? (
          <p className="settings-card-hint is-warning" data-testid="gemini-local-only-blocked">
            Blocked by local-only privacy mode.
          </p>
        ) : null}

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-gemini-enabled">
            Enable Gemini Decisions
          </label>
          <label className="settings-switch">
            <input
              id="decision-gemini-enabled"
              type="checkbox"
              checked={status.gemini_enabled}
              disabled={isBusy}
              onChange={(e) => void onPatchDecisionProviders({ gemini_enabled: e.target.checked })}
            />
            <span className="switch-slider" />
          </label>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-gemini-key">
            Gemini API key (write-only)
          </label>
          <div className="settings-decision-key-row">
            <input
              id="decision-gemini-key"
              aria-label="Gemini API key"
              type="password"
              autoComplete="off"
              className="settings-text-input"
              placeholder={
                status.gemini_key_configured ? '•••••••• (saved in keyring)' : 'Enter Gemini API key'
              }
              value={geminiKeyDraft}
              disabled={isBusy}
              onChange={(e) => setGeminiKeyDraft(e.target.value)}
            />
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !geminiKeyDraft.trim()}
              onClick={() =>
                void handleSaveKey('gemini', geminiKeyDraft, () => setGeminiKeyDraft(''))
              }
            >
              Save Gemini Key
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !status.gemini_key_configured}
              onClick={() => void handleClearKey('gemini', () => setGeminiKeyDraft(''))}
            >
              Clear Gemini Key
            </button>
          </div>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-gemini-model">
            Gemini model
          </label>
          <select
            id="decision-gemini-model"
            aria-label="Gemini model"
            className="settings-select"
            value={geminiModelDraft}
            disabled={isBusy}
            onChange={(e) => {
              setGeminiModelDraft(e.target.value);
              void onPatchDecisionProviders({ gemini_model: e.target.value });
            }}
          >
            <option value="gemini-decision-1">gemini-decision-1</option>
          </select>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-gemini-base-url">
            Gemini endpoint URL
          </label>
          <input
            id="decision-gemini-base-url"
            aria-label="Gemini endpoint URL"
            type="text"
            className="settings-text-input"
            value={geminiBaseUrlDraft}
            disabled={isBusy}
            onChange={(e) => setGeminiBaseUrlDraft(e.target.value)}
            onBlur={() => {
              if (geminiBaseUrlDraft.trim() && geminiBaseUrlDraft !== status.gemini_base_url) {
                void onPatchDecisionProviders({ gemini_base_url: geminiBaseUrlDraft.trim() });
              }
            }}
          />
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-gemini-tier">
            Gemini API tier
          </label>
          <select
            id="decision-gemini-tier"
            aria-label="Gemini API tier"
            className="settings-select"
            value={status.gemini_tier_mode}
            disabled={isBusy}
            onChange={(e) =>
              void onPatchDecisionProviders({
                gemini_tier_mode: e.target.value as GeminiTierModeDto,
              })
            }
          >
            <option value="paid">Paid tier ($0.10 / 1M input tokens)</option>
            <option value="free">Free tier</option>
          </select>
        </div>

        {status.gemini_tier_mode === 'paid' ? (
          <p className="settings-card-hint">
            Paid tier: $0.10 / 1M input tokens ($0.00 output tokens). Standard 55-day abuse-monitoring retention applies (no ZDR guarantee).
            {geminiTelemetry.count > 0
              ? ` Observed session spend: $${geminiTelemetry.totalCost.toFixed(5)}.`
              : ''}
          </p>
        ) : (
          <div className="settings-decision-disclosure">
            <p className="settings-card-hint is-warning">
              Free-tier disclosure: prompts and workspace evidence sent under Gemini Free tier may be logged and reviewed to improve Google products. Do not use Free tier on sensitive repositories without acknowledgement.
            </p>
            <div className="settings-row">
              <label className="settings-label" htmlFor="decision-gemini-free-ack">
                Acknowledge Gemini Free-tier data retention terms
              </label>
              <input
                id="decision-gemini-free-ack"
                type="checkbox"
                checked={status.gemini_free_tier_acknowledged}
                disabled={isBusy}
                onChange={(e) =>
                  void onPatchDecisionProviders({
                    gemini_free_tier_acknowledged: e.target.checked,
                  })
                }
              />
            </div>
            {geminiFreeBlocked ? (
              <p
                className="settings-card-hint is-warning"
                role="alert"
                data-testid="gemini-free-tier-guard"
              >
                Dispatch blocked: acknowledge Free-tier data-retention terms or switch to Paid tier.
              </p>
            ) : null}
          </div>
        )}

        <div className="settings-decision-plate-footer">
          <div className="settings-decision-actions">
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || localOnlyLocked || geminiFreeBlocked}
              onClick={() => void handleTestProvider('gemini')}
            >
              Test Gemini Connection
            </button>
          </div>

          {decisionSnap.testResults.gemini ? (
            <p className="settings-card-hint tabular-nums" data-testid="gemini-test-result" role="status">
              {decisionSnap.testResults.gemini.ok ? 'Connected' : 'Failed'} (
              {decisionSnap.testResults.gemini.latency_ms}ms
              {decisionSnap.testResults.gemini.estimated_cost_usd !== undefined &&
              decisionSnap.testResults.gemini.estimated_cost_usd !== null
                ? ` · est. $${decisionSnap.testResults.gemini.estimated_cost_usd.toFixed(6)}`
                : ''}
              ): {scrubDecisionText(decisionSnap.testResults.gemini.message)}
            </p>
          ) : null}
        </div>
      </div>

      {/* 4. Custom Decision Provider Hardware Plate */}
      <div className="settings-card settings-decision-plate" data-testid="decision-provider-custom-card">
        <div className="settings-card-header settings-decision-plate-header">
          <span className="settings-card-title">Custom Decision Provider</span>
          <span
            className={`settings-status-pill ${
              status.custom_decision_key_configured ? 'is-connected' : 'is-disconnected'
            }`}
            data-testid="custom-key-status-pill"
          >
            {status.custom_decision_key_configured ? 'Key configured' : 'Optional key'}
          </span>
        </div>
        {localOnlyLocked ? (
          <p className="settings-card-hint is-warning" data-testid="custom-local-only-blocked">
            Blocked by local-only privacy mode.
          </p>
        ) : null}
        <p className="settings-card-hint">
          Structured decision endpoints only (noul / choice / score). Generic chat-completion endpoints are rejected. Requires HTTPS or loopback.
        </p>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-custom-enabled">
            Enable Custom Decision Provider
          </label>
          <label className="settings-switch">
            <input
              id="decision-custom-enabled"
              type="checkbox"
              checked={status.custom_enabled}
              disabled={isBusy}
              onChange={(e) => void onPatchDecisionProviders({ custom_enabled: e.target.checked })}
            />
            <span className="switch-slider" />
          </label>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-custom-endpoint">
            Custom endpoint URL
          </label>
          <input
            id="decision-custom-endpoint"
            aria-label="Custom endpoint URL"
            type="text"
            className="settings-text-input"
            placeholder="https://decisions.example.com/v1/decide"
            value={customEndpointDraft}
            disabled={isBusy}
            onChange={(e) => setCustomEndpointDraft(e.target.value)}
            onBlur={() => {
              if (customEndpointDraft.trim() !== status.custom_endpoint_url) {
                void onPatchDecisionProviders({
                  custom_endpoint_url: customEndpointDraft.trim(),
                });
              }
            }}
          />
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-custom-model">
            Custom model ID
          </label>
          <input
            id="decision-custom-model"
            aria-label="Custom model ID"
            type="text"
            className="settings-text-input"
            placeholder="custom-decision-v1"
            value={customModelDraft}
            disabled={isBusy}
            onChange={(e) => setCustomModelDraft(e.target.value)}
            onBlur={() => {
              if (customModelDraft.trim() !== status.custom_model_id) {
                void onPatchDecisionProviders({ custom_model_id: customModelDraft.trim() });
              }
            }}
          />
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-custom-auth-mode">
            Auth header mode
          </label>
          <select
            id="decision-custom-auth-mode"
            aria-label="Auth header mode"
            className="settings-select"
            value={status.custom_auth_header_mode}
            disabled={isBusy}
            onChange={(e) =>
              void onPatchDecisionProviders({
                custom_auth_header_mode: e.target.value as CustomAuthHeaderModeDto,
              })
            }
          >
            <option value="bearer">Bearer</option>
            <option value="x_api_key">x-api-key</option>
          </select>
        </div>

        <div className="settings-row">
          <label className="settings-label" htmlFor="decision-custom-key">
            Custom API key (write-only)
          </label>
          <div className="settings-decision-key-row">
            <input
              id="decision-custom-key"
              aria-label="Custom API key"
              type="password"
              autoComplete="off"
              className="settings-text-input"
              placeholder={
                status.custom_decision_key_configured
                  ? '•••••••• (saved in keyring)'
                  : 'Optional API key'
              }
              value={customKeyDraft}
              disabled={isBusy}
              onChange={(e) => setCustomKeyDraft(e.target.value)}
            />
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !customKeyDraft.trim()}
              onClick={() =>
                void handleSaveKey('custom', customKeyDraft, () => setCustomKeyDraft(''))
              }
            >
              Save Custom Key
            </button>
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || !status.custom_decision_key_configured}
              onClick={() => void handleClearKey('custom', () => setCustomKeyDraft(''))}
            >
              Clear Custom Key
            </button>
          </div>
        </div>

        <div className="settings-decision-plate-footer">
          <div className="settings-decision-actions">
            <button
              type="button"
              className="settings-secondary-btn"
              disabled={isBusy || localOnlyLocked}
              onClick={() => void handleTestProvider('custom')}
            >
              Test Custom Connection
            </button>
          </div>

          {decisionSnap.testResults.custom ? (
            <p className="settings-card-hint tabular-nums" data-testid="custom-test-result" role="status">
              {decisionSnap.testResults.custom.ok ? 'Connected' : 'Failed'} (
              {decisionSnap.testResults.custom.latency_ms}ms):{' '}
              {scrubDecisionText(decisionSnap.testResults.custom.message)}
            </p>
          ) : null}
        </div>
      </div>

      {/* 5. Routing Order (Global & Per-Workspace) */}
      <div className="settings-card" data-testid="decision-routing-order-card">
        <div className="settings-card-header">
          <span className="settings-card-title">Decision Routing Order</span>
          <span className="settings-card-hint">Max 2 hops</span>
        </div>
        <p className="settings-card-hint">
          Priority order for Tier 2 decision routing. Workspace override takes precedence when set.
        </p>

        <ul className="settings-provider-list" aria-label="Global decision provider order">
          {globalOrder.map((provider, idx) => (
            <li key={`global-${provider}`} className="settings-provider-item">
              <span className="settings-label">
                {idx + 1}. {PROVIDER_LABELS[provider]}
              </span>
              <div className="settings-decision-actions">
                <button
                  type="button"
                  className="settings-secondary-btn"
                  disabled={isBusy || idx === 0}
                  aria-label={`Move ${provider} up in global order`}
                  onClick={() => moveOrder(globalOrder, idx, -1, 'global')}
                >
                  Up
                </button>
                <button
                  type="button"
                  className="settings-secondary-btn"
                  disabled={isBusy || idx === globalOrder.length - 1}
                  aria-label={`Move ${provider} down in global order`}
                  onClick={() => moveOrder(globalOrder, idx, 1, 'global')}
                >
                  Down
                </button>
              </div>
            </li>
          ))}
        </ul>

        <div className="settings-row">
          <span className="settings-label">
            Workspace order override:{' '}
            {workspaceOrder ? workspaceOrder.join(' → ') : 'Inherits global'}
          </span>
          <div className="settings-decision-actions">
            {!workspaceOrder ? (
              <button
                type="button"
                className="settings-secondary-btn"
                disabled={isBusy}
                onClick={() =>
                  void onPatchDecisionProviders({ workspace_provider_order: globalOrder })
                }
              >
                Pin Workspace Order
              </button>
            ) : (
              <button
                type="button"
                className="settings-secondary-btn"
                disabled={isBusy}
                onClick={() =>
                  void onPatchDecisionProviders({ clear_workspace_provider_order: true })
                }
              >
                Clear Workspace Order
              </button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
};
