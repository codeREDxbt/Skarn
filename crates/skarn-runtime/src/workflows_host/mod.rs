//! The desktop [`Host`] implementation for the workflow engine (Phase 8, 8c).
//!
//! `skarn-workflow` is deliberately outside-in: the engine owns the boa realm,
//! the facade, the schema validator and the caps, and talks to the machine
//! only through the blocking [`Host`] trait. This module is the trusted half of
//! that seam for the desktop shell. Its facade is blocking and synchronous;
//! subagent turns stream on dedicated runtime threads, with approval-gated tools:
//!
//! * `files.*` walk and read the workspace root through `skarn-fs`
//!   ([`build_tree`], [`search_in_files`]). Every path is validated as a
//!   workspace-relative path and canonicalized before use, so `..`, absolute
//!   paths and symlinks that escape the root are rejected. There is no write
//!   method to implement. Matching the sidebar's engines means hidden entries
//!   (`.github/…`, `.git/…`) and `.gitignore`d files are **not** searched.
//! * `git.*` are read-only over `skarn-git` (`GitRepo::status`,
//!   `diff_index`, `diff_workdir`). Results are filtered to the workspace root
//!   when the workspace is a subdirectory of a larger repository.
//! * `world_run` is a PowerShell child (`pwsh` when present, else
//!   `powershell`) with `-NoProfile -NonInteractive`, rooted at the workspace,
//!   started from a **clean environment allowlist**, contained in a Windows Job
//!   Object so descendants die with it, with stdout+stderr captured under one
//!   byte budget and the whole process tree killed on timeout or on
//!   [`WorkflowHost::cancel`]. The engine has already checked the command
//!   against the confirmation set; this layer only maps the confirmed command
//!   and its args onto the child's argv.
//! * `ask` runs `skarn_ai::run_agent_turn` with a rooted router, per-ask caps,
//!   and one lossless tool conversation per agent name. The workflow scheduler
//!   owns same-name FIFO and global concurrency. Writes and every bash command
//!   require a turn-local approval; script confirmation grants never cross in.
//! * `report` / `artifact.*` / `log` are stored on the host, per run, so the
//!   shell can render them next to the engine's own event stream.
//! * Side-effecting agent tools (`write_file`, `edit_file`, `delete_file`,
//!   `bash`) append a durable `started` record to the run's tool-effect ledger
//!   before execution and a matching `finished` record after. Records carry the
//!   durable step/ask identity, a stable effect id and a redacted argument
//!   summary (paths and byte counts only). A crash leaves `started` without
//!   `finished`, which the resume preflight refuses until explicitly
//!   acknowledged. A call id the ledger proves completed is replayed, never
//!   executed twice; a retry of an unfinished attempt needs durable
//!   acknowledgement evidence. This is not exactly-once across OS/power loss;
//!   the remaining windows are documented on `skarn_workflow::effects`.
//!
//! # Caps
//!
//! Defaults (all configurable on [`WorkflowHostConfig`]):
//!
//! * 256 KiB per file read, 256 KiB per `world.run` capture (stdout+stderr
//!   together), 256 KiB per list/diff/tool output,
//! * 1 000 glob/grep items,
//! * 4 concurrent asks (ARCHITECTURE.md §18.3),
//! * a 120 s default `world.run` timeout.
//!
//! `files.read`, `git.diff` and process capture **cap-reject or truncate
//! explicitly**: a read over the cap is an error (never a silently shortened
//! file), list output stops at the budget, and a diff over the cap names the
//! cap and suggests narrowing with `git.diff(base, path)`.
//!
//! # Explicit limitations of this wave
//!
//! * Agent tools operate on disk, not the shell's open-buffer store. The caller
//!   must refresh buffers after approved edits, as for other external changes.
//! * Without model metadata, receipt costs are authoritative but the model-price
//!   fallback is unknown (zero). The shell should supply `with_model`.
//! * Collections (reports, artifacts, logs) are in memory for one run; the
//!   engine's journal is the durable record. Ask history can be checkpointed and
//!   restored through the `Host` snapshot hooks during replay.
//! * **Exit codes and process trees.** `world.run` reports the PowerShell
//!   process's exit code; Windows PowerShell 5.1 collapses a failing native
//!   command to `1` (`pwsh` preserves it). The child is created suspended and
//!   assigned to a Windows Job Object *before* it executes
//!   (`workflows_process`), so a timeout or cancellation kills the whole tree,
//!   including `Start-Process`/`Start-Job` descendants, and a descendant
//!   holding the inherited capture pipes can no longer delay the reader joins.
//!   A spawn whose job creation, assignment or resume fails is terminated
//!   without ever being resumed. After the kill, `world.run` reads the job's
//!   membership back and fails the run if a process is still listed. The
//!   residual escape is a process another broker creates on the child's behalf
//!   (for example a WMI `Win32_Process.Create`, Task Scheduler or
//!   `ShellExecuteEx` launch started by the shell service), which is not a
//!   `CreateProcess` descendant and never a job member. Known broker launch
//!   forms in the confirmed command text are refused before PowerShell is
//!   spawned (`workflow_broker`); obfuscated broker code can still evade the
//!   lexical policy. See that module for the exact limit.
//! * The legacy `with_chat` synchronous fake is cooperative only around the
//!   closure. Real turns cancel HTTP, parked approvals and running tools promptly.
//! * `git.log` and any `git.*` call with a `base` use the `git` CLI, because
//!   `skarn-git`'s Lite surface has no revwalk and no base-to-worktree diff
//!   yet. Fixed argv, no shell, read-only commands; a typed error when `git`
//!   is not on PATH. `git.status`, `git.changedFiles(None)` and `git.diff`
//!   without a base stay on `skarn-git`.
//!
//! # Threading
//!
//! [`Host`] is blocking on purpose (ARCHITECTURE.md §18.4). The shell calls
//! `run_workflow` from `tokio::task::spawn_blocking`; this host never runs on
//! the UI thread. The real chat call gets its own current-thread runtime on a
//! dedicated worker thread, so it is safe whether or not the caller already
//! sits inside a Tokio runtime context.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc, Mutex,
    },
};

use serde_json::Value;
use skarn_ai::{ChatMessage, TurnCaps};
use skarn_workflow::{
    subagent::{SubagentConfig, Subagents},
    Artifact, HostError, ReportItem,
};

mod config;
mod effects;
mod files;
mod git;
mod host_impl;
mod process;
mod world;

#[path = "../workflows_agent.rs"]
mod workflows_agent;

#[cfg(test)]
mod tests;

pub use config::{
    ChatFn, WorkflowApprovalHandler, WorkflowHostConfig, ALLOWED_ENV_VARS, DEFAULT_GIT_LOG_COUNT,
    DEFAULT_MAX_CONCURRENCY, DEFAULT_WORLD_TIMEOUT_MS, MAX_GIT_LOG_COUNT, MAX_ITEMS,
    MAX_OUTPUT_BYTES, MAX_READ_BYTES,
};
use effects::EffectRecorder;
#[cfg(all(test, windows))]
use process::powershell_program;
use workflows_agent::{LiveTurns, WorkflowAskExecutor};

/// The desktop [`Host`] for one workflow run.
///
/// Cheap to share (`Arc<WorkflowHost>`): every collection is behind a mutex and
/// the cancellation flag is atomic. One host per run — the report, artifact and
/// conversation stores are intentionally run-scoped.
pub struct WorkflowHost {
    root: PathBuf,
    root_display: String,
    config: WorkflowHostConfig,
    scheduler: Subagents<WorkflowAskExecutor>,
    live_turns: Mutex<LiveTurns>,
    tool_effects: Option<Arc<EffectRecorder>>,
    cancelled: AtomicBool,
    conversations: Mutex<BTreeMap<String, Vec<ChatMessage>>>,
    reports: Mutex<Vec<ReportItem>>,
    artifacts: Mutex<Vec<Artifact>>,
    logs: Mutex<Vec<String>>,
    cost_bits: AtomicU64,
    tokens: AtomicU64,
}

impl WorkflowHost {
    /// Build the run's host rooted at `workspace_root`.
    ///
    /// A root that cannot be canonicalized (missing folder) is kept verbatim;
    /// every read then fails with a typed error instead of escaping anywhere.
    #[must_use]
    pub fn new(workspace_root: PathBuf, mut config: WorkflowHostConfig) -> Arc<Self> {
        let root = std::fs::canonicalize(&workspace_root).unwrap_or(workspace_root);
        let root_display = root.display().to_string();
        if let Some(model) = &config.model_metadata {
            config.model = model.id.clone();
        }
        config.max_concurrency = config.max_concurrency.max(1);
        config.max_read_bytes = config.max_read_bytes.max(1);
        config.max_output_bytes = config.max_output_bytes.max(1);
        config.max_items = config.max_items.max(1);
        let mut caps = config.turn_caps.clone().unwrap_or_else(|| {
            TurnCaps::spec_defaults(
                config
                    .model_metadata
                    .as_ref()
                    .and_then(|m| m.context_window)
                    .unwrap_or(0),
            )
        });
        if let Some(model) = &config.model_metadata {
            caps.context_window = model.context_window.unwrap_or(0);
        }
        let tool_effects = config
            .tool_effect_ledger
            .clone()
            .map(|(path, run_id)| Arc::new(EffectRecorder::new(path, run_id)));
        Arc::new_cyclic(|host| Self {
            root,
            root_display,
            scheduler: Subagents::new(
                Arc::new(WorkflowAskExecutor::new(host.clone())),
                caps,
                SubagentConfig::new(config.max_concurrency),
            ),
            live_turns: Mutex::new(LiveTurns::default()),
            tool_effects,
            config,
            cancelled: AtomicBool::new(false),
            conversations: Mutex::new(BTreeMap::new()),
            reports: Mutex::new(Vec::new()),
            artifacts: Mutex::new(Vec::new()),
            logs: Mutex::new(Vec::new()),
            cost_bits: AtomicU64::new(0.0f64.to_bits()),
            tokens: AtomicU64::new(0),
        })
    }

    /// The canonical workspace root every read is confined to.
    #[must_use]
    #[allow(dead_code)] // read by the shell once the panel is wired
    pub fn workspace_root(&self) -> &Path {
        &self.root
    }

    /// Stop the run and signal every live agent turn (HTTP, tool or approval
    /// park). Queued asks reject as the cancelled turns release scheduler slots.
    /// `world_run` also checks the flag while waiting for its child.
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        self.lock(&self.live_turns).cancel();
    }

    /// Answer exactly one live card. Wrong, stale and duplicate IDs never send.
    pub fn decide(
        &self,
        approval_id: uuid::Uuid,
        decision: skarn_ai::AgentDecision,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        self.lock(&self.live_turns).decide(approval_id, decision)
    }

    /// Receipt tokens from all asks, including failed, stopped and invalid JSON turns.
    #[must_use]
    pub fn tokens(&self) -> u64 {
        self.tokens.load(Ordering::SeqCst)
    }

    /// Whether [`Self::cancel`] has been called.
    #[must_use]
    #[allow(dead_code)] // consumed by the panel/wiring slice
    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    /// Add external costs to the run's meter; agent receipts accrue automatically.
    #[allow(dead_code)] // consumed by the cost-meter wiring
    pub fn add_cost_usd(&self, cost_usd: f64) {
        if !cost_usd.is_finite() || cost_usd <= 0.0 {
            return;
        }
        let mut current = self.cost_bits.load(Ordering::SeqCst);
        loop {
            let total = f64::from_bits(current) + cost_usd;
            match self.cost_bits.compare_exchange(
                current,
                total.to_bits(),
                Ordering::SeqCst,
                Ordering::SeqCst,
            ) {
                Ok(_) => return,
                Err(seen) => current = seen,
            }
        }
    }

    /// The report items collected so far (`report()` calls, in order).
    #[must_use]
    #[allow(dead_code)] // consumed by the panel/wiring slice
    pub fn reports(&self) -> Vec<ReportItem> {
        self.lock(&self.reports).clone()
    }

    /// The artifacts collected so far, in creation order.
    #[must_use]
    #[allow(dead_code)] // consumed by the panel/wiring slice
    pub fn artifacts(&self) -> Vec<Artifact> {
        self.lock(&self.artifacts).clone()
    }

    /// The run-log lines, in order.
    #[must_use]
    #[allow(dead_code)] // consumed by the panel/wiring slice
    pub fn logs(&self) -> Vec<String> {
        self.lock(&self.logs).clone()
    }

    /// The full stored conversation, including tool messages and failed turns.
    #[must_use]
    #[allow(dead_code)] // consumed by the panel/wiring slice
    pub fn conversation(&self, agent: &str) -> Option<Vec<ChatMessage>> {
        self.lock(&self.conversations).get(agent).cloned()
    }

    fn lock<'a, T>(&self, mutex: &'a Mutex<T>) -> std::sync::MutexGuard<'a, T> {
        mutex
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn ensure_running(&self) -> Result<(), HostError> {
        if self.is_cancelled() {
            Err(cancelled_error())
        } else {
            Ok(())
        }
    }

    fn redact_error(&self, error: HostError) -> HostError {
        HostError::new(self.redact(&error.message))
    }

    fn redact(&self, text: &str) -> String {
        if self.config.api_key.is_empty() {
            text.to_owned()
        } else {
            text.replace(&self.config.api_key, "[REDACTED]")
        }
    }

    /* -------------------------------- ask -------------------------------- */

    fn system_prompt(&self, agent: &str, persona: Option<&str>) -> String {
        let date_line = skarn_ai::current_local_date_line(None);
        let mut prompt = format!(
            "You are the `{agent}` subagent inside a Skarn workflow run.\n\
             {date_line}\n\
             \n\
             Workspace root: {root}\n\
             \n\
             Role and limits:\n\
             - Use read-only tools to gather evidence. Writes, edits, deletes and ALL shell \
             commands need explicit user approval; script confirmation is not a tool grant.\n\
             - Stay inside the workspace root. Do not invoke nested workflows or manage_todo.\n\
             - Answer the instructions directly. When a JSON schema is supplied, reply with \
             ONLY one JSON value that matches it: no prose, no markdown fences.\n\
             - Never claim to have changed a file, run a command, or verified something you \
             were not given.\n",
            root = self.root_display
        );
        if let Some(persona) = persona.map(str::trim).filter(|value| !value.is_empty()) {
            prompt.push_str("\nPersona:\n");
            prompt.push_str(persona);
            prompt.push('\n');
        }
        prompt
    }

    fn ask_impl(
        &self,
        agent: &str,
        persona: Option<&str>,
        instructions: &str,
        schema: Option<&Value>,
    ) -> Result<Value, HostError> {
        self.ensure_running()?;
        let agent = agent.trim();
        if agent.is_empty() {
            return Err(HostError::new(
                "`ask` needs a non-empty agent name (the run cannot identify an answer that belongs to no subagent)",
            ));
        }
        if instructions.trim().is_empty() {
            return Err(HostError::new(
                "`ask` needs non-empty instructions — an empty mission has nothing to answer",
            ));
        }

        let mut prompt = instructions.to_owned();
        if let Some(schema) = schema {
            prompt.push_str("\n\nThe answer must be one JSON value matching this schema:\n");
            prompt.push_str(&serde_json::to_string_pretty(schema).unwrap_or_default());
        }

        let handle = match persona {
            Some(persona) => self.scheduler.agent_with_persona(agent, persona),
            None => Ok(self.scheduler.agent(agent)),
        }
        .map_err(|err| HostError::new(err.to_string()))?;
        // Only the executor may snapshot full history: dispatch acquires the
        // same-name FIFO turn and a global permit before invoking it.
        let reply = handle
            .ask(prompt)
            .map_err(|err| HostError::new(err.to_string()))?;
        self.ensure_running()?;
        let answer = parse_answer(&reply.content)
            .map_err(|err| HostError::new(format!("subagent `{agent}`: {}", err.message)))?;
        Ok(answer)
    }

    fn push_artifact(&self, artifact: Artifact) -> Result<(), HostError> {
        if artifact.id.trim().is_empty() {
            return Err(HostError::new("artifact ids must not be empty"));
        }
        let mut artifacts = self.lock(&self.artifacts);
        if artifacts.iter().any(|existing| existing.id == artifact.id) {
            return Err(HostError::new(format!(
                "artifact id `{}` was already used in this run",
                artifact.id
            )));
        }
        artifacts.push(artifact);
        Ok(())
    }
}

fn cancelled_error() -> HostError {
    HostError::new("workflow run was cancelled")
}

/// Parse a subagent answer. The prompt asks for JSON only; models still add a
/// fence or a sentence now and then, so a fenced block and the first complete
/// JSON value are accepted — never coerced, the engine still validates the
/// shape against the script's schema.
fn parse_answer(reply: &str) -> Result<Value, HostError> {
    let text = reply.trim();
    if let Ok(value) = serde_json::from_str(text) {
        return Ok(value);
    }
    let fenced = strip_fence(text);
    if let Ok(value) = serde_json::from_str(fenced) {
        return Ok(value);
    }
    if let Some(slice) = json_slice(fenced) {
        if let Ok(value) = serde_json::from_str(slice) {
            return Ok(value);
        }
    }
    let preview: String = text.chars().take(160).collect();
    Err(HostError::new(format!(
        "the answer was not JSON (got `{}`)",
        preview.replace(['\n', '\r'], " ")
    )))
}

fn strip_fence(text: &str) -> &str {
    let Some(rest) = text.strip_prefix("```") else {
        return text;
    };
    let rest = rest
        .strip_prefix("json")
        .or_else(|| rest.strip_prefix("JSON"))
        .unwrap_or(rest)
        .trim_start();
    rest.strip_suffix("```")
        .map(str::trim)
        .unwrap_or(rest.trim())
}

fn json_slice(text: &str) -> Option<&str> {
    let start = text.find(['{', '['])?;
    let open = text[start..].chars().next()?;
    let close = if open == '{' { '}' } else { ']' };
    let end = text.rfind(close)?;
    (end > start).then_some(&text[start..=end])
}
