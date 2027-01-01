//! The workflow run journal (ARCHITECTURE.md §18.3, ROADMAP.md Phase 8b).
//!
//! The journal is the run's memory: every step, `ask` result, `world.run`
//! outcome and world read appends a line to
//! `.skarn/workflow-runs/{run_id}/journal.jsonl` **before** the run proceeds,
//! so a crash or Stop leaves an inspectable, resumable run.
//!
//! Two layers live here:
//!
//! * [`Journal`] — the in-memory buffer 8a records into while the engine runs
//!   (the stub's shape, unchanged: `seq` + `kind` + opaque `payload`).
//! * [`JournalWriter`] — the durable append handle: [`Journal::open`] creates
//!   the run directory, seeds `.skarn/.gitignore`, continues an existing
//!   run's sequence, and writes one line per [`JournalEvent`] with a single
//!   write + flush + `sync_data`.
//!
//! [`Journal::load`] parses the file and returns a [`ResumePlan`]:
//!
//! - world reads replay byte-identically — the model is not re-run against a
//!   filesystem that may have changed underneath it;
//! - finished asks are not re-paid (`name`-keyed amend/cache is v1.x; the v1
//!   journal key is the step id);
//! - unfinished steps re-dispatch in their original order.
//!
//! A damaged tail — a torn write from the crash that produced it — is
//! reported as a [`CorruptLine`] and skipped, never a panic: surviving that
//! crash intact is the journal's whole job. A journal whose last line is
//! incomplete still resumes from everything before it.
//!
//! The run id is also the directory name, so it is validated against a
//! conservative `[A-Za-z0-9_-]` alphabet: a script-thrown crash cannot turn a
//! run id into a path escape.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::RunId;

mod paths;
mod resume;
#[cfg(test)]
mod tests;
mod writer;

pub(crate) use paths::{check_file, checked_run_dir};
pub use paths::{journal_path, run_dir, JOURNAL_DIR, JOURNAL_FILE, LEGACY_JOURNAL_DIR};
pub use resume::{CorruptLine, LoadedJournal, ResumePlan};
pub(crate) use writer::load_verified;
pub use writer::{JournalError, JournalWriter};

use paths::validate_run_id;
use resume::parse_journal;

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

/// One append-only journal record (the 8a shape, unchanged).
///
/// `kind` names the event and `payload` holds its fields. [`JournalEvent`]
/// is the typed vocabulary 8b writes; it serializes into exactly this shape,
/// so the file stays greppable and forward-additive.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct JournalEntry {
    /// 1-based, monotonic within a run.
    pub seq: u64,
    /// What happened (`run_started`, `ask_finished`, `world_read`, …).
    pub kind: String,
    /// The record payload.
    pub payload: Value,
}

/// An in-memory journal buffer for one run.
///
/// 8a records here while the script runs; the shell hands it to the report.
/// [`Journal::open`] returns the durable [`JournalWriter`] that mirrors every
/// append into one of these.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Journal {
    /// The run this journal belongs to.
    pub run_id: Option<RunId>,
    /// Appended entries, in order.
    pub entries: Vec<JournalEntry>,
}

impl Journal {
    /// An empty journal for `run_id`.
    #[must_use]
    pub fn new(run_id: RunId) -> Self {
        Self {
            run_id: Some(run_id),
            entries: Vec::new(),
        }
    }

    /// Append one entry in memory, with the next sequence number.
    pub fn push(&mut self, kind: impl Into<String>, payload: Value) {
        let seq = self.next_seq();
        self.entries.push(JournalEntry {
            seq,
            kind: kind.into(),
            payload,
        });
    }

    /// The entries recorded so far.
    #[must_use]
    pub fn entries(&self) -> &[JournalEntry] {
        &self.entries
    }

    /// Number of entries recorded.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether nothing has been recorded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The sequence number a new in-memory entry would take.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| entry.seq)
            .max()
            .map_or(1, |seq| seq.saturating_add(1))
    }

    /// Open (creating if needed) the run's JSONL journal for append.
    ///
    /// The journal is loaded first so a resumed run appends after its
    /// existing records instead of starting a second file.
    ///
    /// # Errors
    /// Invalid run id, or an IO/serialization failure while creating or
    /// reading the journal.
    pub fn open(
        workspace: impl AsRef<Path>,
        run_id: impl Into<RunId>,
    ) -> Result<JournalWriter, JournalError> {
        JournalWriter::open(workspace, run_id)
    }

    /// Load a run's journal without opening it for append.
    ///
    /// A missing journal is an empty journal (a run that never started), not
    /// an error. Damaged lines are collected in [`LoadedJournal::corrupt`]
    /// and skipped; the valid prefix remains usable for resume.
    ///
    /// # Errors
    /// Invalid run id, or the file exists but cannot be read.
    pub fn load(
        workspace: impl AsRef<Path>,
        run_id: impl Into<RunId>,
    ) -> Result<LoadedJournal, JournalError> {
        let run_id = run_id.into();
        validate_run_id(run_id.as_str())?;
        let dir = checked_run_dir(workspace.as_ref(), &run_id, false)?;
        let path = dir.join(JOURNAL_FILE);
        check_file(&path)?;
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(source) if source.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(source) => return Err(JournalError::Read { path, source }),
        };
        Ok(parse_journal(&path, &bytes))
    }
}

/// How a step ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    /// The step returned normally.
    Ok,
    /// The step failed; the script decides whether that ends the run.
    Failed,
    /// The step was not run (a gate branch, a loop cap, a replay).
    Skipped,
    /// The run stopped (Stop, crash, budget) while the step was in flight.
    Aborted,
}

/// How a whole run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    /// The script ran to completion.
    Completed,
    /// A step failed in a way the script did not catch.
    Failed,
    /// The user pressed Stop.
    Stopped,
    /// The workflow-level cost cap fired (between steps).
    BudgetExceeded,
}

/// Which read-only facade a [`ReadRequest`] targets (§18.2 `files`/`git`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadFamily {
    /// `files.glob` / `files.grep` / `files.read`.
    Files,
    /// `git.changedFiles` / `git.diff` / `git.status` / `git.log`.
    Git,
}

/// The identity of one world read, and therefore its replay key.
///
/// The facade normalizes arguments into a deterministic string list. Equality
/// and hashing are structural, which is what makes resume's "replay
/// byte-identically" a map lookup.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ReadRequest {
    /// `files` or `git`.
    pub family: ReadFamily,
    /// The operation name without the family prefix (`read`, `grep`,
    /// `diff`, `log`, …).
    pub op: String,
    /// Normalized positional arguments (paths, patterns, base refs, counts).
    pub args: Vec<String>,
}

impl ReadRequest {
    /// A `files.*` read key; `args` normalizes into owned strings.
    pub fn files<A>(op: impl Into<String>, args: A) -> Self
    where
        A: IntoIterator,
        A::Item: Into<String>,
    {
        Self::new(ReadFamily::Files, op, args)
    }

    /// A `git.*` read key.
    pub fn git<A>(op: impl Into<String>, args: A) -> Self
    where
        A: IntoIterator,
        A::Item: Into<String>,
    {
        Self::new(ReadFamily::Git, op, args)
    }

    fn new<A>(family: ReadFamily, op: impl Into<String>, args: A) -> Self
    where
        A: IntoIterator,
        A::Item: Into<String>,
    {
        Self {
            family,
            op: op.into(),
            args: args.into_iter().map(Into::into).collect(),
        }
    }
}

/// A `world.run` outcome (§17.5 spawn). The exit code is a value the script
/// branches on; `None` means the child was killed (timeout or Stop) before it
/// could exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunOutcome {
    /// `None` when the child was killed before exiting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Captured stdout, already capped by the spawn (§17.5).
    pub stdout: String,
    /// Captured stderr, already capped by the spawn (§17.5).
    pub stderr: String,
    /// The spawn's timeout fired and the child was killed.
    #[serde(default)]
    pub timed_out: bool,
    /// Wall-clock duration of the child.
    #[serde(default)]
    pub duration_ms: u64,
}

impl RunOutcome {
    /// The gate's normal success test: a real exit status of zero.
    #[must_use]
    pub fn success(&self) -> bool {
        self.exit_code == Some(0)
    }
}

/// A finished ask, as resume sees it: the validated result plus its receipt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AskOutcome {
    /// The identity that asked.
    pub agent: String,
    /// The schema-validated result (8a validates at the boundary; the
    /// journal stores the value, not the raw text).
    pub result: Value,
    /// Receipt tokens for this ask.
    pub tokens: u64,
    /// Estimated USD for this ask.
    pub cost_usd: f64,
}

/// The typed journal vocabulary. Serialized with a `"kind"` tag, then split
/// into [`JournalEntry::kind`] + [`JournalEntry::payload`] so 8a's record
/// shape and 8b's typed events share one file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JournalEvent {
    /// The confirmed run began. `script_hash` is the engine's opaque
    /// fingerprint of the approved script; resume refuses a different one.
    RunStarted {
        /// Opaque fingerprint of the confirmed script.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        script_hash: Option<String>,
        /// The §18.1 workflow-level cap in effect.
        max_cost_usd: f64,
    },
    /// A `phase()` marker — the panel's graph node.
    PhaseStarted {
        /// The script-supplied phase name.
        phase: String,
    },
    /// A step (an ask, a gate, a read, a batch) started.
    StepStarted {
        /// Stable step identity, unique within the run.
        step_id: String,
        /// The phase the step belongs to, when known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        phase: Option<String>,
        /// Human-readable label for the panel's step row.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    /// A step ended (including `Aborted` on Stop/crash).
    StepFinished {
        /// The step identity from `StepStarted`.
        step_id: String,
        /// How it ended.
        status: StepStatus,
        /// Failure/abort detail for the panel log.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// An ask was dispatched — journaled before the model is called, so a
    /// crash mid-ask leaves a visible unfinished step.
    AskStarted {
        /// The ask's step identity.
        step_id: String,
        /// The named agent.
        agent: String,
    },
    /// An ask finished: its validated result and receipt.
    AskFinished {
        /// The ask's step identity.
        step_id: String,
        /// The named agent.
        agent: String,
        /// The schema-validated result.
        result: Value,
        /// Receipt tokens.
        tokens: u64,
        /// Estimated USD.
        cost_usd: f64,
    },
    /// A `world.run` gate finished. The outcome was journaled before the
    /// script branched on it.
    WorldRun {
        /// The gate's step identity.
        step_id: String,
        /// The confirmed command literal.
        command: String,
        /// Its arguments.
        #[serde(default)]
        args: Vec<String>,
        /// Exit code and capped output.
        outcome: RunOutcome,
    },
    /// A read-only world read finished. `content` is replayed verbatim.
    WorldRead {
        /// The read's step identity.
        step_id: String,
        /// The read's replay key.
        read: ReadRequest,
        /// The read's exact text (JSON round-trips it byte-for-byte).
        content: String,
    },
    /// The run ended. Present only when the run reached a terminal state.
    RunFinished {
        /// Terminal status.
        status: RunStatus,
        /// Detail for the panel/run log.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
        /// Final workflow-level spend, authoritative over the per-ask sum
        /// when it is larger (a crashed run never writes this event).
        spent_usd: f64,
    },
}

impl JournalEvent {
    /// The record kind this event serializes as.
    #[must_use]
    pub fn kind(&self) -> &'static str {
        match self {
            Self::RunStarted { .. } => "run_started",
            Self::PhaseStarted { .. } => "phase_started",
            Self::StepStarted { .. } => "step_started",
            Self::StepFinished { .. } => "step_finished",
            Self::AskStarted { .. } => "ask_started",
            Self::AskFinished { .. } => "ask_finished",
            Self::WorldRun { .. } => "world_run",
            Self::WorldRead { .. } => "world_read",
            Self::RunFinished { .. } => "run_finished",
        }
    }
}

/// The record kinds [`JournalEvent`] knows. Unknown kinds are skipped by
/// resume rather than reported as damage — forward compatibility.
fn known_kind(kind: &str) -> bool {
    matches!(
        kind,
        "run_started"
            | "phase_started"
            | "step_started"
            | "step_finished"
            | "ask_started"
            | "ask_finished"
            | "world_run"
            | "world_read"
            | "run_finished"
    )
}

pub(super) fn event_to_entry(seq: u64, event: JournalEvent) -> Result<JournalEntry, JournalError> {
    let value = serde_json::to_value(&event)?;
    let Value::Object(mut object) = value else {
        return Err(JournalError::NotAnObject);
    };
    let kind = object
        .remove("kind")
        .and_then(|kind| kind.as_str().map(str::to_owned))
        .ok_or(JournalError::NotAnObject)?;
    Ok(JournalEntry {
        seq,
        kind,
        payload: Value::Object(object),
    })
}

/// Decode a record into a typed event.
///
/// `None` means the kind is unknown (skip: a newer writer, not damage).
/// `Some(Err(..))` means a known kind carried a malformed payload.
pub(super) fn event_from_entry(entry: &JournalEntry) -> Option<Result<JournalEvent, String>> {
    if !known_kind(&entry.kind) {
        return None;
    }
    let mut object = match &entry.payload {
        Value::Object(object) => object.clone(),
        other => return Some(Err(format!("payload is {other}, expected a JSON object"))),
    };
    object.insert("kind".to_owned(), Value::String(entry.kind.clone()));
    Some(serde_json::from_value(Value::Object(object)).map_err(|error| error.to_string()))
}

// ---------------------------------------------------------------------------
