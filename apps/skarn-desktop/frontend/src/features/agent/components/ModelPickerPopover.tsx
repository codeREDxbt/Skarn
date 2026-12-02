// Skarn Studio v3 — Searchable Model Picker Popover & Machined Trigger Field.
//
// Strict 2-row bounded item layout (zero clipped badges, zero horizontal
// overflow, zero 3-line slug wrapping) powered exclusively by Skarn v3 icons
// and mineral tokens. Never infers provider ownership from model ID prefixes.
import React, { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  AgentSparkGlyph,
  BlockedShieldGlyph,
  ChevronDown,
  CloseIcon,
  ProblemsDiagGlyph,
  ReadOnlyEyeGlyph,
  RefreshCw,
  SearchIcon,
  SettingsGearGlyph,
  VerifiedCheckGlyph,
} from '../../../components/icons';
import {
  effectiveToolSupportStatus,
  normalizeCommandError,
  probeModelToolSupport,
  type EnvelopeContext,
  type Model,
  type ToolSupportStatusDto,
} from '../../../bridge/bridge';
import { isProviderDisabled, providerDisplayLabel } from '../../auth/provider-visibility';
import { modelReasoningCapability } from '../reasoning';
import './model-picker.css';

export function formatContextWindow(tokens: number | undefined): string | null {
  if (typeof tokens !== 'number' || !Number.isFinite(tokens) || tokens <= 0) return null;
  if (tokens >= 1_000_000) {
    const millions = tokens / 1_000_000;
    return `${Number.isInteger(millions) ? millions : millions.toFixed(1)}M`;
  }
  if (tokens >= 1_000) {
    return `${Math.round(tokens / 1_000)}K`;
  }
  return String(tokens);
}

export function formatProbeErrorText(cause: unknown): string {
  const err = normalizeCommandError(cause);
  if (err.code === 'local_only_blocked') {
    return 'Tool probe blocked while Local-Only privacy mode is active. Disable Local-Only to test cloud endpoints.';
  }
  if (err.code === 'model_capability_unknown') {
    return err.message || 'Tool support could not be verified from the endpoint response.';
  }
  return err.message || 'Could not probe tool support for this model.';
}

type FilterMode = 'all' | 'tool_capable';

export interface ModelPickerPopoverProps {
  id?: string;
  models: readonly Model[];
  selectedModelId: string;
  activeProviderId?: string | null;
  disabledProviders?: readonly string[];
  envelopeContext?: EnvelopeContext | null;
  placement?: 'up' | 'down';
  refreshError?: string | null;
  onSelectModel: (modelId: string) => void;
  onClose: () => void;
  onRefreshModels?: () => Promise<unknown> | void;
  onManageProviderModels?: () => void;
  onProbeModel?: (providerId: string, modelId: string) => Promise<unknown>;
  returnFocusRef?: React.RefObject<HTMLElement | null>;
  hasExistingTurns?: boolean;
  estimatedSessionTokens?: number;
  onHandoffModel?: (modelId: string, compact: boolean) => Promise<unknown> | void;
}

export const ModelPickerPopover: React.FC<ModelPickerPopoverProps> = ({
  id = 'composer-model-menu',
  models,
  selectedModelId,
  activeProviderId,
  disabledProviders = [],
  envelopeContext = null,
  placement = 'up',
  refreshError = null,
  onSelectModel,
  onClose,
  onRefreshModels,
  onManageProviderModels,
  onProbeModel,
  returnFocusRef,
  hasExistingTurns = false,
  estimatedSessionTokens = 0,
  onHandoffModel,
}) => {
  const [search, setSearch] = useState('');
  const [filterMode, setFilterMode] = useState<FilterMode>('all');
  const [probingModelId, setProbingModelId] = useState<string | null>(null);
  const [probeNotice, setProbeNotice] = useState<{
    modelId?: string;
    kind: 'info' | 'probed' | 'error';
    text?: string;
    isError: boolean;
  } | null>(null);
  const [refreshing, setRefreshing] = useState(false);
  const [pendingCompactConfirm, setPendingCompactConfirm] = useState<{
    model: Model;
    estimatedTokens: number;
    contextWindow: number;
  } | null>(null);
  const [handoffBusy, setHandoffBusy] = useState(false);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    const timer = window.setTimeout(() => {
      searchInputRef.current?.focus();
    }, 10);
    return () => window.clearTimeout(timer);
  }, []);

  const resolvedProviderId = activeProviderId?.trim() || null;
  const providerLabel = resolvedProviderId ? providerDisplayLabel(resolvedProviderId) : null;
  const activeProviderIsDisabled =
    resolvedProviderId !== null && isProviderDisabled(disabledProviders, resolvedProviderId);

  const visibleModels = useMemo(() => {
    const selectedLower = selectedModelId.trim().toLowerCase();
    return models.filter((model) => {
      const isSelected =
        model.id.toLowerCase() === selectedLower ||
        model.display_name.toLowerCase() === selectedLower;
      if (isSelected) return true;
      if (!model.available) return false;
      if (activeProviderIsDisabled) return false;
      return true;
    });
  }, [models, selectedModelId, activeProviderIsDisabled]);

  const filteredModels = useMemo(() => {
    const q = search.trim().toLowerCase();
    return visibleModels.filter((model) => {
      if (filterMode === 'tool_capable') {
        const status = effectiveToolSupportStatus(model);
        if (status === 'unsupported') return false;
      }
      if (!q) return true;
      return (
        model.id.toLowerCase().includes(q) ||
        model.display_name.toLowerCase().includes(q) ||
        (providerLabel ? providerLabel.toLowerCase().includes(q) : false)
      );
    });
  }, [visibleModels, search, filterMode, providerLabel]);

  const closeAndRestoreFocus = useCallback(() => {
    onClose();
    returnFocusRef?.current?.focus();
  }, [onClose, returnFocusRef]);

  const handleKeyDown = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      closeAndRestoreFocus();
      return;
    }

    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp' && event.key !== 'Home' && event.key !== 'End') {
      return;
    }

    const items = Array.from(
      listRef.current?.querySelectorAll<HTMLButtonElement>('.model-picker-select-btn') ?? [],
    );
    if (items.length === 0) return;

    const currentIdx = items.findIndex((btn) => btn === document.activeElement);
    event.preventDefault();
    if (event.key === 'Home') {
      items[0]?.focus();
      return;
    }
    if (event.key === 'End') {
      items[items.length - 1]?.focus();
      return;
    }
    if (event.key === 'ArrowDown') {
      const next = currentIdx < 0 ? 0 : (currentIdx + 1) % items.length;
      items[next]?.focus();
      return;
    }
    if (event.key === 'ArrowUp') {
      if (currentIdx <= 0) {
        searchInputRef.current?.focus();
      } else {
        items[currentIdx - 1]?.focus();
      }
    }
  };

  const handleRefresh = async () => {
    if (!onRefreshModels || refreshing) return;
    setRefreshing(true);
    setProbeNotice(null);
    try {
      await onRefreshModels();
    } catch (err) {
      setProbeNotice({ kind: 'error', text: formatProbeErrorText(err), isError: true });
    } finally {
      setRefreshing(false);
    }
  };

  const handleProbe = async (model: Model) => {
    if (probingModelId) return;
    const targetProvider = resolvedProviderId ?? 'custom';
    if (!onProbeModel && !envelopeContext) {
      setProbeNotice({
        kind: 'info',
        text: 'Open a workspace folder to probe live tool support.',
        isError: false,
      });
      return;
    }
    setProbingModelId(model.id);
    setProbeNotice(null);
    try {
      if (onProbeModel) {
        await onProbeModel(targetProvider, model.id);
      } else if (envelopeContext) {
        await probeModelToolSupport(targetProvider, model.id, envelopeContext);
      }
      setProbeNotice({
        modelId: model.id,
        kind: 'probed',
        isError: false,
      });
    } catch (err) {
      const parsed = normalizeCommandError(err);
      setProbeNotice({
        modelId: model.id,
        kind: 'error',
        text: formatProbeErrorText(err),
        isError: parsed.code !== 'local_only_blocked' && parsed.code !== 'model_capability_unknown',
      });
    } finally {
      setProbingModelId(null);
    }
  };

  const resolvedProbeText = (() => {
    if (!probeNotice) return null;
    if (probeNotice.kind !== 'probed' || !probeNotice.modelId) {
      return probeNotice.text ?? null;
    }
    const probed = models.find((m) => m.id === probeNotice.modelId);
    const status = probed ? effectiveToolSupportStatus(probed) : 'unverified';
    if (status === 'verified') {
      return `Verified — tool calling supported for ${probeNotice.modelId}.`;
    }
    if (status === 'unsupported') {
      return `Unsupported — tool calling failed on ${probeNotice.modelId}.`;
    }
    return `Probed ${probeNotice.modelId}. Capability badge updated from endpoint.`;
  })();

  const resolvedProbeIsError = (() => {
    if (!probeNotice) return false;
    if (probeNotice.kind === 'probed' && probeNotice.modelId) {
      const probed = models.find((m) => m.id === probeNotice.modelId);
      if (probed && effectiveToolSupportStatus(probed) === 'unsupported') return true;
    }
    return probeNotice.isError;
  })();

  const statusPillFor = (status: ToolSupportStatusDto) => {
    if (status === 'verified') {
      return (
        <span
          className="model-cap-pill is-verified"
          title="Tool calling verified for Skarn agent turns"
        >
          <VerifiedCheckGlyph size={10} aria-hidden="true" />
          <span>Tools</span>
        </span>
      );
    }
    if (status === 'unsupported') {
      return (
        <span
          className="model-cap-pill is-unsupported"
          title="Tool calling is unsupported; agent tools cannot run with this model"
        >
          <BlockedShieldGlyph size={10} aria-hidden="true" />
          <span>No tools</span>
        </span>
      );
    }
    return (
      <span
        className="model-cap-pill is-unverified"
        title="Tool support is unverified; probe the endpoint to verify"
      >
        <ProblemsDiagGlyph size={10} aria-hidden="true" />
        <span>Tools ?</span>
      </span>
    );
  };

  return (
    <div
      id={id}
      className={`model-picker-popover ${
        placement === 'down' ? 'is-placement-down' : 'is-placement-up'
      }`}
      role="menu"
      aria-label="Active Model"
      onKeyDown={handleKeyDown}
    >
      <div className="model-picker-header">
        <div className="model-picker-header-left">
          <span className="model-picker-header-title">Active Model</span>
          {providerLabel && (
            <span className="model-picker-provider-pill" title={`Provider: ${providerLabel}`}>
              {providerLabel}
            </span>
          )}
        </div>
        {onRefreshModels && (
          <button
            type="button"
            className="model-picker-refresh-btn"
            onClick={() => void handleRefresh()}
            disabled={refreshing}
            title="Refresh models from active provider"
            aria-label="Refresh models"
          >
            <RefreshCw size={12} className={refreshing ? 'is-spinning' : undefined} aria-hidden="true" />
          </button>
        )}
      </div>

      {models.length === 0 ? (
        <div className="model-picker-empty" role="status">
          <div className="model-picker-empty-title">Choose a provider to start</div>
          <div>
            No models were reported by the backend. Connect a provider or refresh the catalog.
          </div>
          {onRefreshModels && (
            <button
              type="button"
              className="model-picker-empty-action"
              role="menuitem"
              onClick={() => void handleRefresh()}
              disabled={refreshing}
            >
              <RefreshCw size={12} aria-hidden="true" />
              <span>{refreshing ? 'Refreshing…' : 'Refresh models'}</span>
            </button>
          )}
          {(refreshError || resolvedProbeText) && (
            <div
              className={`model-picker-status ${
                refreshError || resolvedProbeIsError ? 'is-error' : ''
              }`}
              role="status"
            >
              {refreshError ?? resolvedProbeText}
            </div>
          )}
        </div>
      ) : (
        <>
          <div className="model-picker-controls">
            <div className="model-picker-search-box">
              <SearchIcon size={12} className="model-picker-search-icon" aria-hidden="true" />
              <input
                ref={searchInputRef}
                type="text"
                className="model-picker-search-input"
                placeholder="Search enabled models…"
                value={search}
                onChange={(e) => setSearch(e.target.value)}
                aria-label="Search models"
              />
              {search && (
                <button
                  type="button"
                  className="model-picker-search-clear"
                  onClick={() => setSearch('')}
                  title="Clear search"
                  aria-label="Clear search"
                >
                  <CloseIcon size={11} aria-hidden="true" />
                </button>
              )}
            </div>

            <div className="model-picker-filter-bar">
              <div className="model-picker-filter-group" role="group" aria-label="Filter models">
                <button
                  type="button"
                  className={`model-picker-filter-btn ${filterMode === 'all' ? 'is-active' : ''}`}
                  aria-pressed={filterMode === 'all'}
                  onClick={() => setFilterMode('all')}
                >
                  All enabled
                </button>
                <button
                  type="button"
                  className={`model-picker-filter-btn ${
                    filterMode === 'tool_capable' ? 'is-active' : ''
                  }`}
                  aria-pressed={filterMode === 'tool_capable'}
                  onClick={() => setFilterMode('tool_capable')}
                >
                  Tool-capable
                </button>
              </div>
              <span className="model-picker-count tabular-nums">
                {filteredModels.length}/{visibleModels.length}
              </span>
            </div>
          </div>

          {(refreshError || resolvedProbeText) && (
            <div
              className={`model-picker-status ${
                refreshError || resolvedProbeIsError ? 'is-error' : ''
              }`}
              role="status"
            >
              {refreshError ?? resolvedProbeText}
            </div>
          )}

          {pendingCompactConfirm && (
            <div className="model-picker-compact-strip" role="alert">
              <div className="model-picker-compact-copy">
                <span className="model-picker-compact-title">
                  Transcript exceeds{' '}
                  {pendingCompactConfirm.model.display_name || pendingCompactConfirm.model.id} window
                  {' — '}Compact &amp; hand off
                </span>
                <span className="model-picker-compact-meta tabular-nums">
                  ~{Math.max(1, Math.round(pendingCompactConfirm.estimatedTokens / 1000))}k est. /{' '}
                  {formatContextWindow(pendingCompactConfirm.contextWindow) ??
                    `${Math.round(pendingCompactConfirm.contextWindow / 1000)}k`}{' '}
                  max
                </span>
              </div>
              <div className="model-picker-compact-actions">
                <button
                  type="button"
                  className="model-picker-compact-btn is-primary"
                  disabled={handoffBusy}
                  onClick={() => {
                    const targetId = pendingCompactConfirm.model.id;
                    setHandoffBusy(true);
                    void Promise.resolve(onHandoffModel?.(targetId, true)).finally(() => {
                      setHandoffBusy(false);
                      setPendingCompactConfirm(null);
                      onClose();
                    });
                  }}
                >
                  {handoffBusy ? 'Handing off…' : 'Compact & hand off'}
                </button>
                <button
                  type="button"
                  className="model-picker-compact-btn"
                  disabled={handoffBusy}
                  onClick={() => setPendingCompactConfirm(null)}
                >
                  Cancel
                </button>
              </div>
            </div>
          )}

          <div ref={listRef} className="model-picker-list">
            {filteredModels.length === 0 ? (
              <div className="model-picker-empty">No matching models found</div>
            ) : (
              filteredModels.map((model) => {
                const selectedLower = selectedModelId.trim().toLowerCase();
                const isSelected =
                  selectedLower !== '' &&
                  (model.id.toLowerCase() === selectedLower ||
                    model.display_name.toLowerCase() === selectedLower);
                const toolStatus = effectiveToolSupportStatus(model);
                const disabledForAgent = !model.available || toolStatus === 'unsupported';
                const reasoningCap = modelReasoningCapability(model);
                const hasReasoning = reasoningCap.kind !== 'none';
                const contextText = formatContextWindow(model.context_window);
                const hasDistinctDisplayName =
                  Boolean(model.display_name) && model.display_name !== model.id;
                const rowTitle = !model.available
                  ? 'Model is retired or unavailable and cannot be used.'
                  : toolStatus === 'unsupported'
                  ? 'Agent tools cannot run with this model because tool calling is unsupported.'
                  : toolStatus === 'unverified'
                  ? 'Tool support is unverified; click Probe to test or select to try.'
                  : model.id;

                return (
                  <div
                    key={model.id}
                    className={`model-picker-row${isSelected ? ' is-selected' : ''}${
                      disabledForAgent ? ' is-disabled' : ''
                    }`}
                    data-model-id={model.id}
                  >
                    {/* Row 1: Icon + single-line truncated title/slug + Active Checkmark */}
                    <button
                      type="button"
                      role="menuitem"
                      className="model-picker-select-btn"
                      disabled={disabledForAgent || handoffBusy}
                      title={rowTitle}
                      onClick={() => {
                        if (disabledForAgent || handoffBusy) return;
                        if (hasExistingTurns && !isSelected && onHandoffModel) {
                          const targetWindow = model.context_window;
                          if (
                            typeof targetWindow === 'number' &&
                            targetWindow > 0 &&
                            estimatedSessionTokens > targetWindow
                          ) {
                            setPendingCompactConfirm({
                              model,
                              estimatedTokens: estimatedSessionTokens,
                              contextWindow: targetWindow,
                            });
                            return;
                          }
                          setHandoffBusy(true);
                          void Promise.resolve(onHandoffModel(model.id, false)).finally(() => {
                            setHandoffBusy(false);
                            onClose();
                          });
                          return;
                        }
                        onSelectModel(model.id);
                        onClose();
                      }}
                    >
                      <span className="model-picker-icon" aria-hidden="true">
                        <AgentSparkGlyph size={13} />
                      </span>
                      <span className="model-picker-title" title={model.id}>
                        <span className="model-picker-name">
                          {model.display_name || model.id}
                        </span>
                        {hasDistinctDisplayName && (
                          <span className="model-picker-id-hint"> · {model.id}</span>
                        )}
                      </span>
                      {isSelected && (
                        <VerifiedCheckGlyph
                          size={13}
                          className="model-picker-check"
                          aria-hidden="true"
                        />
                      )}
                    </button>

                    {/* Row 2: Wrapped capability pills + inline Probe for unverified */}
                    <div className="model-picker-pills">
                      {!model.available ? (
                        <span className="model-cap-pill is-unsupported">Unavailable</span>
                      ) : (
                        statusPillFor(toolStatus)
                      )}

                      {model.available && toolStatus === 'unverified' && (
                        <button
                          type="button"
                          className="model-picker-probe-btn"
                          disabled={probingModelId === model.id}
                          aria-label={`Probe tool support for ${model.id}`}
                          onClick={(e) => {
                            e.stopPropagation();
                            void handleProbe(model);
                          }}
                        >
                          {probingModelId === model.id ? 'Probing…' : 'Probe'}
                        </button>
                      )}

                      {model.supports_vision === true && (
                        <span
                          className="model-cap-pill is-vision"
                          title="Supports multimodal image inputs"
                        >
                          <ReadOnlyEyeGlyph size={10} aria-hidden="true" />
                          <span>Vision</span>
                        </span>
                      )}

                      {hasReasoning && (
                        <span
                          className="model-cap-pill is-reasoning"
                          title="Supports extended reasoning / thinking"
                        >
                          <AgentSparkGlyph size={10} aria-hidden="true" />
                          <span>Reasoning</span>
                        </span>
                      )}

                      {contextText && (
                        <span
                          className="model-cap-pill is-context tabular-nums"
                          title={`Context window: ${model.context_window?.toLocaleString()} tokens`}
                        >
                          {contextText}
                        </span>
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>
        </>
      )}

      {onManageProviderModels && (
        <div className="model-picker-footer">
          <button
            type="button"
            className="model-picker-manage-btn"
            role="menuitem"
            onClick={() => {
              onManageProviderModels();
              onClose();
            }}
          >
            <SettingsGearGlyph size={13} aria-hidden="true" />
            <span>Manage provider models…</span>
          </button>
        </div>
      )}
    </div>
  );
};

export interface ModelPickerFieldProps {
  id?: string;
  ariaLabel?: string;
  ariaLabelledBy?: string;
  models: readonly Model[];
  selectedModelId: string;
  activeProviderId?: string | null;
  disabledProviders?: readonly string[];
  envelopeContext?: EnvelopeContext | null;
  onSelectModel: (modelId: string) => void;
  onRefreshModels?: () => Promise<unknown> | void;
  onManageProviderModels?: () => void;
  onProbeModel?: (providerId: string, modelId: string) => Promise<unknown>;
}

export const ModelPickerField: React.FC<ModelPickerFieldProps> = ({
  id = 'model-picker-trigger',
  ariaLabel,
  ariaLabelledBy,
  models,
  selectedModelId,
  activeProviderId,
  disabledProviders = [],
  envelopeContext = null,
  onSelectModel,
  onRefreshModels,
  onManageProviderModels,
  onProbeModel,
}) => {
  const [open, setOpen] = useState(false);
  const rootRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);

  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(event.target as Node)) {
        setOpen(false);
      }
    };
    document.addEventListener('pointerdown', handlePointerDown);
    return () => document.removeEventListener('pointerdown', handlePointerDown);
  }, [open]);

  const matched = models.find(
    (m) =>
      m.id === selectedModelId ||
      m.id.toLowerCase() === selectedModelId.trim().toLowerCase() ||
      m.display_name === selectedModelId,
  );
  const displayLabel = matched
    ? matched.display_name || matched.id
    : selectedModelId.trim() || (models.length === 0 ? 'No models available' : 'Select a model');
  const providerLabel = activeProviderId?.trim()
    ? providerDisplayLabel(activeProviderId)
    : null;

  return (
    <div ref={rootRef} className="model-picker-field">
      <button
        ref={triggerRef}
        id={id}
        type="button"
        value={selectedModelId}
        className="model-picker-trigger"
        aria-label={ariaLabel}
        aria-labelledby={ariaLabelledBy}
        aria-haspopup="menu"
        aria-expanded={open}
        onClick={() => setOpen((cur) => !cur)}
      >
        <span className="model-picker-trigger-main">
          <AgentSparkGlyph size={13} className="model-picker-icon" aria-hidden="true" />
          <span className="model-picker-trigger-label" title={selectedModelId || displayLabel}>
            {displayLabel}
          </span>
          {providerLabel && (
            <span className="model-picker-trigger-badge">{providerLabel}</span>
          )}
        </span>
        <ChevronDown size={12} className="model-picker-trigger-chevron" aria-hidden="true" />
      </button>

      {open && (
        <ModelPickerPopover
          models={models}
          selectedModelId={selectedModelId}
          activeProviderId={activeProviderId}
          disabledProviders={disabledProviders}
          envelopeContext={envelopeContext}
          placement="down"
          onSelectModel={onSelectModel}
          onClose={() => setOpen(false)}
          onRefreshModels={onRefreshModels}
          onManageProviderModels={onManageProviderModels}
          onProbeModel={onProbeModel}
          returnFocusRef={triggerRef}
        />
      )}
    </div>
  );
};
