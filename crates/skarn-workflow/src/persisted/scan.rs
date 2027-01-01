//! Durable journal record types, strict scan validation, and effect evidence.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::effects::{effect_states, EffectOutcome, ToolEffectRecord};
use crate::{RunStatus, StepKind, WorkflowError, WorkflowReport, WorkflowSpec, WorkflowStep};

use super::{persistence_error, EffectEvidence, IncompleteAsk, PartialEffects};

/// One `engine_step_started` record.
///
/// `phase` is the phase marker in effect when the step started. It is additive:
/// journals written before it existed deserialize with `None`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepStartRecord {
    /// The step identity and its initial (running) state.
    pub step: WorkflowStep,
    /// The call's normalized inputs, used to prove replay identity.
    pub inputs: Value,
    /// The current phase name, when the script declared one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// One `engine_step_finished` record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StepFinishRecord {
    /// The completed step identity.
    pub step: WorkflowStep,
    /// The step's value (`null` when it produced none).
    pub value: Value,
    /// Receipt cost for this step.
    pub cost_usd: f64,
    /// Receipt tokens for this step.
    pub tokens: u64,
    /// A successful ask's checkpoint, when the host supports one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_agent_state"
    )]
    pub agent_state: Option<Value>,
    /// The current phase name when the step finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// One `engine_report_item` record: a `report(item, artifactId?)` that
/// actually reached the host. A report step that failed before the host call
/// leaves no record, so history can never claim it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportItemRecord {
    /// The report step's identity.
    pub step_id: u64,
    /// The phase in effect when the item was reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// The 1-based report ordinal across the run (the live `report-N` id).
    pub index: u64,
    /// The reported JSON item, verbatim.
    pub item: Value,
    /// Optional artifact the item belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_id: Option<String>,
}

/// One `engine_artifact` record: an artifact with its full content, written
/// even when the terminal run report is missing or the step value is `null`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    /// The artifact step's identity.
    pub step_id: u64,
    /// The phase in effect when the artifact was produced.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// The artifact id, title and markdown/file content.
    pub artifact: crate::Artifact,
}

/// One `engine_phase_usage` record: the usage a single billed step added while
/// `phase` was in effect.
///
/// The record is an additive **delta**, not a running total: a resumed run
/// appends a new delta only for the steps it actually pays for again, so
/// summing every record per phase yields the true per-phase spend with no
/// double count. `step_id` names the step whose finish it mirrors, so a reader
/// can prefer the explicit delta over that step's record instead of adding
/// both. Phases with no billed step simply have no record; callers report them
/// as 0 rather than inventing one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PhaseUsageRecord {
    /// The durable step identity whose finish this delta mirrors.
    pub step_id: u64,
    /// The phase marker in effect when the step was billed.
    pub phase: String,
    /// Receipt tokens this step added.
    #[serde(default)]
    pub tokens: u64,
    /// Receipt USD this step added.
    #[serde(default)]
    pub cost_usd: f64,
}

// Preserve an explicitly supplied JSON null so the host can reject malformed
// checkpoints. A missing field alone means the older host had no checkpoint.
fn deserialize_agent_state<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Value>, D::Error> {
    Value::deserialize(deserializer).map(Some)
}

pub(super) struct SavedCall {
    pub(super) start: StepStartRecord,
    pub(super) finish: Option<StepFinishRecord>,
}

/// What a durable journal proves once every record has been validated.
pub(super) struct JournalScan {
    pub(super) calls: BTreeMap<u64, SavedCall>,
    pub(super) spent_usd: f64,
    pub(super) tokens: u64,
    /// The run's terminal record, when the run ended.
    pub(super) finished: Option<RunStatus>,
    /// At least one `engine_run_started` record matched the confirmed spec.
    confirmed: bool,
}

/// Validate a durable journal the way resume does, without side effects.
///
/// This is the single source of truth for [`incomplete_asks`] and
/// [`Durable::open`]: same record vocabulary, same sequence and identity
/// checks, same confirmation check. Anything it cannot prove is a typed error,
/// so a damaged journal can never look like a run with no work left.
pub(super) fn scan_journal(
    entries: &[crate::journal::JournalEntry],
    spec: &WorkflowSpec,
) -> Result<JournalScan, WorkflowError> {
    let mut scan = JournalScan {
        calls: BTreeMap::new(),
        spent_usd: 0.0,
        tokens: 0,
        finished: None,
        confirmed: false,
    };
    for (offset, entry) in entries.iter().enumerate() {
        if entry.seq != offset as u64 + 1 {
            return Err(persistence_error("non-contiguous journal sequence"));
        }
        match entry.kind.as_str() {
            "engine_step_started" => {
                let start: StepStartRecord =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
                if let Some(saved) = scan.calls.get(&start.step.index) {
                    if saved.start.inputs != start.inputs || saved.start.step != start.step {
                        return Err(persistence_error("step identity changed in journal"));
                    }
                } else {
                    if start.step.index != scan.calls.len() as u64 + 1 {
                        return Err(persistence_error("non-contiguous step identity"));
                    }
                    scan.calls.insert(
                        start.step.index,
                        SavedCall {
                            start,
                            finish: None,
                        },
                    );
                }
            }
            "engine_step_finished" => {
                let finish: StepFinishRecord =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
                if !finish.cost_usd.is_finite() || finish.cost_usd < 0.0 {
                    return Err(persistence_error("invalid usage delta"));
                }
                if finish.agent_state.is_some()
                    && (finish.step.kind != StepKind::Ask
                        || finish.step.status != crate::StepStatus::Ok
                        || finish.step.agent.is_none())
                {
                    return Err(persistence_error(
                        "agent checkpoint on an invalid or unsuccessful ask",
                    ));
                }
                scan.spent_usd += finish.cost_usd;
                scan.tokens = scan.tokens.saturating_add(finish.tokens);
                let saved = scan
                    .calls
                    .get_mut(&finish.step.index)
                    .ok_or_else(|| persistence_error("finish without start"))?;
                let mut identity = finish.step.clone();
                identity.status = crate::StepStatus::Running;
                identity.error = None;
                if saved.start.step != identity
                    || !matches!(
                        finish.step.status,
                        crate::StepStatus::Ok | crate::StepStatus::Failed
                    )
                {
                    return Err(persistence_error(
                        "invalid completed step identity or value",
                    ));
                }
                if saved
                    .finish
                    .as_ref()
                    .is_some_and(|f| f.step.status == crate::StepStatus::Ok)
                {
                    return Err(persistence_error("duplicate completed step"));
                }
                saved.finish = Some(finish);
            }
            "engine_run_finished" => {
                let report: WorkflowReport =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
                scan.finished = Some(report.status);
            }
            "engine_run_started" => {
                let approved: WorkflowSpec = serde_json::from_value(entry.payload["spec"].clone())
                    .map_err(persistence_error)?;
                let limits: crate::Limits = serde_json::from_value(entry.payload["limits"].clone())
                    .map_err(persistence_error)?;
                if approved != *spec
                    || limits != crate::Limits::default()
                    || entry.payload["version"] != 1
                {
                    return Err(persistence_error(
                        "journal confirmation or engine caps changed",
                    ));
                }
                scan.confirmed = true;
            }
            "engine_report_item" => {
                let _: ReportItemRecord =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
            }
            "engine_artifact" => {
                let _: ArtifactRecord =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
            }
            "engine_phase_usage" => {
                let usage: PhaseUsageRecord =
                    serde_json::from_value(entry.payload.clone()).map_err(persistence_error)?;
                if usage.phase.trim().is_empty() {
                    return Err(persistence_error("phase usage without a phase name"));
                }
                if !scan.calls.contains_key(&usage.step_id) {
                    return Err(persistence_error("phase usage without a step"));
                }
                // Phase usage is display evidence only: it never feeds the run
                // total (that is the step records' sum) or the cap. A malformed
                // value still fails the scan rather than rendering a lie.
                if !usage.cost_usd.is_finite() || usage.cost_usd < 0.0 {
                    return Err(persistence_error("invalid phase usage delta"));
                }
            }
            "phase_started" => {}
            _ => {
                return Err(persistence_error(format!(
                    "unknown durable record {}",
                    entry.kind
                )))
            }
        }
    }
    if !entries.is_empty() && !scan.confirmed {
        return Err(persistence_error("journal has no confirmed run record"));
    }
    Ok(scan)
}

impl JournalScan {
    /// The asks a resume would dispatch again, in original step order.
    ///
    /// Failed asks count: replay only returns a successful result, so a failed
    /// or interrupted ask is the next thing the engine pays for.
    pub(super) fn unfinished_asks(&self) -> Result<Vec<IncompleteAsk>, WorkflowError> {
        let mut asks = Vec::new();
        for saved in self.calls.values() {
            let step = &saved.start.step;
            if step.kind != StepKind::Ask
                || saved
                    .finish
                    .as_ref()
                    .is_some_and(|finish| finish.step.status == crate::StepStatus::Ok)
            {
                continue;
            }
            let agent = step.agent.clone().ok_or_else(|| {
                persistence_error(format!(
                    "unfinished ask step {} has no agent identity",
                    step.index
                ))
            })?;
            let label = step.detail.trim();
            asks.push(IncompleteAsk {
                step_id: step.index.to_string(),
                agent,
                label: (!label.is_empty()).then(|| label.to_owned()),
            });
        }
        Ok(asks)
    }

    /// Classify the ledger against this journal's proven step identities.
    pub(super) fn effect_evidence(&self, records: &[ToolEffectRecord]) -> EffectEvidence {
        let unfinished_asks: BTreeSet<u64> = self
            .calls
            .values()
            .filter(|saved| {
                saved.start.step.kind == StepKind::Ask
                    && !saved
                        .finish
                        .as_ref()
                        .is_some_and(|finish| finish.step.status == crate::StepStatus::Ok)
            })
            .map(|saved| saved.start.step.index)
            .collect();
        let mut evidence = EffectEvidence::default();
        for state in effect_states(records) {
            if state.acknowledged {
                // The owner accepted this attempt's risk in durable evidence.
                evidence.acknowledged.insert(state.effect_id);
                continue;
            }
            match state.outcome {
                EffectOutcome::Open => {
                    evidence.unfinished.insert(state.effect_id);
                }
                EffectOutcome::Finished { ok: false } => {
                    evidence.failed.insert(state.effect_id);
                }
                EffectOutcome::Finished { ok: true } => {
                    let known = state.step.as_ref().and_then(|step| {
                        step.step_id
                            .parse::<u64>()
                            .ok()
                            .filter(|index| self.calls.contains_key(index))
                    });
                    match known {
                        Some(index) if unfinished_asks.contains(&index) => {
                            evidence.unfinished_ask.insert(state.effect_id);
                        }
                        Some(_) => {}
                        None => {
                            evidence.unattributed.insert(state.effect_id);
                        }
                    }
                }
            }
        }
        evidence
    }

    /// Count the risks that still need an acknowledgement.
    pub(super) fn partial_effects(&self, records: &[ToolEffectRecord]) -> PartialEffects {
        let evidence = self.effect_evidence(records);
        PartialEffects {
            unfinished_effects: evidence.unfinished.len(),
            failed_effects: evidence.failed.len(),
            unfinished_ask_effects: evidence.unfinished_ask.len(),
            unattributed_effects: evidence.unattributed.len(),
            acknowledged_effects: evidence.acknowledged.len(),
        }
    }
}
