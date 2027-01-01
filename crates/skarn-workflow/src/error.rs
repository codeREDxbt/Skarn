//! Workflow error and blocking host error types.

use std::fmt;

/// Anything that aborts a run. Every variant is a hard failure: facade errors
/// are not catchable by the script (a `try`/`catch` may swallow the JS
/// exception, but the run still ends with this error recorded).
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum WorkflowError {
    /// The script is larger than the cap.
    #[error("workflow script is {size} bytes, over the {limit}-byte cap")]
    ScriptTooLarge {
        /// Actual size in bytes.
        size: usize,
        /// Configured cap.
        limit: usize,
    },
    /// More facade calls than the step cap allows.
    #[error("workflow exceeded its {limit}-step cap")]
    StepLimitExceeded {
        /// Configured cap.
        limit: usize,
    },
    /// The script is not valid JavaScript.
    #[error("workflow script is not valid JavaScript: {message}")]
    Syntax {
        /// The engine's parse error.
        message: String,
    },
    /// The script threw, or the engine rejected it at runtime.
    #[error("workflow script failed: {message}")]
    Script {
        /// The engine's exception text.
        message: String,
    },
    /// The script reached for a global the facade does not provide.
    #[error("`{name}` is not available in a workflow script — the facade (agent, phase, world, files, git, report, artifact, log) is the whole API")]
    AmbientGlobal {
        /// The identifier the script used.
        name: String,
    },
    /// `world.run` named a command that was not in the confirmed set.
    #[error("`world.run` command `{command}` was never confirmed — a workflow may only run the commands extracted at approval time")]
    UnconfirmedCommand {
        /// The unconfirmed command.
        command: String,
    },
    /// `world.run`'s command argument is not a literal, so it cannot be
    /// confirmed up front.
    #[error("`world.run` needs a string-literal command (found {found}); a command assembled at runtime cannot be confirmed")]
    NonLiteralCommand {
        /// What the scanner found instead of a literal.
        found: String,
    },
    /// The script passed a malformed `ask` type schema.
    #[error("invalid `ask` type schema: {message}")]
    InvalidSchema {
        /// What is wrong with the schema.
        message: String,
    },
    /// The model's answer did not match the declared schema. Never coerced.
    #[error("`ask` result field `{field}` failed validation: expected {expected}, got {actual}")]
    SchemaMismatch {
        /// JSON-path-ish field location (`$.findings[0].line`).
        field: String,
        /// What the schema declared.
        expected: String,
        /// What actually arrived.
        actual: String,
    },
    /// The workflow-level cost cap was hit between steps.
    #[error("workflow budget of ${limit:.2} exceeded (${spent:.2} spent)")]
    BudgetExceeded {
        /// The cap.
        limit: f64,
        /// Spend reported by the host at the check.
        spent: f64,
    },
    /// A generic cap (report items, artifact bytes, …).
    #[error("{what} exceeds its {limit} cap")]
    LimitExceeded {
        /// What tripped the cap.
        what: String,
        /// The cap.
        limit: usize,
    },
    /// The host refused or failed a facade call.
    #[error("{0}")]
    Host(String),
    /// The spec itself is unusable.
    #[error("invalid workflow: {message}")]
    InvalidSpec {
        /// What is wrong.
        message: String,
    },
    /// The user stopped the run.
    #[error("workflow stopped")]
    Stopped,
    /// A resume would dispatch ask steps again whose earlier tools may have
    /// already applied effects. Explicitly accepted via
    /// [`RunOptions::allow_incomplete_asks`].
    #[error("resume would re-dispatch {count} unfinished ask step(s) whose tools may already have applied effects; set allow_incomplete_asks to accept this risk")]
    IncompleteAsks {
        /// How many ask steps the resume would dispatch again.
        count: usize,
    },
    /// A resume would replay tool effects the ledger cannot prove finished, or
    /// effects that belong to an ask the resume would dispatch again.
    /// Explicitly accepted via [`RunOptions::acknowledge_partial_effects`].
    #[error("resume may replay {effects} tool effect(s) that already applied; set acknowledge_partial_effects to accept this risk")]
    PartialEffects {
        /// How many started effects lack a matching finish.
        effects: usize,
    },
    /// The per-run tool-effect ledger could not be read or trusted. Never
    /// treated as an empty ledger.
    #[error("tool effect ledger: {message}")]
    ToolEffectLedger {
        /// What could not be proven.
        message: String,
    },
    /// The engine could not build or harden its realm (an engine bug, not a
    /// script bug).
    #[error("workflow engine error: {message}")]
    Engine {
        /// What failed.
        message: String,
    },
}

impl From<HostError> for WorkflowError {
    fn from(value: HostError) -> Self {
        Self::Host(value.message)
    }
}

/// A blocking host failure, surfaced by [`Host`] methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError {
    /// Human-readable failure.
    pub message: String,
}

impl HostError {
    /// Construct a host error.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HostError {}
