import type {
  BootstrapState,
  DecisionEvalReportDto,
  DecisionProviderKindDto,
  DecisionProviderStatusDto,
  DecisionProviderTestResultDto,
  DecisionTelemetryEntryDto,
  LayaHardwareProbeDto,
  LayaSelfTestReportDto,
  LayaStatusDto,
} from '../../bridge/bridge';

export type DecisionStoreState = {
  providerStatus: DecisionProviderStatusDto | null;
  hardwareProbe: LayaHardwareProbeDto | null;
  lastSelfTest: LayaSelfTestReportDto | null;
  testResults: Partial<Record<DecisionProviderKindDto, DecisionProviderTestResultDto>>;
  telemetry: DecisionTelemetryEntryDto[];
  telemetryLoading: boolean;
  telemetryError: string | null;
  evalReport: DecisionEvalReportDto | null;
  evalRunning: boolean;
  evalError: string | null;
};

type Listener = () => void;
const listeners = new Set<Listener>();

function emptyState(): DecisionStoreState {
  return {
    providerStatus: null,
    hardwareProbe: null,
    lastSelfTest: null,
    testResults: {},
    telemetry: [],
    telemetryLoading: false,
    telemetryError: null,
    evalReport: null,
    evalRunning: false,
    evalError: null,
  };
}

let state: DecisionStoreState = emptyState();
let snapshot: DecisionStoreState = state;

function notify(): void {
  snapshot = { ...state };
  for (const listener of listeners) listener();
}

export const decisionStore = {
  subscribe(listener: Listener): () => void {
    listeners.add(listener);
    return () => {
      listeners.delete(listener);
    };
  },

  getSnapshot(): DecisionStoreState {
    return snapshot;
  },

  hydrate(bootstrap: BootstrapState): void {
    const status = bootstrap.settings.decision_providers ?? null;
    state = {
      ...state,
      providerStatus: status,
      hardwareProbe: status?.laya.hardware ?? state.hardwareProbe,
      lastSelfTest: status?.laya.last_self_test ?? state.lastSelfTest,
    };
    notify();
  },

  applyProviderStatus(status: DecisionProviderStatusDto): void {
    state = {
      ...state,
      providerStatus: status,
      hardwareProbe: status.laya.hardware ?? state.hardwareProbe,
      lastSelfTest: status.laya.last_self_test ?? state.lastSelfTest,
    };
    notify();
  },

  applyLayaStatus(laya: LayaStatusDto): void {
    const nextProviderStatus = state.providerStatus
      ? { ...state.providerStatus, laya }
      : null;
    state = {
      ...state,
      providerStatus: nextProviderStatus,
      hardwareProbe: laya.hardware ?? state.hardwareProbe,
      lastSelfTest: laya.last_self_test ?? state.lastSelfTest,
    };
    notify();
  },

  applyHardwareProbe(probe: LayaHardwareProbeDto): void {
    const nextProviderStatus = state.providerStatus
      ? {
          ...state.providerStatus,
          laya: { ...state.providerStatus.laya, hardware: probe },
        }
      : null;
    state = {
      ...state,
      hardwareProbe: probe,
      providerStatus: nextProviderStatus,
    };
    notify();
  },

  applySelfTestReport(report: LayaSelfTestReportDto): void {
    const nextProviderStatus = state.providerStatus
      ? {
          ...state.providerStatus,
          laya: { ...state.providerStatus.laya, last_self_test: report },
        }
      : null;
    state = {
      ...state,
      lastSelfTest: report,
      providerStatus: nextProviderStatus,
    };
    notify();
  },

  applyTestResult(result: DecisionProviderTestResultDto): void {
    state = {
      ...state,
      testResults: {
        ...state.testResults,
        [result.provider]: result,
      },
    };
    notify();
  },

  setTelemetryLoading(loading: boolean, error: string | null = null): void {
    state = {
      ...state,
      telemetryLoading: loading,
      telemetryError: error,
    };
    notify();
  },

  applyTelemetry(entries: DecisionTelemetryEntryDto[]): void {
    state = {
      ...state,
      telemetry: entries,
      telemetryLoading: false,
      telemetryError: null,
    };
    notify();
  },

  setEvalRunning(running: boolean, error: string | null = null): void {
    state = {
      ...state,
      evalRunning: running,
      evalError: error,
    };
    notify();
  },

  applyEvalReport(report: DecisionEvalReportDto): void {
    state = {
      ...state,
      evalReport: report,
      evalRunning: false,
      evalError: null,
    };
    notify();
  },

  reset(): void {
    state = emptyState();
    notify();
  },
};

export function scrubDecisionText(raw: string): string {
  return raw
    .replace(/\bAIza[0-9A-Za-z_-]{10,}\b/g, '[REDACTED]')
    .replace(/\bsk-[A-Za-z0-9_-]{8,}\b/g, '[REDACTED]')
    .replace(/\bBearer\s+[A-Za-z0-9._~+/=-]{6,}/gi, 'Bearer [REDACTED]')
    .replace(/\bAuthorization\s*:\s*\S+/gi, 'Authorization: [REDACTED]')
    .replace(/\bx-goog-api-key\s*:\s*\S+/gi, 'x-goog-api-key: [REDACTED]')
    .replace(/\bx-api-key\s*:\s*\S+/gi, 'x-api-key: [REDACTED]');
}
