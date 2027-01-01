//! The blocking [`Host`] trait and its read/gate result structs.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::{HostError, WorkflowEvent, WorkflowStep};

/// The result of one `world.run` gate (ARCHITECTURE.md §18.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandOutput {
    /// Process exit code; the script branches on it.
    pub exit_code: i32,
    /// Captured stdout (host-capped).
    pub stdout: String,
    /// Captured stderr (host-capped).
    pub stderr: String,
}

/// One `files.grep` hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrepMatch {
    /// Workspace-relative path.
    pub path: String,
    /// 1-based line number.
    pub line: u64,
    /// The matching line's text.
    pub text: String,
}

/// One `git.log` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitCommit {
    /// Short or full SHA, as the host chooses.
    pub sha: String,
    /// First line of the commit message.
    pub summary: String,
}

/// Everything the engine is allowed to touch in the outside world.
///
/// The trait is **blocking** on purpose: the engine runs on a
/// `spawn_blocking` worker and boa never sees a future (§18.4). The app shell
/// implements this over `skarn-ai`'s agent loop, the §17.5 bash spawn,
/// `skarn-fs`, and `skarn-git`. All methods are `&self`, so implementations
/// are expected to be cheap to share (`Arc<dyn Host>`).
///
/// `files.*` and `git.*` are read-only by contract: there is no write method
/// to implement. Writes inside a subagent still park on approval cards
/// (§18.1); the host's `ask` drives that loop unchanged.
pub trait Host: Send + Sync {
    /// Whether the user has requested Stop. Checked before every facade step.
    fn is_cancelled(&self) -> bool {
        false
    }

    /// Cumulative receipt tokens spent by this host instance.
    fn tokens(&self) -> u64 {
        0
    }

    /// Checkpoint a named agent after a successful, validated turn. Include
    /// the complete conversation, including tool calls and tool results.
    /// Hosts without checkpoint support may return `None`.
    ///
    /// # Errors
    /// Failure to capture the complete agent state aborts the workflow.
    fn snapshot_agent(&self, agent: &str) -> Result<Option<serde_json::Value>, HostError> {
        let _ = agent;
        Ok(None)
    }

    /// Restore a successful ask's checkpoint during replay, before the script
    /// can dispatch another call. Validate the entire snapshot before applying
    /// it; replace the conversation rather than appending duplicate messages.
    ///
    /// # Errors
    /// Reject malformed or incompatible state. A restore failure aborts replay.
    fn restore_agent(&self, agent: &str, snapshot: &serde_json::Value) -> Result<(), HostError> {
        let _ = (agent, snapshot);
        Ok(())
    }

    /// Called before a non-replayed step executes, so a host can attribute
    /// side effects raised by that step (for the durable tool-effect ledger).
    /// Read-only facade calls are included; implementations should only store
    /// the identity. Default is a no-op for hosts that do not need it.
    fn note_step_started(&self, step: &WorkflowStep) {
        let _ = step;
    }

    /// One subagent turn. `agent` is the run-unique identity the script used;
    /// `persona` is the optional persona the script declared. Returns the
    /// model's answer as JSON, which the engine validates against the schema.
    ///
    /// # Errors
    /// Any refusal/failure of the underlying turn.
    fn ask(
        &self,
        agent: &str,
        persona: Option<&str>,
        instructions: &str,
    ) -> Result<serde_json::Value, HostError>;

    /// Like [`Host::ask`] but also hands the declared result schema to the
    /// host, so the app can put the shape in the prompt. Defaults to
    /// [`Host::ask`]; override it when the model needs to see the schema.
    ///
    /// # Errors
    /// Any refusal/failure of the underlying turn.
    fn ask_with_schema(
        &self,
        agent: &str,
        persona: Option<&str>,
        instructions: &str,
        schema: Option<&serde_json::Value>,
    ) -> Result<serde_json::Value, HostError> {
        let _ = schema;
        self.ask(agent, persona, instructions)
    }

    /// A deterministic command gate over the §17.5 spawn (env-cleared,
    /// output-capped, killed on timeout). `cmd` is guaranteed to be in the
    /// confirmed command set; a non-zero exit is a value, not an error.
    ///
    /// # Errors
    /// Only when the process could not be run at all.
    fn world_run(
        &self,
        cmd: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, HostError>;

    /// Workspace-relative paths matching `pattern`.
    ///
    /// # Errors
    /// Host/IO failure.
    fn files_glob(&self, pattern: &str) -> Result<Vec<String>, HostError>;

    /// Content hits for `pattern`, optionally narrowed to a `glob`.
    ///
    /// # Errors
    /// Host/IO failure.
    fn files_grep(&self, pattern: &str, glob: Option<&str>) -> Result<Vec<GrepMatch>, HostError>;

    /// Read one workspace file. Host-capped; cap-reject, never truncate.
    ///
    /// # Errors
    /// Host/IO failure, oversized file.
    fn files_read(&self, path: &str) -> Result<String, HostError>;

    /// Paths changed against `base` (default: the working tree vs HEAD).
    ///
    /// # Errors
    /// Host/git failure.
    fn git_changed_files(&self, base: Option<&str>) -> Result<Vec<String>, HostError>;

    /// A unified diff, optionally limited to `base` and/or one `path`.
    ///
    /// # Errors
    /// Host/git failure.
    fn git_diff(&self, base: Option<&str>, path: Option<&str>) -> Result<String, HostError>;

    /// `git status` as a human-readable block.
    ///
    /// # Errors
    /// Host/git failure.
    fn git_status(&self) -> Result<String, HostError>;

    /// The most recent `count` commits (host default when `None`).
    ///
    /// # Errors
    /// Host/git failure.
    fn git_log(&self, count: Option<usize>) -> Result<Vec<GitCommit>, HostError>;

    /// A progressive result item, optionally tied to an artifact.
    ///
    /// # Errors
    /// Host failure.
    fn report(&self, item: &serde_json::Value, artifact_id: Option<&str>) -> Result<(), HostError>;

    /// Hand the panel an inline markdown artifact.
    ///
    /// # Errors
    /// Host failure.
    fn artifact_markdown(
        &self,
        id: &str,
        title: Option<&str>,
        content: &str,
    ) -> Result<(), HostError>;

    /// Hand the panel a file artifact.
    ///
    /// # Errors
    /// Host failure.
    fn artifact_file(&self, id: &str, title: Option<&str>, path: &str) -> Result<(), HostError>;

    /// A run-log line.
    fn log(&self, message: &str);

    /// Cumulative USD spent by this run so far, as the cost meter knows it.
    /// Checked against the workflow budget between every step (§18.1).
    fn cost_usd(&self) -> f64 {
        0.0
    }
}

/// Where [`run_workflow`] sends progress: an `Arc<dyn Fn>` so the shell can
/// hand the same sink to several layers (events → `AppMessage::Workflow*` →
/// `notify()`), per ARCHITECTURE.md §18.4.
pub type EventSink = Arc<dyn Fn(WorkflowEvent) + Send + Sync>;
