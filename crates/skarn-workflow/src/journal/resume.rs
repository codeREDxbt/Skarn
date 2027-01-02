//! Journal parsing, corruption reporting, and resume plan folding.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::{
    event_from_entry, AskOutcome, JournalEntry, JournalEvent, ReadRequest, RunOutcome, RunStatus,
};

/// How much of a damaged line the report keeps.
const CORRUPT_PREVIEW_CHARS: usize = 160;

// ---------------------------------------------------------------------------
// Reading and resume
// ---------------------------------------------------------------------------

/// A line (or payload) that did not parse. Reported, never fatal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorruptLine {
    /// 1-based line number in the file.
    pub line: usize,
    /// The first [`CORRUPT_PREVIEW_CHARS`] chars of the line (lossy).
    pub text: String,
    /// The parser's complaint.
    pub detail: String,
}

/// A parsed journal: every record plus the damaged lines, if any.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedJournal {
    /// The file that was read (whether or not it existed).
    pub path: PathBuf,
    /// Readable JSONL records in file order (malformed known-kind payloads are
    /// kept for sequence continuity and also listed in `corrupt`, while
    /// [`ResumePlan`] skips them and `load_verified` rejects them).
    pub entries: Vec<JournalEntry>,
    /// Damaged lines and malformed known-kind payloads, in file order.
    pub corrupt: Vec<CorruptLine>,
}

impl LoadedJournal {
    /// No records (an empty or entirely damaged journal).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// At least one line failed to parse; resume may be incomplete.
    #[must_use]
    pub fn is_damaged(&self) -> bool {
        !self.corrupt.is_empty()
    }

    /// The next sequence number: one past the highest valid record.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.entries
            .iter()
            .map(|entry| entry.seq)
            .max()
            .map_or(1, |seq| seq.saturating_add(1))
    }

    /// Fold the records into what a resume needs (see [`ResumePlan`]).
    #[must_use]
    pub fn resume_plan(&self) -> ResumePlan {
        ResumePlan::new(&self.entries)
    }
}

pub(super) fn parse_journal(path: &Path, bytes: &[u8]) -> LoadedJournal {
    let mut loaded = LoadedJournal {
        path: path.to_path_buf(),
        entries: Vec::new(),
        corrupt: Vec::new(),
    };
    for (index, raw) in bytes.split(|byte| *byte == b'\n').enumerate() {
        let line_number = index + 1;
        let line = raw.strip_suffix(b"\r").unwrap_or(raw);
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        match serde_json::from_slice::<JournalEntry>(line) {
            Ok(entry) => {
                // A known kind with a malformed payload is damage too: keep it
                // in `corrupt` (so `load_verified` fails closed and `ResumePlan`
                // skips it) while retaining the envelope in `entries` so
                // `next_seq` never reuses the sequence number.
                if let Some(Err(detail)) = event_from_entry(&entry) {
                    loaded.corrupt.push(CorruptLine {
                        line: line_number,
                        text: preview(line),
                        detail,
                    });
                }
                loaded.entries.push(entry);
            }
            Err(error) => loaded.corrupt.push(CorruptLine {
                line: line_number,
                text: preview(line),
                detail: error.to_string(),
            }),
        }
    }
    loaded
}

fn preview(line: &[u8]) -> String {
    String::from_utf8_lossy(line)
        .chars()
        .take(CORRUPT_PREVIEW_CHARS)
        .collect()
}

/// What a relaunch needs to continue a run (ARCHITECTURE.md §18.3).
///
/// Built by [`LoadedJournal::resume_plan`]; the engine consults it at each
/// facade call:
///
/// - [`ResumePlan::finished_ask`] → return the journaled result, do not pay
///   for the ask again;
/// - [`ResumePlan::world_read`] → return the journaled bytes, do not touch
///   the filesystem again;
/// - [`ResumePlan::world_run`] → return the journaled gate outcome (a gate
///   that already ran is not re-run: it may have had side effects);
/// - [`ResumePlan::unfinished_steps`] → dispatch, in order.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ResumePlan {
    started: bool,
    finished: Option<RunStatus>,
    phases: Vec<String>,
    step_order: Vec<String>,
    finished_steps: HashSet<String>,
    unfinished: Vec<String>,
    finished_asks: HashMap<String, AskOutcome>,
    world_runs: HashMap<String, RunOutcome>,
    world_reads: HashMap<ReadRequest, String>,
    spent_usd: f64,
    tokens: u64,
}

impl ResumePlan {
    /// Fold a journal's records into a plan.
    #[must_use]
    pub fn new(entries: &[JournalEntry]) -> Self {
        let mut plan = Self::default();
        // Unified first-seen order: an ask is a step the panel and resume
        // order by, so both event kinds feed one dispatch sequence.
        let mut start_order: Vec<String> = Vec::new();
        let mut ask_ids: HashSet<String> = HashSet::new();

        for entry in entries {
            let Some(event) = event_from_entry(entry).and_then(Result::ok) else {
                continue;
            };
            match &event {
                JournalEvent::RunStarted { .. } => plan.started = true,
                JournalEvent::PhaseStarted { phase } => {
                    if !plan.phases.contains(phase) {
                        plan.phases.push(phase.clone());
                    }
                }
                JournalEvent::StepStarted { step_id, .. } => {
                    if !plan.step_order.contains(step_id) {
                        plan.step_order.push(step_id.clone());
                    }
                    if !start_order.contains(step_id) {
                        start_order.push(step_id.clone());
                    }
                }
                JournalEvent::StepFinished { step_id, .. } => {
                    plan.finished_steps.insert(step_id.clone());
                }
                JournalEvent::AskStarted { step_id, .. } => {
                    ask_ids.insert(step_id.clone());
                    if !start_order.contains(step_id) {
                        start_order.push(step_id.clone());
                    }
                }
                JournalEvent::AskFinished {
                    step_id,
                    agent,
                    result,
                    tokens,
                    cost_usd,
                } => {
                    // A retried ask is paid twice; the plan keeps the spend
                    // truthfully and the latest result for replay.
                    plan.tokens = plan.tokens.saturating_add(*tokens);
                    if cost_usd.is_finite() && *cost_usd >= 0.0 {
                        let next = plan.spent_usd + *cost_usd;
                        if next.is_finite() {
                            plan.spent_usd = next;
                        }
                    }
                    plan.finished_asks.insert(
                        step_id.clone(),
                        AskOutcome {
                            agent: agent.clone(),
                            result: result.clone(),
                            tokens: *tokens,
                            cost_usd: *cost_usd,
                        },
                    );
                }
                JournalEvent::WorldRun {
                    step_id, outcome, ..
                } => {
                    plan.world_runs.insert(step_id.clone(), outcome.clone());
                }
                JournalEvent::WorldRead { read, content, .. } => {
                    // First record wins: a healthy run journals a read once
                    // per key; keeping the first makes replay deterministic
                    // even after a pathological double-append.
                    plan.world_reads
                        .entry(read.clone())
                        .or_insert_with(|| content.clone());
                }
                JournalEvent::RunFinished {
                    status, spent_usd, ..
                } => {
                    plan.finished = Some(*status);
                    // The run summary is authoritative when it is larger (it
                    // accounts for charges no ask recorded), never a double
                    // count.
                    plan.spent_usd = plan.spent_usd.max(*spent_usd);
                }
            }
        }

        // Unfinished steps, in the order they first started, where
        // "finished" means either a `StepFinished` or a journaled ask result.
        // An ask that crashed mid-flight is unfinished even though no
        // `StepFinished` ever arrived for it.
        for step_id in &start_order {
            let ask_finished =
                ask_ids.contains(step_id) && plan.finished_asks.contains_key(step_id);
            if !plan.finished_steps.contains(step_id) && !ask_finished {
                plan.unfinished.push(step_id.clone());
            }
        }

        plan
    }

    /// The run reached a terminal state; there is nothing to resume.
    #[must_use]
    pub fn is_run_finished(&self) -> bool {
        self.finished.is_some()
    }

    /// The journaled terminal status, if the run ended.
    #[must_use]
    pub fn run_status(&self) -> Option<RunStatus> {
        self.finished
    }

    /// Whether the journal shows the run started at all.
    #[must_use]
    pub fn has_started(&self) -> bool {
        self.started
    }

    /// Phase names in the order the script declared them.
    #[must_use]
    pub fn phases(&self) -> &[String] {
        &self.phases
    }

    /// Every step that started, in order.
    #[must_use]
    pub fn steps_started(&self) -> &[String] {
        &self.step_order
    }

    /// Whether a step recorded a `StepFinished`.
    #[must_use]
    pub fn is_step_finished(&self, step_id: &str) -> bool {
        self.finished_steps.contains(step_id)
    }

    /// The steps to re-dispatch, in their original order.
    #[must_use]
    pub fn unfinished_steps(&self) -> &[String] {
        &self.unfinished
    }

    /// A finished ask's journaled result — resume returns this instead of
    /// paying for the ask again.
    #[must_use]
    pub fn finished_ask(&self, step_id: &str) -> Option<&AskOutcome> {
        self.finished_asks.get(step_id)
    }

    /// A gate's journaled outcome — resume does not re-run side effects.
    #[must_use]
    pub fn world_run(&self, step_id: &str) -> Option<&RunOutcome> {
        self.world_runs.get(step_id)
    }

    /// A world read's journaled bytes — resume replays them verbatim.
    #[must_use]
    pub fn world_read(&self, request: &ReadRequest) -> Option<&str> {
        self.world_reads.get(request).map(String::as_str)
    }

    /// How many reads replay from the journal.
    #[must_use]
    pub fn world_read_count(&self) -> usize {
        self.world_reads.len()
    }

    /// Spend recorded by finished asks, plus the run summary when larger.
    /// Seeds [`crate::budget::Budget::with_spent`] on resume.
    #[must_use]
    pub fn spent_usd(&self) -> f64 {
        self.spent_usd
    }

    /// Receipt tokens recorded by finished asks.
    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.tokens
    }
}
