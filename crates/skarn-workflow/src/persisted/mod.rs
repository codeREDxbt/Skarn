//! Durable execution and deterministic, index-keyed replay.
//!
//! Completed calls replay without host IO. An interrupted `world.run` is
//! ambiguous and cannot resume: its effects may already have happened.
//! A per-run tool-effect ledger (`.skarn/workflow-runs/{run_id}/tool-effects.jsonl`)
//! records `started`/`finished` pairs around side-effecting ask tools. A
//! `started` attempt without `finished`, a failed attempt, or an effect owned by
//! an unfinished ask makes the run non-resumable until
//! [`RunOptions::acknowledge_partial_effects`] accepts that effects may already
//! exist. That option first appends durable `acknowledged` evidence per effect
//! (step/ask, actor, reason) through [`acknowledge_partial_effects`], then the
//! preflight reads it back. A corrupt ledger is a typed error, never empty
//! evidence. [`partial_effects`] is the shell's preflight.
//!
//! Effect ids are stable (run, step/ask, model call id, tool). When a resumed
//! ask re-issues a call id the ledger proves completed, the host replays it
//! (one `replayed` record, no second execution) instead of running the tool
//! again. A retry of an unfinished or failed attempt needs that attempt's
//! acknowledgement. This narrows the duplicate-effect window; it is not
//! exactly-once across a process crash, OS crash or power loss (see
//! [`crate::effects`]).
//! Unfinished asks are dispatched again through the host with fresh approval
//! slots. When any ask would be dispatched again and neither
//! [`RunOptions::allow_incomplete_asks`] nor the partial-effect acknowledgement
//! is set, the run is refused before the host is called or the journal is
//! appended to. [`incomplete_asks`] is the shell's preflight for that flag.
//! Recorded usage includes failed turns. A process crash before the host returns
//! its receipt cannot recover that unreported charge from this journal.
//!
//! Path checks reject existing symlinks/reparse points. As with ordinary
//! workspace IO, callers must exclude concurrent hostile filesystem mutation;
//! portable safe Rust path APIs cannot eliminate check/open races.
//!
//! Record vocabulary (all additive; older journals stay readable):
//! `engine_run_started`, `engine_step_started` (with the phase in effect),
//! `engine_step_finished` (with the phase in effect at completion),
//! `engine_report_item` (one per `report` that reached the host, carrying its
//! run-wide ordinal), `engine_artifact` (full markdown/file content),
//! `engine_phase_usage` (one additive usage delta per billed step, tagged with
//! the phase in effect; summing the deltas per phase is the phase total),
//! `engine_run_finished`, and `phase_started`.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::effects::ToolEffectLedger;
use crate::journal::{check_file, checked_run_dir, load_verified};
use crate::{EventSink, Host, RunId, StepKind, WorkflowError, WorkflowOutcome, WorkflowSpec};

mod durable;
mod scan;

pub(crate) use durable::Durable;
pub use scan::{
    ArtifactRecord, PhaseUsageRecord, ReportItemRecord, StepFinishRecord, StepStartRecord,
};

use scan::scan_journal;

pub(super) const SPEC_FILE: &str = "spec.json";

/// Workspace and identity for a durable run. Resume requires the exact confirmed spec.
pub struct RunOptions {
    /// Trusted workspace root; persistence stays below its canonical path.
    pub workspace_root: PathBuf,
    /// Stable identity, reused unchanged for resume.
    pub run_id: RunId,
    /// Replay an existing run rather than creating a new confirmed run.
    pub resume: bool,
    /// Accept that resume may dispatch an `ask` again whose tools already ran.
    ///
    /// Only consulted when `resume` is true and the journal shows an ask
    /// without a successful result. The default (`false`) refuses such a
    /// resume with [`WorkflowError::IncompleteAsks`] before any host call or
    /// journal append, because a re-dispatched ask is not exactly-once.
    pub allow_incomplete_asks: bool,
    /// Accept that resume may replay tool effects the ledger proves may already
    /// have applied: an unfinished or failed attempt, or a side effect owned by
    /// an ask the resume would dispatch again.
    ///
    /// Only consulted when `resume` is true. Default (`false`) refuses with
    /// [`WorkflowError::PartialEffects`] before any host call or journal
    /// append. Set this only from a separate, explicit user action that names
    /// the existing-effect risk; it also accepts the unfinished-ask
    /// re-dispatch, because that ask is the owner of those effects. When set,
    /// durable `acknowledged` records are appended first, so the acceptance is
    /// auditable and permits one retry of each accepted attempt.
    pub acknowledge_partial_effects: bool,
}

/// One ask step a resume would dispatch again.
///
/// A completed (`Ok`) ask is never reported. A failed or interrupted ask is,
/// because resume retries it and its earlier tools may have had effects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IncompleteAsk {
    /// The durable step identity (`WorkflowStep::index`, as text).
    pub step_id: String,
    /// The named agent that would be asked again.
    pub agent: String,
    /// The step's human-readable label, when it has one.
    pub label: Option<String>,
}

pub(crate) fn persistence_error(error: impl std::fmt::Display) -> WorkflowError {
    WorkflowError::Host(format!("workflow persistence: {error}"))
}

/// Load the exact confirmed spec from a contained run directory.
///
/// # Errors
/// Rejects invalid ids, untrusted paths, missing files, and malformed specs.
pub fn load_workflow_spec(root: &Path, run_id: &RunId) -> Result<WorkflowSpec, WorkflowError> {
    let dir = checked_run_dir(root, run_id, false).map_err(persistence_error)?;
    let path = dir.join(SPEC_FILE);
    check_file(&path).map_err(persistence_error)?;
    check_file(&dir.join(crate::journal::JOURNAL_FILE)).map_err(persistence_error)?;
    check_file(&dir.join("run.lock")).map_err(persistence_error)?;
    let bytes = fs::read(path).map_err(persistence_error)?;
    serde_json::from_slice(&bytes).map_err(persistence_error)
}

/// The asks a resume of this run would dispatch again, in original step order.
///
/// This is the shell's fail-closed preflight: call it before offering a resume,
/// so the user can be told exactly which asks may re-run tools that already had
/// effects. It loads the confirmed spec and the journal through the same
/// validation a resume uses (a strict load that only tolerates a torn tail,
/// plus the engine's identity and sequence checks), so a damaged interior
/// record, a changed confirmation, or any state it cannot prove is a typed
/// error — never an empty success.
///
/// A torn final line (the crash that interrupted the run) is recovered the way
/// the engine recovers it. Asks whose journaled result is `Ok` are not
/// returned; interrupted and failed asks are, because resume retries them.
///
/// # Errors
/// Invalid run id, untrusted path, unreadable or damaged journal, missing or
/// malformed spec, or a journal whose identity does not match that spec.
pub fn incomplete_asks(root: &Path, run_id: &RunId) -> Result<Vec<IncompleteAsk>, WorkflowError> {
    let spec = load_workflow_spec(root, run_id)?;
    let verified = load_verified(root, run_id).map_err(persistence_error)?;
    let scan = scan_journal(&verified.loaded.entries, &spec)?;
    scan.unfinished_asks()
}

/// Durable evidence that a resume may replay already-applied tool effects.
///
/// Non-empty when the run's tool-effect ledger proves at least one of:
///
/// * a `started` attempt has no matching `finished` record (the crash window
///   between the effect landing and its completion append);
/// * an attempt finished with a tool error (a partial effect is possible);
/// * a side effect is owned by an ask the resume would dispatch again (that
///   ask's tools may run a second time);
/// * a side effect cannot be attributed to any known step (fail closed, never
///   guess it is safe).
///
/// Attempts the owner already acknowledged in durable ledger evidence are
/// counted in `acknowledged_effects` and do not block. A successful effect
/// owned by a completed ask is not reported; a failed attempt is, because it
/// may have applied part of its effect. A read-only unfinished ask produces no
/// ledger records at all.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PartialEffects {
    /// `started` attempts with no matching `finished`.
    pub unfinished_effects: usize,
    /// Attempts that finished with a tool error.
    pub failed_effects: usize,
    /// Side effects owned by an ask the resume would dispatch again.
    pub unfinished_ask_effects: usize,
    /// Side effects whose step identity is unknown to the journal.
    pub unattributed_effects: usize,
    /// Risks the owner already accepted in durable ledger evidence.
    pub acknowledged_effects: usize,
}

impl PartialEffects {
    /// No unacknowledged durable partial-effect evidence.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.unfinished_effects == 0
            && self.failed_effects == 0
            && self.unfinished_ask_effects == 0
            && self.unattributed_effects == 0
    }

    /// Distinct side effects that make a silent resume unsafe.
    #[must_use]
    pub fn risk_count(&self) -> usize {
        self.unfinished_effects
            + self.failed_effects
            + self.unfinished_ask_effects
            + self.unattributed_effects
    }
}

/// Ledger effect ids grouped by why a resume would be unsafe.
#[derive(Debug, Default)]
pub(super) struct EffectEvidence {
    pub(super) unfinished: BTreeSet<String>,
    pub(super) failed: BTreeSet<String>,
    pub(super) unfinished_ask: BTreeSet<String>,
    pub(super) unattributed: BTreeSet<String>,
    pub(super) acknowledged: BTreeSet<String>,
}

impl EffectEvidence {
    /// Every effect id whose risk still needs an acknowledgement.
    fn risky_ids(&self) -> BTreeSet<String> {
        self.unfinished
            .iter()
            .chain(self.failed.iter())
            .chain(self.unfinished_ask.iter())
            .chain(self.unattributed.iter())
            .cloned()
            .collect()
    }
}

/// Append durable `acknowledged` evidence for every risky attempt of this run.
///
/// Called only from an explicit owner action: the `acknowledge_partial_effects`
/// resume option. One record per effect names its durable step/ask, the actor
/// and the reason, so a later reader can audit who accepted which risk. The
/// call is idempotent; already acknowledged attempts are skipped. It writes no
/// record when nothing is risky.
///
/// # Errors
/// Invalid run id, untrusted path, missing or malformed spec, damaged journal,
/// a corrupt/foreign ledger, or an append failure. In every error case no
/// host call happens and the run does not start.
pub fn acknowledge_partial_effects(
    root: &Path,
    run_id: &RunId,
    acknowledged_by: &str,
    reason: &str,
) -> Result<usize, WorkflowError> {
    let spec = load_workflow_spec(root, run_id)?;
    let verified = load_verified(root, run_id).map_err(persistence_error)?;
    let scan = scan_journal(&verified.loaded.entries, &spec)?;
    let records = crate::effects::load_tool_effects(root, run_id)?;
    let ids = scan.effect_evidence(&records).risky_ids();
    if ids.is_empty() {
        return Ok(0);
    }
    ToolEffectLedger::open_for_run(root, run_id)?.acknowledge_effects(&ids, acknowledged_by, reason)
}

/// Read the run's tool-effect ledger against its journal: the shell's
/// partial-effect preflight.
///
/// A missing ledger is empty evidence. A corrupt ledger is a typed
/// [`WorkflowError::ToolEffectLedger`] error, never an empty success. It also
/// runs the same strict spec/journal validation as a resume, so it cannot
/// answer for a run the engine would refuse.
///
/// # Errors
/// Invalid run id, untrusted path, missing or malformed spec, damaged journal,
/// or a corrupt/foreign ledger.
pub fn partial_effects(root: &Path, run_id: &RunId) -> Result<PartialEffects, WorkflowError> {
    let spec = load_workflow_spec(root, run_id)?;
    let verified = load_verified(root, run_id).map_err(persistence_error)?;
    let scan = scan_journal(&verified.loaded.entries, &spec)?;
    let run_dir =
        crate::journal::checked_run_dir(root, run_id, false).map_err(persistence_error)?;
    if !run_dir.join(crate::effects::TOOL_EFFECTS_FILE).is_file()
        && scan
            .calls
            .values()
            .any(|call| call.start.step.kind == StepKind::Ask)
    {
        return Err(WorkflowError::ToolEffectLedger {
            message: "tool effect ledger is missing for a run with agent asks".into(),
        });
    }
    let records = crate::effects::load_tool_effects(root, run_id)?;
    Ok(scan.partial_effects(&records))
}

/// Execute a confirmed workflow with durable, deterministic replay. Blocking.
///
/// Completed runs cannot be resumed. A run whose confirmed cost cap already
/// fired ([`RunStatus::BudgetExceeded`]) cannot resume either: the grant is
/// spent, resume never raises it silently, and the refusal happens before any
/// host call or journal append. Continuing needs a new confirmed run and
/// budget. Failed or stopped runs can resume, except when an interrupted
/// command has an ambiguous side effect. The tool-effect ledger is consulted
/// first: an unfinished or failed attempt, or an effect owned by an unfinished
/// ask, is refused with [`WorkflowError::PartialEffects`] unless
/// [`RunOptions::acknowledge_partial_effects`] is true (which appends durable
/// per-effect acknowledgement evidence first). A corrupt ledger is
/// [`WorkflowError::ToolEffectLedger`]. Unfinished asks are new host dispatches
/// and require fresh approval slots; their tools may already have partially
/// applied effects before interruption. A resume that would dispatch one again
/// is refused with [`WorkflowError::IncompleteAsks`] unless
/// [`RunOptions::allow_incomplete_asks`] (or the partial-effect
/// acknowledgement) is true. Every refusal happens before any host call or
/// journal append.
///
/// # Errors
/// Returns workflow errors or persistence errors before any unjournaled effect.
pub fn run_workflow_persisted(
    spec: &WorkflowSpec,
    host: Arc<dyn Host>,
    sink: EventSink,
    options: RunOptions,
) -> Result<WorkflowOutcome, WorkflowError> {
    crate::sandbox::validate_spec(spec)?;
    let durable = Durable::open(spec, &options, host.as_ref())?;
    crate::sandbox::run_durable(spec, host, sink, options.run_id, durable)
}
