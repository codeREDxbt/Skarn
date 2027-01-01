//! Validation and loading for the per-run tool-effect ledger.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use serde_json::Value;

use crate::journal::{check_file, checked_run_dir};
use crate::{RunId, WorkflowError};

use super::{ledger_error, ToolEffectPhase, ToolEffectRecord, ToolEffectStep, TOOL_EFFECTS_FILE};

/// Longest ledger file accepted by the preflight (16 MiB).
const MAX_LEDGER_BYTES: u64 = 16 * 1024 * 1024;

/// Read and validate one run's ledger. A missing file is an empty ledger; a
/// malformed, non-contiguous, foreign or unpaired-at-finish file is a typed
/// error.
///
/// # Errors
/// Invalid run id, untrusted path, oversized file, unreadable bytes, or any
/// record that cannot be proven well formed.
pub fn load_tool_effects(
    workspace: &Path,
    run_id: &RunId,
) -> Result<Vec<ToolEffectRecord>, WorkflowError> {
    let dir = checked_run_dir(workspace, run_id, false).map_err(ledger_error)?;
    load_records_at(&dir.join(TOOL_EFFECTS_FILE), run_id.as_str())
}

/// One attempt as proven by the records read so far.
struct TrackedAttempt {
    attempt: u32,
    call_id: String,
    tool: String,
    step: Option<ToolEffectStep>,
    args: Option<Value>,
    open: bool,
    ok: Option<bool>,
    acknowledged: bool,
    replayed: bool,
}

pub(super) fn load_records_at(
    path: &Path,
    run_id: &str,
) -> Result<Vec<ToolEffectRecord>, WorkflowError> {
    check_file(path).map_err(ledger_error)?;
    let size = match fs::metadata(path) {
        Ok(metadata) => metadata.len(),
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ledger_error(format!(
                "cannot inspect {}: {source}",
                path.display()
            )))
        }
    };
    if size > MAX_LEDGER_BYTES {
        return Err(ledger_error(format!(
            "{} is {size} bytes, over the {MAX_LEDGER_BYTES}-byte cap",
            path.display()
        )));
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(source) if source.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(source) => {
            return Err(ledger_error(format!(
                "cannot read {}: {source}",
                path.display()
            )))
        }
    };
    let text = std::str::from_utf8(&bytes).map_err(|_| {
        ledger_error(format!(
            "{} is not UTF-8; the ledger is corrupt",
            path.display()
        ))
    })?;
    let mut records = Vec::new();
    let mut effects: BTreeMap<String, TrackedAttempt> = BTreeMap::new();
    for (offset, line) in text.lines().enumerate() {
        let line_number = offset + 1;
        if line.trim().is_empty() {
            return Err(ledger_error(format!(
                "{} has an empty record at line {line_number}",
                path.display()
            )));
        }
        let record: ToolEffectRecord = serde_json::from_str(line).map_err(|error| {
            ledger_error(format!(
                "{} has an unreadable record at line {line_number}: {error}",
                path.display()
            ))
        })?;
        if record.seq != offset as u64 + 1 {
            return Err(ledger_error(format!(
                "{} has a non-contiguous sequence at line {line_number}",
                path.display()
            )));
        }
        if record.run_id != run_id {
            return Err(ledger_error(format!(
                "{} has a record for another run at line {line_number}",
                path.display()
            )));
        }
        if record.effect_id.trim().is_empty()
            || record.call_id.trim().is_empty()
            || record.tool.trim().is_empty()
        {
            return Err(ledger_error(format!(
                "{} has an incomplete record at line {line_number}",
                path.display()
            )));
        }
        if record.attempt == 0 {
            return Err(ledger_error(format!(
                "{} has attempt 0 at line {line_number}",
                path.display()
            )));
        }
        match record.phase {
            ToolEffectPhase::Started => {
                if record.ok.is_some()
                    || record.error.is_some()
                    || record.acknowledged_by.is_some()
                    || record.acknowledged_reason.is_some()
                {
                    return Err(ledger_error(format!(
                        "{} has an outcome field on a started record at line {line_number}",
                        path.display()
                    )));
                }
                if record.attempt != 1
                    && !effects
                        .get(record.effect_id.as_str())
                        .is_some_and(|previous| {
                            previous.attempt.checked_add(1) == Some(record.attempt)
                        })
                {
                    return Err(ledger_error(format!(
                        "{} starts attempt {} out of order at line {line_number}",
                        path.display(),
                        record.attempt
                    )));
                }
                match effects.get_mut(record.effect_id.as_str()) {
                    Some(previous) => {
                        if previous.call_id != record.call_id
                            || previous.tool != record.tool
                            || previous.step != record.step
                            || previous.args != record.args
                        {
                            return Err(ledger_error(format!(
                                "{} changed the call identity at line {line_number}",
                                path.display()
                            )));
                        }
                        if !previous.acknowledged {
                            return Err(ledger_error(format!(
                                "{} starts a retry without an acknowledgement at line {line_number}",
                                path.display()
                            )));
                        }
                        if previous.ok == Some(true) {
                            return Err(ledger_error(format!(
                                "{} retries an attempt that completed successfully at line {line_number}",
                                path.display()
                            )));
                        }
                        previous.attempt = record.attempt;
                        previous.open = true;
                        previous.ok = None;
                        previous.acknowledged = false;
                        previous.replayed = false;
                    }
                    None => {
                        effects.insert(
                            record.effect_id.clone(),
                            TrackedAttempt {
                                attempt: record.attempt,
                                call_id: record.call_id.clone(),
                                tool: record.tool.clone(),
                                step: record.step.clone(),
                                args: record.args.clone(),
                                open: true,
                                ok: None,
                                acknowledged: false,
                                replayed: false,
                            },
                        );
                    }
                }
            }
            ToolEffectPhase::Finished => {
                if record.ok.is_none() {
                    return Err(ledger_error(format!(
                        "{} has a finished record without an outcome at line {line_number}",
                        path.display()
                    )));
                }
                if record.ok == Some(true) && record.error.is_some() {
                    return Err(ledger_error(format!(
                        "{} has an error on a successful finish at line {line_number}",
                        path.display()
                    )));
                }
                if record.acknowledged_by.is_some() || record.acknowledged_reason.is_some() {
                    return Err(ledger_error(format!(
                        "{} has acknowledgement evidence on a finished record at line {line_number}",
                        path.display()
                    )));
                }
                let Some(state) = effects.get_mut(record.effect_id.as_str()) else {
                    return Err(ledger_error(format!(
                        "{} has a finished record without a start at line {line_number}",
                        path.display()
                    )));
                };
                if state.attempt != record.attempt {
                    return Err(ledger_error(format!(
                        "{} finishes the wrong attempt at line {line_number}",
                        path.display()
                    )));
                }
                if !state.open {
                    return Err(ledger_error(format!(
                        "{} finishes one attempt twice at line {line_number}",
                        path.display()
                    )));
                }
                if state.call_id != record.call_id || state.tool != record.tool {
                    return Err(ledger_error(format!(
                        "{} changed the call identity at line {line_number}",
                        path.display()
                    )));
                }
                state.open = false;
                state.ok = record.ok;
            }
            ToolEffectPhase::Acknowledged => {
                if record.ok.is_some() || record.error.is_some() {
                    return Err(ledger_error(format!(
                        "{} has an outcome field on an acknowledged record at line {line_number}",
                        path.display()
                    )));
                }
                if record
                    .acknowledged_by
                    .as_deref()
                    .is_none_or(|by| by.trim().is_empty())
                {
                    return Err(ledger_error(format!(
                        "{} has no acknowledgement actor at line {line_number}",
                        path.display()
                    )));
                }
                let Some(state) = effects.get_mut(record.effect_id.as_str()) else {
                    return Err(ledger_error(format!(
                        "{} acknowledges an effect without a start at line {line_number}",
                        path.display()
                    )));
                };
                if state.attempt != record.attempt {
                    return Err(ledger_error(format!(
                        "{} acknowledges the wrong attempt at line {line_number}",
                        path.display()
                    )));
                }
                if state.acknowledged {
                    return Err(ledger_error(format!(
                        "{} acknowledges one attempt twice at line {line_number}",
                        path.display()
                    )));
                }
                state.acknowledged = true;
            }
            ToolEffectPhase::Replayed => {
                if record.ok.is_some()
                    || record.error.is_some()
                    || record.acknowledged_by.is_some()
                    || record.acknowledged_reason.is_some()
                {
                    return Err(ledger_error(format!(
                        "{} has an outcome field on a replayed record at line {line_number}",
                        path.display()
                    )));
                }
                let Some(state) = effects.get_mut(record.effect_id.as_str()) else {
                    return Err(ledger_error(format!(
                        "{} replays an effect without a start at line {line_number}",
                        path.display()
                    )));
                };
                if state.attempt != record.attempt || state.ok != Some(true) || state.open {
                    return Err(ledger_error(format!(
                        "{} replays an attempt that did not complete at line {line_number}",
                        path.display()
                    )));
                }
                if state.replayed {
                    return Err(ledger_error(format!(
                        "{} replays one attempt twice at line {line_number}",
                        path.display()
                    )));
                }
                state.replayed = true;
            }
        }
        records.push(record);
    }
    Ok(records)
}
