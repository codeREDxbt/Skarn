use std::collections::VecDeque;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::orchestrator::DecisionOutcome;
use crate::scrub_secrets;
use crate::types::{DecisionPhase, DecisionType, ExecutionTier};

pub const MAX_TELEMETRY_FILE_BYTES: u64 = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum ConfidenceBucket {
    #[serde(rename = "lt_0_50")]
    Lt050,
    #[serde(rename = "0_50_0_80")]
    From050To080,
    #[serde(rename = "0_80_0_95")]
    From080To095,
    #[serde(rename = "gte_0_95")]
    Gte095,
}

impl ConfidenceBucket {
    pub fn from_confidence(conf: f64) -> Option<Self> {
        if !conf.is_finite() {
            return None;
        }
        if conf < 0.50 {
            Some(Self::Lt050)
        } else if conf < 0.80 {
            Some(Self::From050To080)
        } else if conf < 0.95 {
            Some(Self::From080To095)
        } else {
            Some(Self::Gte095)
        }
    }
}

/// Privacy-safe decision telemetry record.
/// Contains ZERO API keys, auth headers, workspace paths, or source code snippets.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DecisionTelemetryRecord {
    pub trace_id: String,
    pub timestamp_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
    pub decision_type: DecisionType,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confidence_bucket: Option<ConfidenceBucket>,
    pub latency_ms: u64,
    pub validation_outcome: String,
    pub approval_outcome: String,
    pub escalation_outcome: String,
    pub verification_outcome: String,
    pub estimated_cost_usd: f64,
}

impl DecisionTelemetryRecord {
    pub fn from_outcome(
        outcome: &DecisionOutcome,
        decision_type: DecisionType,
        timestamp_ms: u64,
    ) -> Self {
        let expl = &outcome.explanation;
        let validation_outcome = if !outcome.validation_errors.is_empty() {
            "rejected".to_owned()
        } else if outcome.validated_decision.is_some() {
            "valid".to_owned()
        } else {
            "none".to_owned()
        };
        let approval_outcome = if outcome.phase == DecisionPhase::ApprovalPending {
            "pending".to_owned()
        } else if expl.fsm_path.contains(&DecisionPhase::ApprovalPending) {
            if outcome.phase == DecisionPhase::Rejected {
                "denied".to_owned()
            } else {
                "approved".to_owned()
            }
        } else if outcome.executed {
            "auto".to_owned()
        } else {
            "none".to_owned()
        };
        let escalation_outcome = if expl.privacy_blocked_cloud {
            "blocked_by_local_only".to_owned()
        } else if expl.selected_tier == ExecutionTier::Tier3GeneralLlm
            || outcome.phase == DecisionPhase::Escalated
        {
            "escalated_tier3".to_owned()
        } else {
            "none".to_owned()
        };
        let verification_outcome = match outcome.phase {
            DecisionPhase::Verified => "verified",
            DecisionPhase::Stale => "stale",
            DecisionPhase::Failed => "failed",
            DecisionPhase::Cancelled => "cancelled",
            DecisionPhase::Rejected => "rejected",
            DecisionPhase::Escalated => "escalated",
            DecisionPhase::ApprovalPending => "pending",
            _ => "in_progress",
        }
        .to_owned();

        Self {
            trace_id: scrub_secrets(&expl.trace_id),
            timestamp_ms,
            provider_id: expl.provider_id.as_deref().map(scrub_secrets),
            model_id: expl.model_id.as_deref().map(scrub_secrets),
            decision_type,
            confidence_bucket: expl
                .raw_confidence
                .and_then(ConfidenceBucket::from_confidence),
            latency_ms: expl.latency_ms,
            validation_outcome,
            approval_outcome,
            escalation_outcome,
            verification_outcome,
            estimated_cost_usd: expl.usage.map(|u| u.estimated_cost_usd).unwrap_or(0.0),
        }
    }

    fn scrubbed(mut self) -> Self {
        self.trace_id = scrub_secrets(&self.trace_id);
        self.provider_id = self.provider_id.as_deref().map(scrub_secrets);
        self.model_id = self.model_id.as_deref().map(scrub_secrets);
        self.validation_outcome = scrub_secrets(&self.validation_outcome);
        self.approval_outcome = scrub_secrets(&self.approval_outcome);
        self.escalation_outcome = scrub_secrets(&self.escalation_outcome);
        self.verification_outcome = scrub_secrets(&self.verification_outcome);
        if !self.estimated_cost_usd.is_finite() || self.estimated_cost_usd < 0.0 {
            self.estimated_cost_usd = 0.0;
        }
        self
    }
}

pub fn default_telemetry_jsonl_path() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|p| p.join("Skarn").join("telemetry").join("decisions.jsonl"))
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            if !xdg.trim().is_empty() {
                return Some(
                    PathBuf::from(xdg.trim())
                        .join("skarn")
                        .join("telemetry")
                        .join("decisions.jsonl"),
                );
            }
        }
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|p| p.join(".local/share/skarn/telemetry/decisions.jsonl"))
    }
}

pub struct DecisionTelemetrySink {
    capacity: usize,
    buffer: Mutex<VecDeque<DecisionTelemetryRecord>>,
    jsonl_path: Option<PathBuf>,
    max_file_bytes: u64,
}

impl DecisionTelemetrySink {
    pub fn new_in_memory(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            buffer: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            jsonl_path: None,
            max_file_bytes: MAX_TELEMETRY_FILE_BYTES,
        }
    }

    pub fn with_jsonl_path(capacity: usize, jsonl_path: PathBuf) -> Self {
        Self {
            capacity: capacity.max(1),
            buffer: Mutex::new(VecDeque::with_capacity(capacity.max(1))),
            jsonl_path: Some(jsonl_path),
            max_file_bytes: MAX_TELEMETRY_FILE_BYTES,
        }
    }

    pub fn with_max_file_bytes(mut self, max_bytes: u64) -> Self {
        self.max_file_bytes = max_bytes.max(1024);
        self
    }

    pub fn record(&self, record: DecisionTelemetryRecord) {
        let clean = record.scrubbed();
        {
            let mut guard = self.buffer.lock().unwrap_or_else(|p| p.into_inner());
            if guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(clean.clone());
        }
        if let Some(ref path) = self.jsonl_path {
            let _ = append_rotated_jsonl(path, &clean, self.max_file_bytes);
        }
    }

    pub fn snapshot(&self) -> Vec<DecisionTelemetryRecord> {
        self.buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub fn len(&self) -> usize {
        self.buffer.lock().unwrap_or_else(|p| p.into_inner()).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        self.buffer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}

fn append_rotated_jsonl(
    path: &Path,
    record: &DecisionTelemetryRecord,
    max_bytes: u64,
) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if let Ok(meta) = std::fs::metadata(path) {
        if meta.len() >= max_bytes {
            let rotated = path.with_extension("1.jsonl");
            if rotated.exists() {
                let _ = std::fs::remove_file(&rotated);
            }
            let _ = std::fs::rename(path, &rotated);
        }
    }
    let line = serde_json::to_string(record).map_err(std::io::Error::other)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    writeln!(file, "{line}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn telemetry_sink_scrubs_secrets_and_rotates_jsonl() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("decisions.jsonl");
        let sink =
            DecisionTelemetrySink::with_jsonl_path(4, path.clone()).with_max_file_bytes(1024);

        for i in 0..20 {
            sink.record(DecisionTelemetryRecord {
                trace_id: format!("trace-{i}-AIzaSySecret1234567890"),
                timestamp_ms: 1000 + i,
                provider_id: Some("Bearer sk-secret12345678".to_owned()),
                model_id: Some("x-goog-api-key: AIzaSySecret1234567890".to_owned()),
                decision_type: DecisionType::Action,
                confidence_bucket: ConfidenceBucket::from_confidence(0.92),
                latency_ms: 25,
                validation_outcome: "valid".to_owned(),
                approval_outcome: "auto".to_owned(),
                escalation_outcome: "none".to_owned(),
                verification_outcome: "verified".to_owned(),
                estimated_cost_usd: 0.0001,
            });
        }

        let snap = sink.snapshot();
        assert_eq!(snap.len(), 4);
        let serialized = serde_json::to_string(&snap).unwrap();
        assert!(!serialized.contains("AIzaSy"));
        assert!(!serialized.contains("sk-secret"));
        assert!(path.exists());
        assert!(
            path.with_extension("1.jsonl").exists(),
            "expected rotated jsonl"
        );
        let disk_text = std::fs::read_to_string(&path).unwrap();
        assert!(!disk_text.contains("AIzaSy"));
        assert!(!disk_text.contains("sk-secret"));
    }
}
