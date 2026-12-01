// Assistant-provider visibility helpers.
//
// Settings > Providers stores the provider ids the user turned off in
// `disabled_providers`. These pure helpers are the one place that
// decides which provider a backend model id belongs to and how the disabled
// list changes. They gate selection and visibility only: nothing here
// connects, disconnects, switches a model, or makes a network call.

export type ProviderModel = {
  id: string;
  display_name?: string;
};

/**
 * Best-effort provider id for a backend model id/name. The backend reports
 * model ids, not provider ids, so this mirrors the badges the composer shows.
 * An unknown id returns `null` (the provider cannot be inferred, so it is
 * never hidden).
 */
export function providerIdForModel(modelId: string, displayName = ''): string | null {
  const haystack = `${modelId} ${displayName}`.toLowerCase();
  if (!haystack.trim()) return null;
  if (haystack.includes('claude') || haystack.includes('anthropic')) return 'anthropic';
  if (haystack.includes('deepseek')) return 'deepseek';
  if (
    haystack.includes('gpt') ||
    haystack.includes('openai') ||
    /\bo[134](?:[-_ ]|$)/.test(haystack)
  ) {
    return 'openai';
  }
  if (haystack.includes('glm') || haystack.includes('zhipu')) return 'glm';
  if (haystack.includes('ollama') || haystack.includes('llama') || haystack.includes('qwen')) {
    return 'ollama';
  }
  if (haystack.includes('openrouter')) return 'openrouter';
  return null;
}

/**
 * The provider the live session is using. Prefers the backend's authoritative
 * `bootstrap.active_provider_id` so OpenAI-compatible/custom endpoints (e.g.
 * NVIDIA NIM serving `google/gemma-3-4b-it`) are never misattributed by model
 * ID prefix. Falls back to `providerIdForModel` only when `explicitProviderId`
 * is absent (legacy/offline fixtures).
 */
export function activeProviderId(
  activeModelId: string | null | undefined,
  models: readonly ProviderModel[],
  explicitProviderId?: string | null,
): string | null {
  const normalizedExplicit = explicitProviderId?.trim();
  if (normalizedExplicit) return normalizedExplicit;
  if (!activeModelId) return null;
  const matched = models.find((model) => model.id === activeModelId);
  return providerIdForModel(matched?.id ?? activeModelId, matched?.display_name ?? '');
}

const PROVIDER_DISPLAY_LABELS: Record<string, string> = {
  anthropic: 'Anthropic',
  openai: 'OpenAI',
  ollama: 'Local Ollama',
  custom: 'Custom',
  deepseek: 'DeepSeek',
  openrouter: 'OpenRouter',
  glm: 'GLM / Zhipu',
};

export function providerDisplayLabel(providerId: string | null | undefined): string {
  const normalized = providerId?.trim().toLowerCase();
  if (!normalized) return 'Provider';
  return PROVIDER_DISPLAY_LABELS[normalized] ?? normalized;
}

/** True when `providerId` is in the persisted disabled list. */
export function isProviderDisabled(
  disabledProviders: readonly string[],
  providerId: string,
): boolean {
  return disabledProviders.includes(providerId);
}

/**
 * The exact list to persist after a toggle. Enabling removes the id;
 * disabling appends it once. The result keeps the existing order, so a
 * no-op toggle returns an equal list.
 */
export function withProviderEnabled(
  disabledProviders: readonly string[],
  providerId: string,
  enabled: boolean,
): string[] {
  const without = disabledProviders.filter((id) => id !== providerId);
  return enabled ? without : [...without, providerId];
}

/**
 * The preset list minus disabled providers. `keepId` (usually the currently
 * selected/active provider) stays visible even when disabled, so a live
 * session is never silently broken or hidden.
 */
export function visiblePresets<T extends { id: string }>(
  presets: readonly T[],
  disabledProviders: readonly string[],
  keepId?: string | null,
): T[] {
  return presets.filter(
    (preset) => preset.id === keepId || !isProviderDisabled(disabledProviders, preset.id),
  );
}