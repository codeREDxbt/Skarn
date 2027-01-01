use skarn_protocol::WorkflowStatus;

use super::workflow_stream::{
    workflow_report_item_text, workflow_step_dto, workflow_step_label, workflow_step_status,
};

/// The history a durable journal can prove: its explicit per-step, report and
/// artifact records, with the terminal run report filling only the fields the
/// older format never wrote.
///
/// Every field stays empty when the journal did not record it: the bootstrap
/// must never fabricate progress the journal did not record.
#[derive(Default)]
pub(super) struct WorkflowRunHistory {
    phases: Vec<String>,
    steps: Vec<skarn_protocol::WorkflowStepDto>,
    reports: Vec<skarn_protocol::WorkflowReportDto>,
    artifacts: Vec<skarn_protocol::WorkflowArtifactDto>,
    /// Per-phase receipt usage, in phase order. See [`workflow_run_history`].
    pub(super) phase_usage: Vec<skarn_protocol::WorkflowPhaseUsageDto>,
    tokens: u64,
    cost_usd: f64,
    error: Option<String>,
    /// Non-fabricated explanation when part of the journal could not be read.
    note: Option<String>,
}

/// Rebuild a completed (or interrupted) run's history from its journal.
///
/// Explicit records are the source of truth:
///
/// * `engine_step_started` / `engine_step_finished` Ã¢â‚¬â€  every step, its phase
///   and its final status;
/// * `engine_report_item` Ã¢â‚¬â€  every `report(item, artifactId)` that reached the
///   host, with its run-wide ordinal so `report-N` ids never shift;
/// * `engine_artifact` Ã¢â‚¬â€  every artifact with its full markdown/file content,
///   independent of the terminal report or a `null` step value;
/// * `engine_phase_usage` — one additive per-phase usage delta per billed
///   step; a journal written before those records falls back to the step
///   records grouped by phase.
///
/// A journal written before those records existed still loads: steps come
/// from the step records (with an unknown phase), reports from the successful
/// report steps' inputs, and artifacts from the terminal report. Anything the
/// journal cannot prove is omitted, never invented.
pub(super) fn workflow_run_history(
    journal: &skarn_workflow::journal::LoadedJournal,
) -> WorkflowRunHistory {
    use skarn_workflow::{ArtifactContent, ReportItemRecord, StepFinishRecord, StepStartRecord};

    let mut history = WorkflowRunHistory::default();
    let mut terminal: Option<skarn_workflow::WorkflowReport> = None;
    let mut starts: std::collections::BTreeMap<u64, StepStartRecord> =
        std::collections::BTreeMap::new();
    let mut finishes: std::collections::BTreeMap<u64, StepFinishRecord> =
        std::collections::BTreeMap::new();
    let mut report_records: std::collections::BTreeMap<u64, ReportItemRecord> =
        std::collections::BTreeMap::new();
    let mut artifact_records: Vec<skarn_workflow::ArtifactRecord> = Vec::new();
    let mut seen_artifacts = std::collections::HashSet::new();
    let mut has_report_records = false;
    let mut has_artifact_records = false;
    // Explicit per-phase deltas, summed in first-seen phase order.
    let mut phase_usage: Vec<skarn_protocol::WorkflowPhaseUsageDto> = Vec::new();
    // A step whose delta is explicit must never also be counted from its
    // step record: that would double count a resumed journal.
    let mut explicit_steps: std::collections::HashSet<u64> = std::collections::HashSet::new();
    let mut dropped = false;

    for entry in &journal.entries {
        match entry.kind.as_str() {
            "phase_started" => match entry
                .payload
                .get("phase")
                .and_then(serde_json::Value::as_str)
            {
                Some(name) if !name.trim().is_empty() => {
                    if !history.phases.iter().any(|phase| phase == name) {
                        history.phases.push(name.to_owned());
                    }
                }
                _ => dropped = true,
            },
            "engine_step_started" => {
                match serde_json::from_value::<StepStartRecord>(entry.payload.clone()) {
                    Ok(start) => {
                        starts.insert(start.step.index, start);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_step_finished" => {
                match serde_json::from_value::<StepFinishRecord>(entry.payload.clone()) {
                    Ok(finish) => {
                        finishes.insert(finish.step.index, finish);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_report_item" => {
                has_report_records = true;
                match serde_json::from_value::<ReportItemRecord>(entry.payload.clone()) {
                    // First record per ordinal wins: a resumed run may append
                    // again, and the original live id must not move.
                    Ok(record) => {
                        report_records.entry(record.index).or_insert(record);
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_artifact" => {
                has_artifact_records = true;
                match serde_json::from_value::<skarn_workflow::ArtifactRecord>(
                    entry.payload.clone(),
                ) {
                    Ok(record) => {
                        if seen_artifacts.insert(record.artifact.id.clone()) {
                            artifact_records.push(record);
                        }
                    }
                    Err(_) => dropped = true,
                }
            }
            "engine_phase_usage" => {
                match serde_json::from_value::<skarn_workflow::PhaseUsageRecord>(
                    entry.payload.clone(),
                ) {
                    Ok(record) if !record.phase.trim().is_empty() => {
                        explicit_steps.insert(record.step_id);
                        add_phase_usage(
                            &mut phase_usage,
                            &record.phase,
                            record.tokens,
                            record.cost_usd,
                        );
                    }
                    _ => dropped = true,
                }
            }
            "engine_run_finished" => {
                match serde_json::from_value::<skarn_workflow::WorkflowReport>(
                    entry.payload.clone(),
                ) {
                    Ok(report) => terminal = Some(report),
                    Err(_) => dropped = true,
                }
            }
            _ => {}
        }
    }

    // Steps in engine order. A terminal report covers a journal that predates
    // the explicit step records; its phase stays unknown (empty).
    if starts.is_empty() {
        if let Some(report) = &terminal {
            history.steps = report
                .steps
                .iter()
                .map(|step| workflow_step_dto(step.clone(), String::new()))
                .collect();
        }
    } else {
        let mut spent_usd = 0.0;
        let mut tokens = 0u64;
        for (index, start) in &starts {
            let finish = finishes.get(index);
            if let Some(finish) = finish {
                spent_usd += finish.cost_usd;
                tokens = tokens.saturating_add(finish.tokens);
            }
            let step = finish.map_or(&start.step, |finish| &finish.step);
            // Finish phase wins for a `phase()` step: it is the marker that
            // just opened. Every other step keeps the phase it started in.
            let phase = finish
                .and_then(|finish| finish.phase.clone())
                .or_else(|| start.phase.clone())
                .unwrap_or_default();
            if step.kind == skarn_workflow::StepKind::Phase
                && !phase.trim().is_empty()
                && !history.phases.iter().any(|known| known == &phase)
            {
                history.phases.push(phase.clone());
            }
            // Fallback for a step record with no explicit delta (a journal written
            // before `engine_phase_usage`, or a mixed older prefix): group the
            // step's own receipt delta by its phase. An explicit delta for the
            // same step wins, so no attempt is counted twice.
            if !explicit_steps.contains(index) {
                if let Some(finish) = finish {
                    if (finish.tokens > 0 || finish.cost_usd > 0.0) && !phase.trim().is_empty() {
                        add_phase_usage(&mut phase_usage, &phase, finish.tokens, finish.cost_usd);
                    }
                }
            }
            let (status, error) = match finish {
                Some(finish) => (
                    workflow_step_status(finish.step.status),
                    finish.step.error.clone(),
                ),
                None => (WorkflowStatus::Running, None),
            };
            history.steps.push(skarn_protocol::WorkflowStepDto {
                id: format!("step-{}", index),
                phase,
                label: if step.detail.is_empty() {
                    workflow_step_label(step.kind).to_owned()
                } else {
                    step.detail.clone()
                },
                status,
                agent: step.agent.clone(),
                detail: error,
            });
        }
        history.cost_usd = spent_usd;
        history.tokens = tokens;
    }

    // Phase summary: phase order first, with explicit zeros for a phase that
    // had no billed step, then any phase that only the usage records named.
    // No usage evidence means no rows at all — the panel then renders no
    // per-phase numbers instead of a fabricated $0 for real spend.
    if !phase_usage.is_empty() {
        let mut ordered = Vec::with_capacity(history.phases.len() + phase_usage.len());
        for name in &history.phases {
            ordered.push(
                phase_usage
                    .iter()
                    .find(|usage| &usage.phase == name)
                    .cloned()
                    .unwrap_or_else(|| skarn_protocol::WorkflowPhaseUsageDto {
                        phase: name.clone(),
                        tokens: 0,
                        cost_usd: 0.0,
                    }),
            );
        }
        for usage in phase_usage {
            if !ordered.iter().any(|known| known.phase == usage.phase) {
                ordered.push(usage);
            }
        }
        history.phase_usage = ordered;
    }

    // Reports: the explicit ordinal is the live `report-N` id.
    if has_report_records {
        for (ordinal, record) in &report_records {
            history.reports.push(skarn_protocol::WorkflowReportDto {
                id: format!("report-{ordinal}"),
                item: workflow_report_item_text(&record.item),
                artifact_id: record.artifact_id.clone(),
                phase: record.phase.clone(),
            });
        }
    } else if let Some(report) = &terminal {
        // Pre-explicit journal: only a report step recorded as Ok can prove the
        // item reached the host. A failed report step is omitted.
        let mut ordinal = 0u64;
        for step in &report.steps {
            if step.kind != skarn_workflow::StepKind::Report
                || step.status != skarn_workflow::StepStatus::Ok
            {
                continue;
            }
            ordinal += 1;
            let Some(items) = starts
                .get(&step.index)
                .and_then(|start| start.inputs.as_array())
            else {
                dropped = true;
                continue;
            };
            let Some(item) = items.first() else {
                dropped = true;
                continue;
            };
            history.reports.push(skarn_protocol::WorkflowReportDto {
                id: format!("report-{ordinal}"),
                item: workflow_report_item_text(item),
                artifact_id: items
                    .get(1)
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_owned),
                phase: starts
                    .get(&step.index)
                    .and_then(|start| start.phase.clone()),
            });
        }
    }

    // Artifacts: explicit records carry content and title even when the step
    // value was null or the terminal report is missing.
    if has_artifact_records {
        for record in &artifact_records {
            let (kind, body) = match &record.artifact.content {
                ArtifactContent::Markdown(body) => ("markdown".to_owned(), body.clone()),
                ArtifactContent::File(path) => ("file".to_owned(), path.clone()),
            };
            history.artifacts.push(skarn_protocol::WorkflowArtifactDto {
                id: record.artifact.id.clone(),
                title: record.artifact.title.clone().unwrap_or_default(),
                kind,
                body,
                phase: record.phase.clone(),
            });
        }
    } else if let Some(report) = &terminal {
        history.artifacts = report
            .artifacts
            .iter()
            .map(|artifact| {
                let (kind, body) = match &artifact.content {
                    ArtifactContent::Markdown(body) => ("markdown".to_owned(), body.clone()),
                    ArtifactContent::File(path) => ("file".to_owned(), path.clone()),
                };
                skarn_protocol::WorkflowArtifactDto {
                    id: artifact.id.clone(),
                    title: artifact.title.clone().unwrap_or_default(),
                    kind,
                    body,
                    phase: None,
                }
            })
            .collect();
    }

    if let Some(report) = terminal {
        history.cost_usd = history.cost_usd.max(report.cost_usd);
        history.tokens = history.tokens.max(report.tokens);
        history.error = report.error;
    }
    if history.error.is_none() {
        history.error = finishes
            .values()
            .rev()
            .find(|finish| finish.step.status == skarn_workflow::StepStatus::Failed)
            .and_then(|finish| finish.step.error.clone());
    }
    if dropped || journal.is_damaged() {
        history.note = Some(
            "Some journal records could not be reconstructed; missing items are omitted.".into(),
        );
    }
    history
}

/// Add one usage delta to a per-phase accumulator (first-seen phase order).
///
/// A blank phase is unphased usage and never becomes a row: the run total
/// still owns it, and the phase summary must not attribute it to a made-up
/// phase. Saturating token addition mirrors [`skarn_workflow::Budget`].
fn add_phase_usage(
    usage: &mut Vec<skarn_protocol::WorkflowPhaseUsageDto>,
    phase: &str,
    tokens: u64,
    cost_usd: f64,
) {
    if phase.trim().is_empty() || !cost_usd.is_finite() || cost_usd < 0.0 {
        return;
    }
    if let Some(existing) = usage.iter_mut().find(|entry| entry.phase == phase) {
        existing.tokens = existing.tokens.saturating_add(tokens);
        existing.cost_usd += cost_usd;
        return;
    }
    usage.push(skarn_protocol::WorkflowPhaseUsageDto {
        phase: phase.to_owned(),
        tokens,
        cost_usd,
    });
}

/// Read a journal's terminal status, preferring the raw
/// `engine_run_finished` record over the typed resume plan.
///
/// The raw record is authoritative when the engine's report payload cannot be
/// fully parsed (for example, only `{"status":"budget_exceeded"}` survived):
/// the shell must still know a cap fired before it offers or accepts a resume.
pub(super) fn workflow_terminal_status(
    journal: &skarn_workflow::journal::LoadedJournal,
) -> Option<skarn_workflow::journal::RunStatus> {
    journal
        .entries
        .iter()
        .rev()
        .find_map(|entry| {
            if entry.kind != "engine_run_finished" {
                return None;
            }
            match entry
                .payload
                .get("status")
                .and_then(serde_json::Value::as_str)
            {
                Some(status) if status.eq_ignore_ascii_case("completed") => {
                    Some(skarn_workflow::journal::RunStatus::Completed)
                }
                Some(status) if status.eq_ignore_ascii_case("failed") => {
                    Some(skarn_workflow::journal::RunStatus::Failed)
                }
                Some(status) if status.eq_ignore_ascii_case("stopped") => {
                    Some(skarn_workflow::journal::RunStatus::Stopped)
                }
                Some(status)
                    if status.eq_ignore_ascii_case("budget_exceeded")
                        || status.eq_ignore_ascii_case("BudgetExceeded") =>
                {
                    Some(skarn_workflow::journal::RunStatus::BudgetExceeded)
                }
                _ => None,
            }
        })
        .or_else(|| journal.resume_plan().run_status())
}

/// Discover durable runs for the bootstrap. Corrupt or foreign directories are
/// omitted: the panel must never offer to resume something the engine cannot
/// prove it owns.
pub(super) fn persisted_workflow_runs(
    root: &std::path::Path,
) -> Vec<skarn_protocol::WorkflowPersistedRunDto> {
    let mut seen_ids = std::collections::HashSet::new();
    let mut run_ids = Vec::new();
    for rel in [
        skarn_workflow::journal::JOURNAL_DIR,
        skarn_workflow::journal::LEGACY_JOURNAL_DIR,
    ] {
        let dir = root.join(rel);
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().to_string();
            if seen_ids.insert(name.clone()) {
                run_ids.push(name);
            }
        }
    }
    let mut runs = Vec::new();
    for name in run_ids {
        let id = skarn_workflow::RunId::from(name);
        let Ok(spec) = skarn_workflow::load_workflow_spec(root, &id) else {
            continue;
        };
        let Ok(journal) = skarn_workflow::journal::Journal::load(root, id.clone()) else {
            continue;
        };
        let status = workflow_terminal_status(&journal);
        let ambiguous_command = workflow_has_ambiguous_command(&journal);
        let budget_tripped = status == Some(skarn_workflow::journal::RunStatus::BudgetExceeded);
        let completed = status == Some(skarn_workflow::journal::RunStatus::Completed);
        let (partial_effects, ledger_block) = if completed || budget_tripped {
            (false, None)
        } else {
            match skarn_workflow::partial_effects(root, &id) {
                Ok(partial) if !partial.is_empty() => (
                    true,
                    Some(
                        "Earlier tool effects may already exist for this run. Resume needs an explicit acknowledgement."
                            .to_owned(),
                    ),
                ),
                Ok(_) => (false, None),
                Err(skarn_workflow::WorkflowError::ToolEffectLedger { message }) => (
                    false,
                    Some(format!(
                        "The tool-effect ledger is damaged and cannot be verified: {message}"
                    )),
                ),
                Err(error) => (
                    false,
                    Some(format!(
                        "Partial tool effects cannot be ruled out: {error}"
                    )),
                ),
            }
        };
        let history = workflow_run_history(&journal);
        let (status, detail) = match status {
            Some(skarn_workflow::journal::RunStatus::Completed) => {
                (WorkflowStatus::Completed, None)
            }
            Some(skarn_workflow::journal::RunStatus::Failed) => (
                WorkflowStatus::Failed,
                history
                    .error
                    .clone()
                    .or_else(|| Some("Interrupted after a failed step.".into())),
            ),
            Some(skarn_workflow::journal::RunStatus::Stopped) => (
                WorkflowStatus::Stopped,
                history
                    .error
                    .clone()
                    .or_else(|| Some("Stopped before completion.".into())),
            ),
            Some(skarn_workflow::journal::RunStatus::BudgetExceeded) => (
                WorkflowStatus::Failed,
                history.error.clone().or_else(|| {
                    Some(
                        "Stopped at its cost cap; continuing needs a new confirmed run and budget."
                            .into(),
                    )
                }),
            ),
            None => (
                WorkflowStatus::Pending,
                Some("Interrupted before completion.".into()),
            ),
        };
        runs.push(skarn_protocol::WorkflowPersistedRunDto {
            run_id: id.to_string(),
            name: spec.name,
            status,
            // A completed run is history, never a replay target. A budget trip
            // needs a new consent budget; an interrupted command may already
            // have side effects. Never offer any of them as a silent replay.
            resumable: !completed
                && !ambiguous_command
                && !budget_tripped
                && !journal.is_damaged()
                && !partial_effects
                && ledger_block.is_none(),
            partial_effects,
            detail: if ambiguous_command {
                Some("An interrupted command has ambiguous side effects and cannot resume.".into())
            } else if journal.is_damaged() {
                Some("The run journal is damaged and cannot resume safely.".into())
            } else if let Some(block) = ledger_block {
                Some(block)
            } else {
                detail.or_else(|| history.note.clone())
            },
            phases: history.phases,
            steps: history.steps,
            reports: history.reports,
            artifacts: history.artifacts,
            phase_usage: history.phase_usage,
            tokens: history.tokens,
            cost_usd: history.cost_usd,
        });
    }
    runs.sort_by(|a, b| b.run_id.cmp(&a.run_id));
    runs
}

/// Mirror the engine's fail-closed rule for an interrupted `world.run`: its
/// effects may already exist, so it must not be advertised as replayable.
fn workflow_has_ambiguous_command(journal: &skarn_workflow::journal::LoadedJournal) -> bool {
    let mut started = std::collections::BTreeMap::new();
    let mut finished = std::collections::BTreeMap::new();
    for entry in &journal.entries {
        match entry.kind.as_str() {
            "engine_step_started" => {
                let index = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("index"))
                    .and_then(serde_json::Value::as_u64);
                let kind = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("kind"))
                    .and_then(serde_json::Value::as_str);
                if let Some(index) = index {
                    started.insert(index, kind == Some("world_run"));
                }
            }
            "engine_step_finished" => {
                let index = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("index"))
                    .and_then(serde_json::Value::as_u64);
                let status = entry
                    .payload
                    .get("step")
                    .and_then(|step| step.get("status"))
                    .and_then(serde_json::Value::as_str);
                if let Some(index) = index {
                    finished.insert(index, status == Some("ok"));
                }
            }
            _ => {}
        }
    }
    started
        .iter()
        .any(|(index, is_command)| *is_command && finished.get(index) != Some(&true))
}
