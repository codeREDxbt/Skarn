// Skarn Studio v3 — Per-Provider Curated Harness Model Manager.
//
// Reads `bootstrap.discovered_models` + `bootstrap.settings.provider_models[providerId]`
// so users can curate which models appear in the Skarn agent harness, add/remove
// custom model IDs, hide non-chat models (embedding/safety/translation/media),
// and run 1-click `Test Tools` probes on unverified models.
import React, { useMemo, useState } from 'react';
import {
  AgentSparkGlyph,
  BlockedShieldGlyph,
  CheckboxOffGlyph,
  CheckboxOnGlyph,
  CloseIcon,
  Plus,
  ProblemsDiagGlyph,
  ReadOnlyEyeGlyph,
  RefreshCw,
  SearchIcon,
  Trash2,
  VerifiedCheckGlyph,
} from '../../components/icons';
import {
  addCustomProviderModel,
  effectiveModelCategory,
  effectiveToolSupportStatus,
  normalizeCommandError,
  probeModelToolSupport,
  removeCustomProviderModel,
  setProviderEnabledModels,
  type BootstrapState,
  type EnvelopeContext,
  type Model,
} from '../../bridge/bridge';
import { formatContextWindow, formatProbeErrorText } from '../agent/components/ModelPickerPopover';
import { modelReasoningCapability } from '../agent/reasoning';
import { providerDisplayLabel } from './provider-visibility';
import '../agent/components/model-picker.css';
import './harness-model-manager.css';

export interface HarnessModelManagerProps {
  bootstrap: BootstrapState;
  providerId: string;
  envelopeContext?: EnvelopeContext | null;
}

export const HarnessModelManager: React.FC<HarnessModelManagerProps> = ({
  bootstrap,
  providerId,
  envelopeContext = null,
}) => {
  const [search, setSearch] = useState('');
  const [hideNonChat, setHideNonChat] = useState(true);
  const [customInput, setCustomInput] = useState('');
  const [busy, setBusy] = useState(false);
  const [probingModelId, setProbingModelId] = useState<string | null>(null);
  const [statusNotice, setStatusNotice] = useState<{ text: string; isError: boolean } | null>(null);
  const [rowProbeNotice, setRowProbeNotice] = useState<{
    modelId: string;
    kind: 'probed' | 'error';
    text?: string;
    isError: boolean;
  } | null>(null);

  const normalizedProvider = providerId.trim() || 'custom';
  const ctx: EnvelopeContext = envelopeContext ?? {
    core_instance_id: bootstrap.core_instance_id,
    workspace_id: bootstrap.workspace.id,
    session_id: null,
  };

  const providerConfig = bootstrap.settings.provider_models?.[normalizedProvider] ?? {
    enabled_models: [],
    custom_models: [],
  };
  const customModelsList = providerConfig.custom_models ?? [];
  const enabledModelsList = providerConfig.enabled_models ?? [];
  const customSet = useMemo(
    () => new Set(customModelsList.map((id) => id.trim().toLowerCase()).filter(Boolean)),
    [customModelsList],
  );
  const enabledSet = useMemo(
    () => new Set(enabledModelsList.map((id) => id.trim().toLowerCase()).filter(Boolean)),
    [enabledModelsList],
  );
  const hasExplicitAllowlist = enabledSet.size > 0;

  const catalogModels = useMemo(() => {
    const base =
      bootstrap.discovered_models && bootstrap.discovered_models.length > 0
        ? bootstrap.discovered_models
        : bootstrap.models ?? [];
    const seen = new Set(base.map((m) => m.id.toLowerCase()));
    const merged: Model[] = [...base];
    for (const customId of customModelsList) {
      const trimmed = customId.trim();
      if (!trimmed || seen.has(trimmed.toLowerCase())) continue;
      seen.add(trimmed.toLowerCase());
      merged.push({
        id: trimmed,
        display_name: trimmed,
        available: true,
        tool_capability: 'unknown',
        tool_support_status: 'unverified',
        model_category: 'chat',
        supports_vision: false,
      });
    }
    return merged;
  }, [bootstrap.discovered_models, bootstrap.models, customModelsList]);

  const isModelEnabled = (model: Model): boolean => {
    const lower = model.id.toLowerCase();
    if (hasExplicitAllowlist) {
      return enabledSet.has(lower);
    }
    return effectiveModelCategory(model) === 'chat' || customSet.has(lower);
  };

  const chatModels = useMemo(
    () => catalogModels.filter((m) => effectiveModelCategory(m) === 'chat'),
    [catalogModels],
  );

  const selectedChatCount = useMemo(
    () => chatModels.filter((m) => isModelEnabled(m)).length,
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [chatModels, enabledSet, customSet, hasExplicitAllowlist],
  );

  const visibleModels = useMemo(() => {
    const q = search.trim().toLowerCase();
    return catalogModels.filter((model) => {
      if (hideNonChat && effectiveModelCategory(model) !== 'chat') return false;
      if (!q) return true;
      return (
        model.id.toLowerCase().includes(q) ||
        model.display_name.toLowerCase().includes(q)
      );
    });
  }, [catalogModels, hideNonChat, search]);

  const commitEnabledIds = async (nextIds: string[]) => {
    setBusy(true);
    setStatusNotice(null);
    try {
      await setProviderEnabledModels(normalizedProvider, nextIds, ctx);
    } catch (err) {
      const parsed = normalizeCommandError(err);
      setStatusNotice({
        text: parsed.message || 'Could not update enabled harness models.',
        isError: true,
      });
    } finally {
      setBusy(false);
    }
  };

  const handleToggleModel = (model: Model) => {
    if (busy) return;
    const currentlyEnabled = isModelEnabled(model);
    const currentEffectiveIds = catalogModels
      .filter((m) => isModelEnabled(m))
      .map((m) => m.id);
    const lowerTarget = model.id.toLowerCase();
    const nextIds = currentlyEnabled
      ? currentEffectiveIds.filter((id) => id.toLowerCase() !== lowerTarget)
      : [...currentEffectiveIds, model.id];
    void commitEnabledIds(nextIds);
  };

  const handleSelectAllChat = () => {
    if (busy) return;
    const allChatIds = chatModels.map((m) => m.id);
    void commitEnabledIds(allChatIds);
  };

  const handleResetToAllChat = () => {
    if (busy) return;
    void commitEnabledIds([]);
  };

  const handleAddCustomModel = async (event: React.FormEvent) => {
    event.preventDefault();
    const trimmed = customInput.trim();
    if (!trimmed || busy) return;
    setBusy(true);
    setStatusNotice(null);
    try {
      await addCustomProviderModel(normalizedProvider, trimmed, ctx);
      setCustomInput('');
    } catch (err) {
      const parsed = normalizeCommandError(err);
      setStatusNotice({
        text: parsed.message || 'Could not add custom model ID.',
        isError: true,
      });
    } finally {
      setBusy(false);
    }
  };

  const handleRemoveCustomModel = async (modelId: string) => {
    if (busy) return;
    setBusy(true);
    setStatusNotice(null);
    try {
      await removeCustomProviderModel(normalizedProvider, modelId, ctx);
    } catch (err) {
      const parsed = normalizeCommandError(err);
      setStatusNotice({
        text: parsed.message || 'Could not remove custom model ID.',
        isError: true,
      });
    } finally {
      setBusy(false);
    }
  };

  const handleProbeModel = async (model: Model) => {
    if (probingModelId) return;
    setProbingModelId(model.id);
    setRowProbeNotice(null);
    try {
      await probeModelToolSupport(normalizedProvider, model.id, ctx);
      setRowProbeNotice({
        modelId: model.id,
        kind: 'probed',
        isError: false,
      });
    } catch (err) {
      const parsed = normalizeCommandError(err);
      setRowProbeNotice({
        modelId: model.id,
        kind: 'error',
        text: formatProbeErrorText(err),
        isError: parsed.code !== 'local_only_blocked' && parsed.code !== 'model_capability_unknown',
      });
    } finally {
      setProbingModelId(null);
    }
  };

  return (
    <section
      className="harness-manager"
      aria-label="Harness Models"
      data-testid="harness-model-manager"
    >
      <div className="harness-manager-head">
        <div className="harness-manager-title-group">
          <span className="harness-manager-title">Harness Models</span>
          <span className="harness-manager-provider-tag">
            {providerDisplayLabel(normalizedProvider)}
          </span>
        </div>
        <span className="harness-manager-counter tabular-nums">
          {selectedChatCount} selected of {chatModels.length} chat models
        </span>
      </div>

      <div className="harness-manager-toolbar">
        <div className="harness-manager-search-row">
          <div className="harness-manager-search-box">
            <SearchIcon size={12} className="harness-manager-search-icon" aria-hidden="true" />
            <input
              type="text"
              className="harness-manager-search-input"
              placeholder="Filter discovered models…"
              aria-label="Filter harness models"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
            />
            {search && (
              <button
                type="button"
                className="harness-manager-search-clear"
                aria-label="Clear harness model search"
                onClick={() => setSearch('')}
              >
                <CloseIcon size={11} aria-hidden="true" />
              </button>
            )}
          </div>

          <button
            type="button"
            className="harness-manager-hide-toggle"
            role="switch"
            aria-checked={hideNonChat}
            onClick={() => setHideNonChat((cur) => !cur)}
          >
            {hideNonChat ? (
              <CheckboxOnGlyph size={13} className="harness-manager-checkbox-glyph" aria-hidden="true" />
            ) : (
              <CheckboxOffGlyph size={13} className="harness-manager-checkbox-glyph" aria-hidden="true" />
            )}
            <span>Hide non-chat models</span>
          </button>
        </div>

        <div className="harness-manager-actions">
          <div className="harness-manager-action-group">
            <button
              type="button"
              className="harness-manager-btn"
              disabled={busy || chatModels.length === 0}
              onClick={handleSelectAllChat}
            >
              Select all chat
            </button>
            <button
              type="button"
              className="harness-manager-btn"
              disabled={busy || !hasExplicitAllowlist}
              onClick={handleResetToAllChat}
            >
              Reset to all chat
            </button>
          </div>
        </div>
      </div>

      {statusNotice && (
        <div
          className={`harness-manager-status ${statusNotice.isError ? 'is-error' : ''}`}
          role="status"
        >
          {statusNotice.text}
        </div>
      )}

      <div className="harness-manager-list" role="list" aria-label="Curated provider models">
        {visibleModels.length === 0 ? (
          <div className="harness-manager-empty">
            {catalogModels.length === 0
              ? 'No discovered models yet. Connect or refresh the provider catalog, or add a custom model ID below.'
              : 'No models match the current filter.'}
          </div>
        ) : (
          visibleModels.map((model) => {
            const checked = isModelEnabled(model);
            const isCustom = customSet.has(model.id.toLowerCase());
            const category = effectiveModelCategory(model);
            const toolStatus = effectiveToolSupportStatus(model);
            const hasReasoning = modelReasoningCapability(model).kind !== 'none';
            const contextText = formatContextWindow(model.context_window);
            const isProbing = probingModelId === model.id;

            return (
              <div
                key={model.id}
                className="harness-manager-row"
                role="listitem"
                data-model-id={model.id}
              >
                <div className="harness-manager-row-top">
                  <button
                    type="button"
                    role="checkbox"
                    aria-checked={checked}
                    aria-label={`Enable ${model.id} in Skarn harness`}
                    className="harness-manager-check-btn"
                    disabled={busy}
                    onClick={() => handleToggleModel(model)}
                  >
                    {checked ? (
                      <CheckboxOnGlyph
                        size={14}
                        className="harness-manager-checkbox-glyph"
                        aria-hidden="true"
                      />
                    ) : (
                      <CheckboxOffGlyph
                        size={14}
                        className="harness-manager-checkbox-glyph"
                        aria-hidden="true"
                      />
                    )}
                    <span className="harness-manager-model-id" title={model.id}>
                      {model.id}
                    </span>
                  </button>

                  <div className="harness-manager-row-controls">
                    {model.available && toolStatus === 'unverified' && (
                      <button
                        type="button"
                        className="model-picker-probe-btn"
                        disabled={isProbing}
                        aria-label={`Test Tools for ${model.id}`}
                        onClick={() => void handleProbeModel(model)}
                      >
                        {isProbing && (
                          <RefreshCw size={10} className="is-spinning" aria-hidden="true" />
                        )}
                        <span>{isProbing ? 'Testing…' : 'Test Tools'}</span>
                      </button>
                    )}

                    {isCustom && (
                      <button
                        type="button"
                        className="harness-manager-remove-btn"
                        disabled={busy}
                        aria-label={`Remove custom model ${model.id}`}
                        title={`Remove custom model ${model.id}`}
                        onClick={() => void handleRemoveCustomModel(model.id)}
                      >
                        <Trash2 size={12} aria-hidden="true" />
                      </button>
                    )}
                  </div>
                </div>

                <div className="harness-manager-row-meta">
                  {toolStatus === 'verified' ? (
                    <span className="model-cap-pill is-verified">
                      <VerifiedCheckGlyph size={10} aria-hidden="true" />
                      <span>Tools</span>
                    </span>
                  ) : toolStatus === 'unsupported' ? (
                    <span className="model-cap-pill is-unsupported">
                      <BlockedShieldGlyph size={10} aria-hidden="true" />
                      <span>No tools</span>
                    </span>
                  ) : (
                    <span className="model-cap-pill is-unverified">
                      <ProblemsDiagGlyph size={10} aria-hidden="true" />
                      <span>Tools ?</span>
                    </span>
                  )}

                  {category !== 'chat' && (
                    <span className="harness-manager-category-badge">{category}</span>
                  )}

                  {isCustom && <span className="harness-manager-custom-badge">Custom</span>}

                  {model.supports_vision === true && (
                    <span className="model-cap-pill is-vision">
                      <ReadOnlyEyeGlyph size={10} aria-hidden="true" />
                      <span>Vision</span>
                    </span>
                  )}

                  {hasReasoning && (
                    <span className="model-cap-pill is-reasoning">
                      <AgentSparkGlyph size={10} aria-hidden="true" />
                      <span>Reasoning</span>
                    </span>
                  )}

                  {contextText && (
                    <span className="model-cap-pill is-context tabular-nums">{contextText}</span>
                  )}
                </div>

                {rowProbeNotice?.modelId === model.id && (() => {
                  const resolvedText =
                    rowProbeNotice.kind === 'probed'
                      ? toolStatus === 'verified'
                        ? `Verified — tool calling supported.`
                        : toolStatus === 'unsupported'
                        ? `Unsupported — endpoint does not support tool calling.`
                        : `Probed ${model.id}. Capability status updated.`
                      : (rowProbeNotice.text ?? '');
                  const resolvedErr =
                    rowProbeNotice.isError || (rowProbeNotice.kind === 'probed' && toolStatus === 'unsupported');
                  return (
                    <div
                      className={`harness-row-probe-status${resolvedErr ? ' is-error' : ''}`}
                      data-testid="harness-row-probe-status"
                      role="status"
                    >
                      {resolvedText}
                    </div>
                  );
                })()}
              </div>
            );
          })
        )}
      </div>

      <form className="harness-manager-add-form" onSubmit={handleAddCustomModel}>
        <input
          type="text"
          className="harness-manager-add-input"
          placeholder="Add custom model ID (e.g. nvidia/nemotron-3.5-super)"
          aria-label="Custom model ID to add"
          value={customInput}
          disabled={busy}
          onChange={(e) => setCustomInput(e.target.value)}
        />
        <button
          type="submit"
          className="harness-manager-add-btn"
          disabled={busy || !customInput.trim()}
        >
          <Plus size={12} aria-hidden="true" />
          <span>Add custom model</span>
        </button>
      </form>
    </section>
  );
};
