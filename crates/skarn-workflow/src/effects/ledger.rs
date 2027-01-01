//! Append-only durable writer and per-run lock for tool effects.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::journal::{check_file, checked_run_dir};
use crate::{RunId, WorkflowError};

use super::validate::load_records_at;
use super::{
    effect_states, ledger_error, stable_effect_id, EffectBegin, EffectOutcome, ToolEffectPhase,
    ToolEffectRecord, ToolEffectStep, TOOL_EFFECTS_FILE, TOOL_EFFECTS_LOCK_FILE,
};

/// How long an append waits for the per-run lock before failing closed.
const LOCK_WAIT: Duration = Duration::from_secs(5);
/// Poll interval while waiting for the per-run lock.
const LOCK_POLL: Duration = Duration::from_millis(5);

/// The lock file name next to a ledger (`tool-effects.jsonl` →
/// `tool-effects.lock`).
fn lock_file_name(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .map_or_else(
            || TOOL_EFFECTS_LOCK_FILE.to_owned(),
            |stem| format!("{stem}.lock"),
        )
}

/// Append-only writer for one run's ledger. One per host; appends are
/// serialized under a mutex **and** a per-run lock file held across the read,
/// the write and the sync.
pub struct ToolEffectLedger {
    path: PathBuf,
    lock_path: PathBuf,
    run_id: String,
    file: Mutex<fs::File>,
}

impl ToolEffectLedger {
    /// Open (or create) the ledger for a run under its checked run directory.
    ///
    /// # Errors
    /// Invalid run id, untrusted path, or a corrupt existing ledger.
    pub fn open_for_run(workspace: &Path, run_id: &RunId) -> Result<Self, WorkflowError> {
        let dir = checked_run_dir(workspace, run_id, true).map_err(ledger_error)?;
        Self::open_path(dir.join(TOOL_EFFECTS_FILE), run_id.as_str().to_owned())
    }

    /// Open (or create) a ledger at an explicit path already confined to the
    /// run directory by the caller.
    ///
    /// # Errors
    /// Untrusted path, unreadable existing records, or an I/O failure.
    pub fn open_path(path: PathBuf, run_id: String) -> Result<Self, WorkflowError> {
        load_records_at(&path, &run_id)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| {
                ledger_error(format!("cannot create {}: {source}", parent.display()))
            })?;
        }
        check_file(&path).map_err(ledger_error)?;
        let existed = path.is_file();
        let file = OpenOptions::new()
            .append(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|source| ledger_error(format!("cannot open {}: {source}", path.display())))?;
        let lock_path = path.with_file_name(lock_file_name(&path));
        check_file(&lock_path).map_err(ledger_error)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|source| {
                ledger_error(format!("cannot open {}: {source}", lock_path.display()))
            })?;
        drop(lock);
        if !existed {
            sync_directory(&path);
        }
        Ok(Self {
            path,
            lock_path,
            run_id,
            file: Mutex::new(file),
        })
    }

    /// The ledger path (for diagnostics; never printed with arguments).
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Resolve and durably record the start of one tool call.
    ///
    /// On [`EffectBegin::Execute`] a `started` record is durable when this
    /// returns, so the caller may run the tool. On
    /// [`EffectBegin::AlreadyCompleted`] the same call already finished
    /// successfully; the caller must not run it again.
    ///
    /// # Errors
    /// I/O failure, a corrupt ledger, a changed argument summary for a known
    /// call id, or an earlier attempt that is still unfinished or failed
    /// without an acknowledgement. The caller must not execute the tool.
    pub fn begin_effect(
        &self,
        step: Option<&ToolEffectStep>,
        call_id: &str,
        tool: &str,
        args: Value,
    ) -> Result<EffectBegin, WorkflowError> {
        let effect_id = stable_effect_id(&self.run_id, step, call_id, tool);
        let expected = effect_id.clone();
        self.transact(move |records, outgoing| {
            let existing = effect_states(records)
                .into_iter()
                .find(|state| state.effect_id == expected);
            let Some(state) = existing else {
                outgoing.push(ToolEffectRecord {
                    seq: 0,
                    run_id: String::new(),
                    effect_id: effect_id.clone(),
                    step: step.cloned(),
                    call_id: call_id.to_owned(),
                    tool: tool.to_owned(),
                    args: Some(args.clone()),
                    phase: ToolEffectPhase::Started,
                    attempt: 1,
                    ok: None,
                    error: None,
                    acknowledged_by: None,
                    acknowledged_reason: None,
                });
                return Ok(EffectBegin::Execute {
                    effect_id,
                    attempt: 1,
                });
            };
            if state.call_id != call_id
                || state.tool != tool
                || state.step.as_ref() != step
                || state.args.as_ref() != Some(&args)
            {
                return Err(ledger_error(format!(
                    "effect {effect_id} was recorded with different call arguments; refusing to reinterpret it"
                )));
            }
            match state.outcome {
                EffectOutcome::Finished { ok: true } => {
                    if !state.replayed {
                        outgoing.push(ToolEffectRecord {
                            seq: 0,
                            run_id: String::new(),
                            effect_id: effect_id.clone(),
                            step: state.step.clone(),
                            call_id: call_id.to_owned(),
                            tool: tool.to_owned(),
                            args: None,
                            phase: ToolEffectPhase::Replayed,
                            attempt: state.attempt,
                            ok: None,
                            error: None,
                            acknowledged_by: None,
                            acknowledged_reason: None,
                        });
                    }
                    Ok(EffectBegin::AlreadyCompleted {
                        effect_id,
                        attempt: state.attempt,
                    })
                }
                EffectOutcome::Open if !state.acknowledged => Err(ledger_error(format!(
                    "effect {effect_id} attempt {} has no finished record; refusing to run it again",
                    state.attempt
                ))),
                EffectOutcome::Finished { ok: false } if !state.acknowledged => {
                    Err(ledger_error(format!(
                        "effect {effect_id} attempt {} failed; refusing to retry it without an acknowledgement",
                        state.attempt
                    )))
                }
                _ => {
                    let attempt = state.attempt.checked_add(1).ok_or_else(|| {
                        ledger_error(format!("effect {effect_id} exhausted its attempts"))
                    })?;
                    outgoing.push(ToolEffectRecord {
                        seq: 0,
                        run_id: String::new(),
                        effect_id: effect_id.clone(),
                        step: state.step.clone(),
                        call_id: call_id.to_owned(),
                        tool: tool.to_owned(),
                        args: Some(args.clone()),
                        phase: ToolEffectPhase::Started,
                        attempt,
                        ok: None,
                        error: None,
                        acknowledged_by: None,
                        acknowledged_reason: None,
                    });
                    Ok(EffectBegin::Execute { effect_id, attempt })
                }
            }
        })
    }

    /// Append and sync the matching `finished` record.
    ///
    /// # Errors
    /// I/O failure or a ledger that does not prove this exact attempt open.
    /// The tool already ran, so the caller must surface an
    /// unconfirmed-completion error and let the next preflight fail closed.
    pub fn record_finished(
        &self,
        effect_id: &str,
        attempt: u32,
        call_id: &str,
        tool: &str,
        ok: bool,
    ) -> Result<(), WorkflowError> {
        self.transact(|records, outgoing| {
            let state = effect_states(records)
                .into_iter()
                .find(|state| state.effect_id == effect_id)
                .ok_or_else(|| ledger_error(format!("effect {effect_id} has no start")))?;
            if state.attempt != attempt || state.outcome != EffectOutcome::Open {
                return Err(ledger_error(format!(
                    "effect {effect_id} attempt {attempt} is not open"
                )));
            }
            if state.call_id != call_id || state.tool != tool {
                return Err(ledger_error(format!(
                    "effect {effect_id} changed its call identity"
                )));
            }
            outgoing.push(ToolEffectRecord {
                seq: 0,
                run_id: String::new(),
                effect_id: effect_id.to_owned(),
                step: state.step.clone(),
                call_id: call_id.to_owned(),
                tool: tool.to_owned(),
                args: None,
                phase: ToolEffectPhase::Finished,
                attempt,
                ok: Some(ok),
                error: (!ok).then_some("tool reported an error".to_owned()),
                acknowledged_by: None,
                acknowledged_reason: None,
            });
            Ok(())
        })
    }

    /// Append one `acknowledged` record per still-risky attempt in `ids`.
    ///
    /// The record names the durable step/ask, the actor and the reason. It is
    /// idempotent: an already acknowledged attempt is skipped. An id the
    /// ledger does not contain is refused, because the evidence cannot be
    /// matched to a concrete effect.
    ///
    /// # Errors
    /// I/O failure, a corrupt ledger, or an unknown effect id.
    pub fn acknowledge_effects(
        &self,
        ids: &std::collections::BTreeSet<String>,
        acknowledged_by: &str,
        reason: &str,
    ) -> Result<usize, WorkflowError> {
        if acknowledged_by.trim().is_empty() {
            return Err(ledger_error("acknowledgement needs a non-empty actor"));
        }
        self.transact(|records, outgoing| {
            let states = effect_states(records);
            for id in ids {
                let state = states
                    .iter()
                    .find(|state| &state.effect_id == id)
                    .ok_or_else(|| {
                        ledger_error(format!(
                            "cannot acknowledge effect {id}: the ledger does not contain it"
                        ))
                    })?;
                if state.acknowledged {
                    continue;
                }
                outgoing.push(ToolEffectRecord {
                    seq: 0,
                    run_id: String::new(),
                    effect_id: id.clone(),
                    step: state.step.clone(),
                    call_id: state.call_id.clone(),
                    tool: state.tool.clone(),
                    args: None,
                    phase: ToolEffectPhase::Acknowledged,
                    attempt: state.attempt,
                    ok: None,
                    error: None,
                    acknowledged_by: Some(acknowledged_by.to_owned()),
                    acknowledged_reason: Some(reason.to_owned()),
                });
            }
            Ok(outgoing.len())
        })
    }

    /// Run one read/modify/append transaction under the per-run lock.
    fn transact<T>(
        &self,
        operation: impl FnOnce(
            &[ToolEffectRecord],
            &mut Vec<ToolEffectRecord>,
        ) -> Result<T, WorkflowError>,
    ) -> Result<T, WorkflowError> {
        let _lock = RunScopedLock::acquire(&self.lock_path)?;
        let existing = load_records_at(&self.path, &self.run_id)?;
        let mut outgoing = Vec::new();
        let outcome = operation(&existing, &mut outgoing)?;
        let mut next_seq = existing
            .last()
            .map_or(1, |record| record.seq.saturating_add(1));
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        for mut record in outgoing {
            record.seq = next_seq;
            record.run_id.clone_from(&self.run_id);
            let mut line = serde_json::to_vec(&record).map_err(ledger_error)?;
            line.push(b'\n');
            file.write_all(&line)
                .and_then(|()| file.sync_all())
                .map_err(|source| {
                    ledger_error(format!(
                        "cannot append to {}: {source}",
                        self.path.display()
                    ))
                })?;
            next_seq = next_seq.saturating_add(1);
        }
        Ok(outcome)
    }
}

/// The per-run append lock, released on drop.
struct RunScopedLock {
    _file: fs::File,
}

impl RunScopedLock {
    fn acquire(path: &Path) -> Result<Self, WorkflowError> {
        check_file(path).map_err(ledger_error)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(|source| ledger_error(format!("cannot open {}: {source}", path.display())))?;
        let deadline = Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(LOCK_POLL);
                }
                Err(error) => {
                    return Err(ledger_error(format!(
                        "cannot lock {}: {error}",
                        path.display()
                    )))
                }
            }
        }
    }
}

/// Make the directory entry durable. Unix only; Windows has no userspace
/// directory `fsync`, which stays an exposed window (see the module docs).
fn sync_directory(path: &Path) {
    #[cfg(unix)]
    {
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}
