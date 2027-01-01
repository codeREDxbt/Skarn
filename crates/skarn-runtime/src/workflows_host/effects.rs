//! Per-run durable tool-effect ledger wrapper for [`super::WorkflowHost`].

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde_json::Value;

/// The per-run tool-effect ledger, with the step identity the engine reported
/// before the current step's body ran.
///
/// The ledger is opened once per host. An open failure is kept as a string and
/// fails every side-effecting tool closed: no tool runs without durable
/// evidence.
pub(super) struct EffectRecorder {
    ledger: Result<Arc<skarn_workflow::ToolEffectLedger>, Arc<str>>,
    step: Mutex<Option<skarn_workflow::ToolEffectStep>>,
}

impl EffectRecorder {
    pub(super) fn new(path: PathBuf, run_id: String) -> Self {
        let ledger = skarn_workflow::ToolEffectLedger::open_path(path, run_id)
            .map(Arc::new)
            .map_err(|error| Arc::<str>::from(error.to_string()));
        Self {
            ledger,
            step: Mutex::new(None),
        }
    }

    pub(super) fn note_step(&self, step: &skarn_workflow::WorkflowStep) {
        let identity = skarn_workflow::ToolEffectStep {
            step_id: step.index.to_string(),
            agent: step.agent.clone(),
        };
        *self
            .step
            .lock()
            .unwrap_or_else(|poison| poison.into_inner()) = Some(identity);
    }

    /// Record and resolve the start of one tool call. On a completed attempt
    /// the same call must not run again; never run it on error.
    pub(super) fn begin_with_step(
        &self,
        call: &skarn_ai::ToolCall,
        step: Option<&skarn_workflow::ToolEffectStep>,
    ) -> Result<skarn_workflow::EffectBegin, String> {
        let ledger = self
            .ledger
            .as_ref()
            .map_err(|error| format!("tool effect ledger unavailable: {error}"))?;
        let arguments: Value = serde_json::from_str(&call.arguments).unwrap_or(Value::Null);
        ledger
            .begin_effect(
                step,
                &call.id,
                &call.name,
                skarn_workflow::redacted_tool_arguments(&call.name, &arguments),
            )
            .map_err(|error| error.to_string())
    }

    /// Record the outcome after the tool returns. An append failure means the
    /// completion is unconfirmed, so it must surface as a tool error.
    pub(super) fn finished(
        &self,
        effect_id: &str,
        attempt: u32,
        call_id: &str,
        tool: &str,
        ok: bool,
    ) -> Result<(), String> {
        let ledger = self
            .ledger
            .as_ref()
            .map_err(|error| format!("tool effect ledger unavailable: {error}"))?;
        ledger
            .record_finished(effect_id, attempt, call_id, tool, ok)
            .map_err(|error| error.to_string())
    }
}
