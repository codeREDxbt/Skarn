//! Per-run tool-effect ledger: durable evidence for a fail-closed resume (P2).
//!
//! A workflow ask may run side-effecting tools (`write_file`, `edit_file`,
//! `delete_file`, `bash`). The engine's journal only proves that an ask
//! *started*; it cannot prove whether the tool's effect landed before a crash.
//! This ledger closes that gap for the resume preflight:
//!
//! * before a side-effecting tool executes, the host appends a `started`
//!   record and makes it durable;
//! * after the tool returns (success, error or cancellation), it appends a
//!   matching `finished` record with the same `effect_id` and `attempt`.
//!
//! A crash therefore leaves `started` without `finished`. That is durable
//! evidence of a partial effect, so [`crate::run_workflow_persisted`] refuses
//! to resume without an explicit acknowledgement. A corrupt ledger is a typed
//! error, never treated as empty.
//!
//! # Stable identity and replay
//!
//! `effect_id` is derived from the durable run id, the owning step/ask, the
//! model's `call_id` and the tool name. Re-dispatching the same tool call
//! therefore produces the same id. When the ledger proves that call already
//! finished successfully, the host does **not** run it again: it appends a
//! `replayed` record and returns a synthetic success to the agent. When the
//! earlier attempt is unfinished or failed, the host refuses to run it again
//! until an `acknowledged` record for that attempt exists. Re-using one
//! `call_id` with different arguments is refused, never reinterpreted.
//!
//! # Acknowledgements
//!
//! [`crate::persisted::acknowledge_partial_effects`] appends one
//! `acknowledged` record per risky attempt, naming the durable step/ask, the
//! actor and the reason. That record is the audit evidence for the owner's
//! decision and is what permits one retry of that attempt.
//!
//! # Durability and remaining windows
//!
//! Every record is one `write_all` followed by `sync_all`, so it is durable
//! when the call returns. Appends are serialized by a per-run lock file
//! (`tool-effects.lock`) held across the read, the append and the sync, so two
//! hosts cannot interleave sequence numbers. On Unix the run directory is
//! `fsync`ed after the ledger file is created.
//!
//! This is **not** exactly-once across an OS or power loss:
//!
//! * A process crash after the tool's effect lands but before the `finished`
//!   append leaves an unmatched `started`; resume fails closed.
//! * A process crash after `finished` is durable but before the engine records
//!   the ask's result leaves a completed effect whose ask resumes; the same
//!   `call_id` replays without re-running, but a new model turn can issue a
//!   new `call_id` and a new effect.
//! * A power loss can lose a completed append despite `sync_all` (drive caches
//!   without flush-on-commit, and Windows directory metadata which this code
//!   cannot `fsync`), and can leave a torn final line; a torn line fails
//!   closed as corruption.
//! * A side effect that lands *outside* the ledger's knowledge (a process
//!   spawned by `bash` and still running, a command that ignored cancellation)
//!   cannot be fenced by a userspace append. Stopping such work is the
//!   process-tree/Job Object concern, not this ledger's.
//!
//! # Format
//!
//! `.skarn/workflow-runs/{run_id}/tool-effects.jsonl`, one JSON object per
//! line, contiguous `seq` starting at 1. Records of one attempt share
//! `effect_id` and `attempt`; `call_id` is the model's tool-call id. `step`
//! names the durable step/ask when the host knows it. `args` is a redacted
//! summary: paths and byte counts only, never file bodies, command text, or
//! secrets. `attempt` defaults to 1 so ledgers written before retries existed
//! stay readable.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{RunId, WorkflowError};

mod ledger;
#[cfg(test)]
mod tests;
mod validate;

pub use ledger::ToolEffectLedger;
pub use validate::load_tool_effects;

/// The ledger file inside one run directory.
pub const TOOL_EFFECTS_FILE: &str = "tool-effects.jsonl";
/// The per-run append lock. One holder appends at a time.
pub const TOOL_EFFECTS_LOCK_FILE: &str = "tool-effects.lock";

/// Longest path kept in a redacted argument summary.
const MAX_SUMMARY_PATH_CHARS: usize = 256;

/// The durable step/ask identity that owned a tool call, when known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEffectStep {
    /// `WorkflowStep::index`, as text (matches `IncompleteAsk::step_id`).
    pub step_id: String,
    /// The named workflow agent, when the step is an ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
}

/// One durable fact about a tool effect.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolEffectPhase {
    /// Appended before the tool executes.
    Started,
    /// Appended after the tool returned (or was cancelled).
    Finished,
    /// The owner accepted this attempt's risk; permits one retry.
    Acknowledged,
    /// A completed attempt was not run again; the host returned evidence.
    Replayed,
}

/// One line of the per-run tool-effect ledger.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolEffectRecord {
    /// Contiguous 1-based position in this run's ledger.
    pub seq: u64,
    /// Run identity; a record from another run is corruption, not evidence.
    pub run_id: String,
    /// Stable identity shared by every record of one tool call.
    pub effect_id: String,
    /// Durable step/ask identity, when the host knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<ToolEffectStep>,
    /// The model's tool-call id.
    pub call_id: String,
    /// Tool name (`write_file`, `edit_file`, `delete_file`, `bash`).
    pub tool: String,
    /// Redacted argument summary: paths and byte counts only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<Value>,
    /// Which durable fact this line records.
    pub phase: ToolEffectPhase,
    /// 1-based attempt of this effect; a retry needs an acknowledgement.
    #[serde(default = "first_attempt")]
    pub attempt: u32,
    /// Present only on `finished`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    /// Present only on a failed `finished`; a fixed category, no tool output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Present only on `acknowledged`: who accepted the risk.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_by: Option<String>,
    /// Present only on `acknowledged`: why the risk was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acknowledged_reason: Option<String>,
}

const fn first_attempt() -> u32 {
    1
}

/// How [`ToolEffectLedger::begin_effect`] resolved one tool call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectBegin {
    /// No durable completion: the caller may run the tool. `started` is durable.
    Execute {
        /// Stable identity of this effect.
        effect_id: String,
        /// The attempt that was just recorded.
        attempt: u32,
    },
    /// A durable completed attempt exists: never run the tool again.
    AlreadyCompleted {
        /// Stable identity of this effect.
        effect_id: String,
        /// The completed attempt.
        attempt: u32,
    },
}

impl EffectBegin {
    /// The stable effect id either way.
    #[must_use]
    pub fn effect_id(&self) -> &str {
        match self {
            Self::Execute { effect_id, .. } | Self::AlreadyCompleted { effect_id, .. } => effect_id,
        }
    }

    /// The attempt the ledger recorded or proved completed.
    #[must_use]
    pub fn attempt(&self) -> u32 {
        match self {
            Self::Execute { attempt, .. } | Self::AlreadyCompleted { attempt, .. } => *attempt,
        }
    }

    /// Whether the tool must be executed now.
    #[must_use]
    pub fn must_execute(&self) -> bool {
        matches!(self, Self::Execute { .. })
    }
}

/// Latest durable outcome of one effect id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectOutcome {
    /// A `started` attempt has no `finished` record.
    Open,
    /// The latest attempt recorded an outcome.
    Finished {
        /// Whether the tool reported success.
        ok: bool,
    },
}

/// The latest attempt of one effect, folded from its ledger records.
#[derive(Debug, Clone, PartialEq)]
pub struct EffectState {
    /// Stable identity.
    pub effect_id: String,
    /// Latest attempt number.
    pub attempt: u32,
    /// Durable step/ask identity, when the ledger knows it.
    pub step: Option<ToolEffectStep>,
    /// The model's tool-call id.
    pub call_id: String,
    /// Tool name.
    pub tool: String,
    /// Redacted argument summary.
    pub args: Option<Value>,
    /// Latest attempt state.
    pub outcome: EffectOutcome,
    /// An acknowledgement exists for the latest attempt.
    pub acknowledged: bool,
    /// A `replayed` record exists for the latest attempt.
    pub replayed: bool,
}

/// Fold validated records into the latest attempt of every effect id.
///
/// The result is ordered by `effect_id`, so two callers compute the same
/// classification from the same ledger.
#[must_use]
pub fn effect_states(records: &[ToolEffectRecord]) -> Vec<EffectState> {
    let mut states: BTreeMap<&str, EffectState> = BTreeMap::new();
    for record in records {
        match record.phase {
            ToolEffectPhase::Started => {
                states.insert(
                    record.effect_id.as_str(),
                    EffectState {
                        effect_id: record.effect_id.clone(),
                        attempt: record.attempt,
                        step: record.step.clone(),
                        call_id: record.call_id.clone(),
                        tool: record.tool.clone(),
                        args: record.args.clone(),
                        outcome: EffectOutcome::Open,
                        acknowledged: false,
                        replayed: false,
                    },
                );
            }
            ToolEffectPhase::Finished => {
                if let Some(state) = states.get_mut(record.effect_id.as_str()) {
                    state.outcome = EffectOutcome::Finished {
                        ok: record.ok == Some(true),
                    };
                }
            }
            ToolEffectPhase::Acknowledged => {
                if let Some(state) = states.get_mut(record.effect_id.as_str()) {
                    state.acknowledged = true;
                }
            }
            ToolEffectPhase::Replayed => {
                if let Some(state) = states.get_mut(record.effect_id.as_str()) {
                    state.replayed = true;
                }
            }
        }
    }
    states.into_values().collect()
}

/// The path of one run's tool-effect ledger.
#[must_use]
pub fn tool_effects_path(workspace: &Path, run_id: &RunId) -> PathBuf {
    crate::journal::run_dir(workspace, run_id).join(TOOL_EFFECTS_FILE)
}

/// The stable effect id for one tool call.
///
/// Derived only from durable identities (run, owning step/ask, the model's
/// call id, tool name). Argument contents never enter the id, so no content
/// fingerprint is persisted; a re-used id with different arguments is refused
/// by [`ToolEffectLedger::begin_effect`] instead.
#[must_use]
pub fn stable_effect_id(
    run_id: &str,
    step: Option<&ToolEffectStep>,
    call_id: &str,
    tool: &str,
) -> String {
    let empty = "";
    let parts = [
        run_id,
        step.map_or(empty, |step| step.step_id.as_str()),
        step.and_then(|step| step.agent.as_deref()).unwrap_or(empty),
        call_id,
        tool,
    ];
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_be_bytes());
        hasher.update(part.as_bytes());
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(2 + 32);
    hex.push_str("fx-");
    for byte in &digest[..16] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

pub(super) fn ledger_error(message: impl std::fmt::Display) -> WorkflowError {
    WorkflowError::ToolEffectLedger {
        message: message.to_string(),
    }
}

/// A redacted argument summary for one side-effecting tool call.
///
/// Paths and sizes only: never file bodies, commands, keys or hashes of
/// content. Unknown tools report a size only.
#[must_use]
pub fn redacted_tool_arguments(tool: &str, arguments: &Value) -> Value {
    let text = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map(truncate_summary)
    };
    let bytes = |key: &str| {
        arguments
            .get(key)
            .and_then(Value::as_str)
            .map_or(0, str::len)
    };
    match tool {
        "write_file" => serde_json::json!({
            "path": text("path"),
            "content_bytes": bytes("content"),
        }),
        "edit_file" => serde_json::json!({
            "path": text("path"),
            "old_text_bytes": bytes("old_text"),
            "new_text_bytes": bytes("new_text"),
            "replace_all": arguments.get("replace_all").and_then(Value::as_bool),
        }),
        "delete_file" => serde_json::json!({
            "path": text("path"),
        }),
        // Commands can carry secrets in an argument or redirect. Record shape,
        // not text.
        "bash" => serde_json::json!({
            "command_bytes": bytes("command"),
            "command_lines": arguments
                .get("command")
                .and_then(Value::as_str)
                .map_or(0, |command| command.lines().count()),
        }),
        _ => serde_json::json!({
            "argument_bytes": serde_json::to_string(arguments).map_or(0, |text| text.len()),
        }),
    }
}

fn truncate_summary(path: &str) -> String {
    if path.chars().count() <= MAX_SUMMARY_PATH_CHARS {
        return path.to_owned();
    }
    let mut short: String = path.chars().take(MAX_SUMMARY_PATH_CHARS).collect();
    short.push('…');
    short
}

/// Whether a tool name is side-effecting in a workflow ask.
#[must_use]
pub fn is_side_effecting_tool(tool: &str) -> bool {
    matches!(tool, "write_file" | "edit_file" | "delete_file" | "bash")
}
