//! Configuration, caps, and transport seams for [`super::WorkflowHost`].

use std::{fmt, path::PathBuf, sync::Arc};

use skarn_ai::{ChatMessage, Model, TurnCaps};
use skarn_workflow::HostError;

/// Cap on one `files.read`, one list body, or one diff (256 KiB).
pub const MAX_READ_BYTES: usize = 256 * 1024;

/// Cap on one `world.run`'s captured stdout+stderr together (256 KiB).
pub const MAX_OUTPUT_BYTES: usize = 256 * 1024;

/// Cap on items returned by `files.glob` / `files.grep` in one call.
pub const MAX_ITEMS: usize = 1_000;

/// `workflow.max_concurrency` default (ARCHITECTURE.md §18.3).
pub const DEFAULT_MAX_CONCURRENCY: usize = 4;

/// `world.run` timeout when the script does not pass `timeoutMs`.
pub const DEFAULT_WORLD_TIMEOUT_MS: u64 = 120_000;

/// `git.log` entries when the script does not pass a count.
pub const DEFAULT_GIT_LOG_COUNT: usize = 20;

/// Upper bound on a script-supplied `git.log` count.
pub const MAX_GIT_LOG_COUNT: usize = 100;

/// The environment the `world.run` child is allowed to inherit.
///
/// Nothing else crosses the boundary: in particular the gateway key
/// (`SKARN_API_KEY` / legacy `SELORA_API_KEY` / `OPENAI_API_KEY`) is never in the child's environment, // skarn-v1-migration-compat
/// because the child is built with `env_clear` and then these names are copied
/// one by one. `PATH` is required to resolve the confirmed command;
/// `SystemRoot`/`TEMP`/`TMP`/`APPDATA`/`LOCALAPPDATA`/`USERPROFILE` are what
/// Windows itself needs.
pub const ALLOWED_ENV_VARS: [&str; 7] = [
    "PATH",
    "SystemRoot",
    "TEMP",
    "TMP",
    "APPDATA",
    "LOCALAPPDATA",
    "USERPROFILE",
];

/// One chat call for [`super::WorkflowHost`]: `(model, whole conversation including
/// the system prompt)` → assistant text.
///
/// This legacy test seam bypasses the tool loop. Production uses a streaming
/// agent turn; tool-aware tests inject a `ChatStream` instead.
pub type ChatFn = Arc<dyn Fn(&str, &[ChatMessage]) -> Result<String, HostError> + Send + Sync>;

/// Publish one subagent's pending approval after its decision slot is installed.
/// Publish without blocking; the handler may synchronously call `decide`.
pub type WorkflowApprovalHandler = Arc<dyn Fn(uuid::Uuid, skarn_ai::ApprovalCard) + Send + Sync>;

/// Everything the host needs from the shell: gateway endpoint + model,
/// concurrency, and the read/capture caps.
///
/// `api_key` is never printed: the manual [`fmt::Debug`] prints `[REDACTED]`
/// (the same RISKS.md §8.3 rule `SkarnClient` follows).
#[derive(Clone)]
pub struct WorkflowHostConfig {
    /// Provider base URL (e.g. `https://api.openai.com/v1` or a loopback test server).
    pub base_url: String,
    /// Provider API key. Held for the process lifetime; never logged.
    pub api_key: String,
    /// Model id every subagent ask uses.
    pub model: String,
    /// Maximum asks in flight at once (ARCHITECTURE.md §18.3).
    pub max_concurrency: usize,
    /// Cap for one `files.read` and for one list/diff body.
    pub max_read_bytes: usize,
    /// Cap for one `world.run` capture (stdout+stderr together).
    pub max_output_bytes: usize,
    /// Cap on glob/grep items.
    pub max_items: usize,
    /// Timeout when the script does not pass `timeoutMs`.
    pub default_timeout_ms: u64,
    pub workspace_trusted: bool,
    /// Test seam; `None` means the real streaming agent-turn path.
    pub chat: Option<ChatFn>,
    /// Per-run tool-effect ledger: `(path, run id)`.
    pub(super) tool_effect_ledger: Option<(PathBuf, String)>,
    pub(super) model_metadata: Option<Model>,
    pub(super) model_error: Option<String>,
    pub(super) catalog_models: Vec<Model>,
    pub(super) capability_cache: Option<Arc<crate::sessions::ToolCapabilityCache>>,
    pub(super) turn_caps: Option<TurnCaps>,
    pub(super) approval_handler: Option<WorkflowApprovalHandler>,
    #[cfg(test)]
    pub(super) stream_factory: Option<super::workflows_agent::StreamFactory>,
}

impl WorkflowHostConfig {
    /// The §18 defaults for one run.
    #[must_use]
    pub fn new(
        base_url: impl Into<String>,
        api_key: impl Into<String>,
        model: impl Into<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            api_key: api_key.into(),
            model: model.into(),
            max_concurrency: DEFAULT_MAX_CONCURRENCY,
            max_read_bytes: MAX_READ_BYTES,
            max_output_bytes: MAX_OUTPUT_BYTES,
            max_items: MAX_ITEMS,
            default_timeout_ms: DEFAULT_WORLD_TIMEOUT_MS,
            workspace_trusted: false,
            chat: None,
            tool_effect_ledger: None,
            model_metadata: None,
            model_error: None,
            catalog_models: Vec::new(),
            capability_cache: None,
            turn_caps: None,
            approval_handler: None,
            #[cfg(test)]
            stream_factory: None,
        }
    }

    /// Replace the plain chat transport for legacy deterministic tests.
    #[must_use]
    #[allow(dead_code)] // used by tests and by the wiring slice
    pub fn with_chat<F>(mut self, chat: F) -> Self
    where
        F: Fn(&str, &[ChatMessage]) -> Result<String, HostError> + Send + Sync + 'static,
    {
        self.chat = Some(Arc::new(chat));
        self
    }

    /// Route tool approval cards to the run's UI. Grants stay local to one ask.
    #[must_use]
    pub fn with_approval_handler(mut self, handler: WorkflowApprovalHandler) -> Self {
        self.approval_handler = Some(handler);
        self
    }

    /// Workflow subagents obey the user's workspace-trust setting.
    #[must_use]
    pub fn with_workspace_trusted(mut self, trusted: bool) -> Self {
        self.workspace_trusted = trusted;
        self
    }

    /// Attach the per-run tool-effect ledger. The shell passes the durable run
    /// id's `tool-effects.jsonl` path; side-effecting tools then write a
    /// `started`/`finished` pair around every execution.
    #[must_use]
    pub fn with_tool_effect_ledger(
        mut self,
        path: impl Into<PathBuf>,
        run_id: impl Into<String>,
    ) -> Self {
        self.tool_effect_ledger = Some((path.into(), run_id.into()));
        self
    }

    /// Supply authoritative model identity, context window and prices.
    #[must_use]
    pub fn with_model(mut self, model: Model) -> Self {
        self.model = model.id.clone();
        self.model_metadata = Some(model);
        self
    }

    /// Surface a pre-resolved model error (such as missing or unavailable active model)
    /// when a workflow executes an `ask` step.
    #[must_use]
    pub(crate) fn with_model_error(mut self, error: Option<String>) -> Self {
        self.model_error = error;
        self
    }

    /// Attach the shared capability cache and catalog models for workflow asks.
    #[must_use]
    pub(crate) fn with_capability_context(
        mut self,
        cache: Arc<crate::sessions::ToolCapabilityCache>,
        catalog_models: Vec<Model>,
    ) -> Self {
        self.capability_cache = Some(cache);
        self.catalog_models = catalog_models;
        self
    }

    /// Set fresh limits for each ask, never a shared mutable turn budget.
    #[must_use]
    pub fn with_turn_caps(mut self, caps: TurnCaps) -> Self {
        self.turn_caps = Some(caps);
        self
    }

    /// Override the ask concurrency cap (`0` is clamped to `1`).
    #[must_use]
    #[allow(dead_code)] // used by tests and by the wiring slice
    pub fn with_max_concurrency(mut self, max_concurrency: usize) -> Self {
        self.max_concurrency = max_concurrency;
        self
    }

    /// Override the read/list/diff cap.
    #[must_use]
    #[allow(dead_code)] // used by tests and by the wiring slice
    pub fn with_max_read_bytes(mut self, max_read_bytes: usize) -> Self {
        self.max_read_bytes = max_read_bytes.max(1);
        self
    }

    /// Override the `world.run` capture cap.
    #[must_use]
    #[allow(dead_code)] // settings-driven overrides are a wave-3 concern
    pub fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes.max(1);
        self
    }

    /// Override the glob/grep item cap.
    #[must_use]
    #[allow(dead_code)] // used by tests and by the wiring slice
    pub fn with_max_items(mut self, max_items: usize) -> Self {
        self.max_items = max_items.max(1);
        self
    }

    /// Override the default `world.run` timeout.
    #[must_use]
    #[allow(dead_code)] // settings-driven overrides are a wave-3 concern
    pub fn with_default_timeout_ms(mut self, default_timeout_ms: u64) -> Self {
        self.default_timeout_ms = default_timeout_ms;
        self
    }
}

impl fmt::Debug for WorkflowHostConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("WorkflowHostConfig")
            .field("base_url", &self.base_url)
            .field("api_key", &"[REDACTED]")
            .field("model", &self.model)
            .field("max_concurrency", &self.max_concurrency)
            .field("max_read_bytes", &self.max_read_bytes)
            .field("max_output_bytes", &self.max_output_bytes)
            .field("max_items", &self.max_items)
            .field("default_timeout_ms", &self.default_timeout_ms)
            .field("chat", &self.chat.is_some())
            .field("tool_effect_ledger", &self.tool_effect_ledger.is_some())
            .finish()
    }
}
