//! Durable execution handle holding the run lock, journal writer, and replay state.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;

use serde_json::Value;

use crate::journal::{check_file, checked_run_dir, Journal, JournalWriter};
use crate::{Host, RunStatus, StepKind, WorkflowError, WorkflowSpec, WorkflowStep};

use super::scan::{
    scan_journal, ArtifactRecord, PhaseUsageRecord, ReportItemRecord, SavedCall, StepFinishRecord,
    StepStartRecord,
};
use super::{
    acknowledge_partial_effects, incomplete_asks, load_workflow_spec, partial_effects,
    persistence_error, RunOptions, SPEC_FILE,
};

use std::sync::atomic::{AtomicU64, Ordering};

static SPEC_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_spec_new_atomic(
    dir: &std::path::Path,
    target: &std::path::Path,
    bytes: &[u8],
) -> Result<(), String> {
    let pid = std::process::id();
    let (tmp_path, mut tmp_file) = loop {
        let seq = SPEC_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = dir.join(format!(".spec.tmp.{pid}.{seq}"));
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(file) => break (candidate, file),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(format!("cannot create spec temp file: {err}")),
        }
    };
    let write_res = tmp_file.write_all(bytes).and_then(|()| tmp_file.sync_all());
    drop(tmp_file);
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot write spec temp file: {err}"));
    }
    if fs::symlink_metadata(target).is_ok() {
        let _ = fs::remove_file(&tmp_path);
        return Err("workflow spec already exists".to_owned());
    }
    let place_res = match fs::hard_link(&tmp_path, target) {
        Ok(()) => {
            let _ = fs::remove_file(&tmp_path);
            Ok(())
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Err(err),
        // Fall back to rename on filesystems without hard-link support (already under `run.lock`).
        Err(_) => fs::rename(&tmp_path, target),
    };
    if let Err(err) = place_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("cannot finalize spec file: {err}"));
    }
    #[cfg(unix)]
    {
        let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    }
    Ok(())
}

pub(crate) struct Durable {
    _lock: fs::File,
    writer: JournalWriter,
    calls: BTreeMap<u64, SavedCall>,
    pub(crate) spent_usd: f64,
    pub(crate) tokens: u64,
    host_cost: f64,
    host_tokens: u64,
}

impl Durable {
    pub(super) fn open(
        spec: &WorkflowSpec,
        options: &RunOptions,
        host: &dyn Host,
    ) -> Result<Self, WorkflowError> {
        let dir = checked_run_dir(&options.workspace_root, &options.run_id, !options.resume)
            .map_err(persistence_error)?;
        let path = dir.join(SPEC_FILE);
        check_file(&path).map_err(persistence_error)?;
        let lock_path = dir.join("run.lock");
        check_file(&lock_path).map_err(persistence_error)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(persistence_error)?;
        lock.try_lock().map_err(persistence_error)?;
        if !host.cost_usd().is_finite() || host.cost_usd() < 0.0 {
            return Err(persistence_error(
                "host usage counter must be finite and non-negative",
            ));
        }
        if options.resume {
            if load_workflow_spec(&options.workspace_root, &options.run_id)? != *spec {
                return Err(persistence_error(
                    "resume spec differs from confirmed script, grants, name or cost cap",
                ));
            }
            // The explicit acknowledgement is written as durable per-effect
            // evidence only after spec and host usage checks pass.
            if options.acknowledge_partial_effects {
                acknowledge_partial_effects(
                    &options.workspace_root,
                    &options.run_id,
                    "workflow resume",
                    "owner accepted that earlier tool effects may already exist",
                )?;
            }
            // Fail closed before any host call: a resume may replay tools whose
            // earlier effects already landed. The ledger is the durable evidence.
            let partial = partial_effects(&options.workspace_root, &options.run_id)?;
            if !partial.is_empty() && !options.acknowledge_partial_effects {
                return Err(WorkflowError::PartialEffects {
                    effects: partial.risk_count(),
                });
            }
            if !options.allow_incomplete_asks && !options.acknowledge_partial_effects {
                let pending = incomplete_asks(&options.workspace_root, &options.run_id)?;
                if !pending.is_empty() {
                    return Err(WorkflowError::IncompleteAsks {
                        count: pending.len(),
                    });
                }
            }
        } else {
            // Write spec atomically via a unique sibling temp file (`create_new`,
            // `sync_all`, mode `0o600` on Unix), then place without overwriting
            // under `run.lock` so a crash can never leave a truncated spec.json.
            let spec_bytes = serde_json::to_vec(spec).map_err(persistence_error)?;
            write_spec_new_atomic(&dir, &path, &spec_bytes).map_err(persistence_error)?;
            crate::effects::ToolEffectLedger::open_for_run(
                &options.workspace_root,
                &options.run_id,
            )?;
        }
        let loaded = Journal::load(&options.workspace_root, options.run_id.clone())
            .map_err(persistence_error)?;
        if !options.resume && !loaded.entries.is_empty() {
            return Err(persistence_error("run already has journal records"));
        }
        let scan = scan_journal(&loaded.entries, spec)?;
        if scan.finished == Some(RunStatus::Completed) {
            return Err(persistence_error("completed run cannot resume"));
        }
        if scan.finished == Some(RunStatus::BudgetExceeded) {
            // The confirmed cap already fired. Resume never raises the grant:
            // a budget that is exhausted needs a new confirmed run and budget.
            return Err(WorkflowError::BudgetExceeded {
                limit: spec.max_cost_usd,
                spent: scan.spent_usd,
            });
        }
        let calls = scan.calls;
        if calls.values().any(|call| {
            call.start.step.kind == StepKind::WorldRun
                && call
                    .finish
                    .as_ref()
                    .is_none_or(|finish| finish.step.status != crate::StepStatus::Ok)
        }) {
            return Err(persistence_error(
                "interrupted world.run has ambiguous side effects; refusing to execute it again",
            ));
        }
        let writer = Journal::open(&options.workspace_root, options.run_id.clone())
            .map_err(persistence_error)?;
        if !scan.spent_usd.is_finite() {
            return Err(persistence_error("invalid historical spend"));
        }
        let mut durable = Self {
            _lock: lock,
            writer,
            calls,
            spent_usd: scan.spent_usd,
            tokens: scan.tokens,
            host_cost: host.cost_usd(),
            host_tokens: host.tokens(),
        };
        durable.append(
            "engine_run_started",
            serde_json::json!({"resume": options.resume, "spec": spec, "limits": crate::Limits::default(), "version": 1}),
        )?;
        Ok(durable)
    }

    pub(crate) fn append(&mut self, kind: &str, value: Value) -> Result<(), WorkflowError> {
        self.writer
            .append_raw(kind, value)
            .map_err(persistence_error)?;
        Ok(())
    }

    pub(crate) fn replay(
        &self,
        step: &WorkflowStep,
        inputs: &Value,
    ) -> Result<Option<Value>, WorkflowError> {
        if let Some(saved) = self.calls.get(&step.index) {
            if saved.start.step != *step || saved.start.inputs != *inputs {
                return Err(persistence_error(format!(
                    "step {} inputs or identity changed",
                    step.index
                )));
            }
            return Ok(saved
                .finish
                .as_ref()
                .filter(|finish| finish.step.status == crate::StepStatus::Ok)
                .map(|finish| finish.value.clone()));
        }
        Ok(None)
    }

    pub(crate) fn start(
        &mut self,
        step: &WorkflowStep,
        inputs: Value,
        phase: Option<String>,
    ) -> Result<(), WorkflowError> {
        let start = StepStartRecord {
            step: step.clone(),
            inputs,
            phase,
        };
        self.append(
            "engine_step_started",
            serde_json::to_value(&start).map_err(persistence_error)?,
        )
    }

    /// Append one report item that reached the host. Called only after the
    /// host accepted it, so the journal never claims a report that did not
    /// happen.
    pub(crate) fn report_item(&mut self, record: &ReportItemRecord) -> Result<(), WorkflowError> {
        self.append(
            "engine_report_item",
            serde_json::to_value(record).map_err(persistence_error)?,
        )
    }

    /// Append one artifact with its full content. Called only after the host
    /// accepted it.
    pub(crate) fn artifact(&mut self, record: &ArtifactRecord) -> Result<(), WorkflowError> {
        self.append(
            "engine_artifact",
            serde_json::to_value(record).map_err(persistence_error)?,
        )
    }

    /// Fetch only a successful ask's checkpoint. Identity probes remain pure;
    /// the facade invokes the host restore exactly once during actual replay.
    pub(crate) fn agent_state(&self, index: u64) -> Option<&Value> {
        self.calls
            .get(&index)
            .and_then(|call| call.finish.as_ref())
            .filter(|finish| {
                finish.step.kind == StepKind::Ask && finish.step.status == crate::StepStatus::Ok
            })
            .and_then(|finish| finish.agent_state.as_ref())
    }

    pub(crate) fn finish(
        &mut self,
        step: &WorkflowStep,
        value: Option<Value>,
        agent_state: Option<Value>,
        phase: Option<String>,
        host: &dyn Host,
    ) -> Result<(), WorkflowError> {
        let cost = host.cost_usd();
        let tokens = host.tokens();
        if !cost.is_finite() || cost < self.host_cost || tokens < self.host_tokens {
            return Err(persistence_error(
                "host usage counters must be finite and monotonic",
            ));
        }
        let finish = StepFinishRecord {
            step: step.clone(),
            value: value.unwrap_or(Value::Null),
            cost_usd: cost - self.host_cost,
            tokens: tokens - self.host_tokens,
            agent_state,
            phase,
        };
        self.append(
            "engine_step_finished",
            serde_json::to_value(&finish).map_err(persistence_error)?,
        )?;
        // The phase delta mirrors this step's own usage delta. A replayed step
        // never reaches `finish`, so resume cannot double count it; a phase
        // with no billed step gets no record (the panel reports 0).
        if let Some(phase) = finish
            .phase
            .as_deref()
            .filter(|phase| !phase.trim().is_empty())
        {
            if finish.tokens > 0 || finish.cost_usd > 0.0 {
                self.append(
                    "engine_phase_usage",
                    serde_json::to_value(PhaseUsageRecord {
                        step_id: step.index,
                        phase: phase.to_owned(),
                        tokens: finish.tokens,
                        cost_usd: finish.cost_usd,
                    })
                    .map_err(persistence_error)?,
                )?;
            }
        }
        self.spent_usd += finish.cost_usd;
        self.tokens = self.tokens.saturating_add(finish.tokens);
        self.host_cost = cost;
        self.host_tokens = tokens;
        Ok(())
    }

    pub(crate) fn verify_replayed(&self, steps: u64) -> Result<(), WorkflowError> {
        if self
            .calls
            .last_key_value()
            .is_some_and(|(index, _)| *index > steps)
        {
            return Err(persistence_error(
                "script ended before historical steps were replayed",
            ));
        }
        Ok(())
    }
}
