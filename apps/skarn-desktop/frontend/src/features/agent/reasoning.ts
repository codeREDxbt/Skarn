// Skarn — Dynamic per-model reasoning capability resolution & normalization (Card W2).
import type { Model, ReasoningCapabilityDto } from '../../bridge/bridge';

export const EMPTY_REASONING_CAPABILITY: ReasoningCapabilityDto = {
  kind: 'none',
  supported_levels: [],
  mandatory: false,
  supports_custom_passthrough: false,
};

export const CUSTOM_PASSTHROUGH_LEVELS = ['low', 'medium', 'high', 'xhigh'] as const;

export type ReasoningLevelOption = {
  id: string;
  label: string;
  description: string;
  isDefault: boolean;
};

const LEVEL_META: Record<string, { label: string; description: string }> = {
  none: { label: 'Off', description: 'Disable thinking when supported by this model' },
  off: { label: 'Off', description: 'Disable thinking when supported by this model' },
  disabled: { label: 'Off', description: 'Disable native thinking' },
  enabled: { label: 'On', description: 'Enable native thinking' },
  minimal: { label: 'Minimal', description: 'Minimal reasoning overhead' },
  low: { label: 'Low', description: 'Fast responses with light reasoning' },
  medium: { label: 'Medium', description: 'Balanced reasoning depth and speed' },
  high: { label: 'High', description: 'Deep multi-step reasoning' },
  xhigh: { label: 'XHigh', description: 'Extended reasoning depth' },
  max: { label: 'Max', description: 'Maximum native reasoning depth' },
};

const BUDGET_META: Record<string, { label: string; description: string }> = {
  none: { label: 'Off', description: 'Disable thinking budget (0 tokens)' },
  off: { label: 'Off', description: 'Disable thinking budget (0 tokens)' },
  minimal: { label: 'Minimal', description: 'Minimal thinking token budget' },
  low: { label: 'Low', description: 'Light thinking token budget' },
  medium: { label: 'Medium', description: 'Balanced thinking token budget' },
  high: { label: 'High', description: 'Deep thinking token budget' },
  xhigh: { label: 'XHigh', description: 'Maximum thinking token budget' },
  max: { label: 'Max', description: 'Maximum thinking token budget' },
};

export function modelReasoningCapability(model: Model | undefined): ReasoningCapabilityDto {
  return model?.reasoning_capability ?? EMPTY_REASONING_CAPABILITY;
}

export function isReasoningControlVisible(capability: ReasoningCapabilityDto): boolean {
  return capability.kind !== 'none' || capability.supports_custom_passthrough;
}

/** Map legacy UI labels (`quick`/`standard`/`max`) onto native wire levels. */
export function normalizeLegacyEffort(
  raw: string | null | undefined,
  supportedLevels: readonly string[] = [],
): string | null {
  const trimmed = raw?.trim();
  if (!trimmed) return null;
  const lower = trimmed.toLowerCase();
  if (lower === 'default') return null;
  if (lower === 'quick') return 'low';
  if (lower === 'standard') return 'medium';
  if (lower === 'max') {
    return supportedLevels.includes('max') ? 'max' : 'high';
  }
  return trimmed;
}

export function selectableLevelsForCapability(capability: ReasoningCapabilityDto): string[] {
  if (capability.kind === 'levels' || capability.kind === 'budget') {
    const base = capability.supported_levels.filter((level) => level.trim() !== '');
    return capability.mandatory
      ? base.filter((level) => {
          const lower = level.toLowerCase();
          return lower !== 'none' && lower !== 'off' && lower !== 'disabled';
        })
      : base;
  }
  if (capability.supports_custom_passthrough) {
    return [...CUSTOM_PASSTHROUGH_LEVELS];
  }
  return [];
}

export function formatReasoningLevelLabel(
  level: string | null | undefined,
  capability?: ReasoningCapabilityDto,
): string {
  const trimmed = level?.trim();
  if (!trimmed) return 'Default';
  const lower = trimmed.toLowerCase();
  const table = capability?.kind === 'budget' ? BUDGET_META : LEVEL_META;
  const known = table[lower];
  if (known) return known.label;
  return trimmed.charAt(0).toUpperCase() + trimmed.slice(1);
}

export function getReasoningLevelOptions(capability: ReasoningCapabilityDto): ReasoningLevelOption[] {
  const levels = selectableLevelsForCapability(capability);
  const table = capability.kind === 'budget' ? BUDGET_META : LEVEL_META;
  const defaultLower = capability.default_level?.toLowerCase();
  return levels.map((level) => {
    const lower = level.toLowerCase();
    const meta = table[lower];
    return {
      id: level,
      label: meta?.label ?? (level.charAt(0).toUpperCase() + level.slice(1)),
      description: meta?.description ?? `Native reasoning level "${level}"`,
      isDefault: Boolean(defaultLower && lower === defaultLower),
    };
  });
}

/**
 * Validate and resolve a session effort string against the active model's
 * `ReasoningCapabilityDto`. Gracefully falls back to `default_level` (or the
 * nearest supported level) when unsupported or conflicting with `mandatory`.
 */
export function resolveEffectiveReasoningEffort(
  effort: string | null | undefined,
  capability: ReasoningCapabilityDto | undefined,
): string | null {
  const cap = capability ?? EMPTY_REASONING_CAPABILITY;
  if (cap.kind === 'none' && !cap.supports_custom_passthrough) {
    return null;
  }

  if (cap.kind === 'toggle') {
    if (cap.mandatory) return 'enabled';
    const lower = effort?.trim().toLowerCase() ?? '';
    if (lower === 'disabled' || lower === 'none' || lower === 'off' || lower === 'false') {
      return 'disabled';
    }
    if (
      lower === 'enabled' ||
      lower === 'on' ||
      lower === 'true' ||
      lower === 'low' ||
      lower === 'medium' ||
      lower === 'high' ||
      lower === 'xhigh' ||
      lower === 'max' ||
      lower === 'quick' ||
      lower === 'standard'
    ) {
      return 'enabled';
    }
    const defLower = cap.default_level?.trim().toLowerCase();
    return defLower === 'enabled' ? 'enabled' : 'disabled';
  }

  if (cap.kind === 'levels' || cap.kind === 'budget') {
    const levels = selectableLevelsForCapability(cap);
    if (levels.length === 0) return null;

    const normalized = normalizeLegacyEffort(effort, levels);
    if (normalized) {
      const exact = levels.find((level) => level.toLowerCase() === normalized.toLowerCase());
      if (exact) return exact;
      if (!cap.mandatory && (normalized.toLowerCase() === 'off' || normalized.toLowerCase() === 'disabled')) {
        const offLevel = levels.find((level) => level.toLowerCase() === 'none' || level.toLowerCase() === 'off');
        if (offLevel) return offLevel;
      }
      if (cap.supports_custom_passthrough) {
        return normalized;
      }
    }

    if (cap.default_level) {
      const matchedDefault = levels.find(
        (level) => level.toLowerCase() === cap.default_level!.toLowerCase(),
      );
      if (matchedDefault) return matchedDefault;
    }

    const medium = levels.find((level) => level.toLowerCase() === 'medium');
    return medium ?? levels[0] ?? null;
  }

  // Custom OpenAI-compatible passthrough (`kind === 'none' && supports_custom_passthrough === true`)
  const normalized = normalizeLegacyEffort(effort, CUSTOM_PASSTHROUGH_LEVELS);
  if (!normalized || normalized.toLowerCase() === 'none' || normalized.toLowerCase() === 'off') {
    return cap.default_level ?? null;
  }
  return normalized;
}
