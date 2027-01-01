//! [`Host`] trait implementation and report/artifact recording for [`WorkflowHost`].

use std::sync::atomic::Ordering;

use serde_json::Value;
use skarn_ai::ChatMessage;
use skarn_workflow::{
    sandbox::{MAX_ARTIFACT_BYTES, MAX_REPORT_ITEMS, MAX_REPORT_ITEM_BYTES},
    Artifact, ArtifactContent, CommandOutput, GitCommit, GrepMatch, Host, HostError, ReportItem,
};

use super::{files::outside_error, WorkflowHost};

impl Host for WorkflowHost {
    fn note_step_started(&self, step: &skarn_workflow::WorkflowStep) {
        if let Some(recorder) = &self.tool_effects {
            recorder.note_step(step);
        }
    }

    fn snapshot_agent(&self, agent: &str) -> Result<Option<Value>, HostError> {
        self.conversation(agent)
            .map(|conversation| {
                serde_json::to_value(serde_json::json!({
                    "version": 1,
                    "agent": agent,
                    "workspace_root": self.root_display,
                    "conversation": conversation,
                }))
                .map_err(|error| {
                    self.redact_error(HostError::new(format!(
                        "cannot checkpoint agent history: {error}"
                    )))
                })
            })
            .transpose()
    }

    fn restore_agent(&self, agent: &str, snapshot: &Value) -> Result<(), HostError> {
        self.ensure_running()?;
        if snapshot.get("version").and_then(Value::as_u64) != Some(1)
            || snapshot.get("agent").and_then(Value::as_str) != Some(agent)
            || snapshot.get("workspace_root").and_then(Value::as_str) != Some(&self.root_display)
        {
            return Err(HostError::new(
                "agent checkpoint identity or workspace does not match",
            ));
        }
        let history: Vec<ChatMessage> = serde_json::from_value(snapshot["conversation"].clone())
            .map_err(|error| {
                self.redact_error(HostError::new(format!("invalid agent checkpoint: {error}")))
            })?;
        if history
            .first()
            .is_none_or(|message| message.role != skarn_ai::Role::System)
            || history
                .last()
                .is_none_or(|message| message.role != skarn_ai::Role::Assistant)
        {
            return Err(HostError::new(
                "agent checkpoint must contain a completed conversation",
            ));
        }
        let mut pending = std::collections::BTreeSet::new();
        for message in &history {
            if message.role != skarn_ai::Role::Tool && !pending.is_empty() {
                return Err(HostError::new(
                    "agent checkpoint contains unanswered tool calls",
                ));
            }
            if let Some(calls) = &message.tool_calls {
                if message.role != skarn_ai::Role::Assistant {
                    return Err(HostError::new("agent checkpoint has misplaced tool calls"));
                }
                for call in calls {
                    if call.id.is_empty() || !pending.insert(call.id.clone()) {
                        return Err(HostError::new(
                            "agent checkpoint has duplicate or empty tool ids",
                        ));
                    }
                }
            }
            if message.role == skarn_ai::Role::Tool
                && !message
                    .tool_call_id
                    .as_ref()
                    .is_some_and(|id| pending.remove(id))
            {
                return Err(HostError::new(
                    "agent checkpoint has an unmatched tool result",
                ));
            }
        }
        if !pending.is_empty() {
            return Err(HostError::new(
                "agent checkpoint contains unanswered tool calls",
            ));
        }
        self.lock(&self.conversations)
            .insert(agent.to_owned(), history);
        Ok(())
    }

    fn is_cancelled(&self) -> bool {
        WorkflowHost::is_cancelled(self)
    }

    fn tokens(&self) -> u64 {
        WorkflowHost::tokens(self)
    }

    fn ask(
        &self,
        agent: &str,
        persona: Option<&str>,
        instructions: &str,
    ) -> Result<Value, HostError> {
        self.ask_impl(agent, persona, instructions, None)
            .map_err(|error| self.redact_error(error))
    }

    fn ask_with_schema(
        &self,
        agent: &str,
        persona: Option<&str>,
        instructions: &str,
        schema: Option<&Value>,
    ) -> Result<Value, HostError> {
        self.ask_impl(agent, persona, instructions, schema)
            .map_err(|error| self.redact_error(error))
    }

    fn world_run(
        &self,
        cmd: &str,
        args: &[String],
        timeout_ms: Option<u64>,
    ) -> Result<CommandOutput, HostError> {
        self.world_run_inner(cmd, args, timeout_ms)
            .map_err(|error| self.redact_error(error))
    }

    fn files_glob(&self, pattern: &str) -> Result<Vec<String>, HostError> {
        self.files_glob_inner(pattern)
            .map_err(|error| self.redact_error(error))
    }

    fn files_grep(&self, pattern: &str, glob: Option<&str>) -> Result<Vec<GrepMatch>, HostError> {
        self.files_grep_inner(pattern, glob)
            .map_err(|error| self.redact_error(error))
    }

    fn files_read(&self, path: &str) -> Result<String, HostError> {
        self.files_read_inner(path)
            .map_err(|error| self.redact_error(error))
    }

    fn git_changed_files(&self, base: Option<&str>) -> Result<Vec<String>, HostError> {
        self.git_changed_files_inner(base)
            .map_err(|error| self.redact_error(error))
    }

    fn git_diff(&self, base: Option<&str>, path: Option<&str>) -> Result<String, HostError> {
        self.git_diff_inner(base, path)
            .map_err(|error| self.redact_error(error))
    }

    fn git_status(&self) -> Result<String, HostError> {
        self.git_status_inner()
            .map_err(|error| self.redact_error(error))
    }

    fn git_log(&self, count: Option<usize>) -> Result<Vec<GitCommit>, HostError> {
        self.git_log_inner(count)
            .map_err(|error| self.redact_error(error))
    }

    fn report(&self, item: &Value, artifact_id: Option<&str>) -> Result<(), HostError> {
        self.report_inner(item, artifact_id)
            .map_err(|error| self.redact_error(error))
    }

    fn artifact_markdown(
        &self,
        id: &str,
        title: Option<&str>,
        content: &str,
    ) -> Result<(), HostError> {
        self.artifact_markdown_inner(id, title, content)
            .map_err(|error| self.redact_error(error))
    }

    fn artifact_file(&self, id: &str, title: Option<&str>, path: &str) -> Result<(), HostError> {
        self.artifact_file_inner(id, title, path)
            .map_err(|error| self.redact_error(error))
    }

    fn log(&self, message: &str) {
        self.lock(&self.logs).push(self.redact(message));
    }

    fn cost_usd(&self) -> f64 {
        f64::from_bits(self.cost_bits.load(Ordering::SeqCst))
    }
}

impl WorkflowHost {
    fn report_inner(&self, item: &Value, artifact_id: Option<&str>) -> Result<(), HostError> {
        self.ensure_running()?;
        let size = serde_json::to_vec(item).map_or(usize::MAX, |encoded| encoded.len());
        if size > MAX_REPORT_ITEM_BYTES {
            return Err(HostError::new(format!(
                "report item is {size} bytes, over the {MAX_REPORT_ITEM_BYTES}-byte cap"
            )));
        }
        let mut reports = self.lock(&self.reports);
        if reports.len() >= MAX_REPORT_ITEMS {
            return Err(HostError::new(format!(
                "the run already holds {MAX_REPORT_ITEMS} report items"
            )));
        }
        let index = reports.len() as u64 + 1;
        reports.push(ReportItem {
            index,
            item: item.clone(),
            artifact_id: artifact_id.map(str::to_owned),
        });
        Ok(())
    }

    fn artifact_markdown_inner(
        &self,
        id: &str,
        title: Option<&str>,
        content: &str,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        if content.len() > MAX_ARTIFACT_BYTES {
            return Err(HostError::new(format!(
                "artifact `{id}` is {} bytes, over the {MAX_ARTIFACT_BYTES}-byte cap",
                content.len()
            )));
        }
        self.push_artifact(Artifact {
            id: id.to_owned(),
            title: title.map(str::to_owned),
            content: ArtifactContent::Markdown(content.to_owned()),
        })
    }

    fn artifact_file_inner(
        &self,
        id: &str,
        title: Option<&str>,
        path: &str,
    ) -> Result<(), HostError> {
        self.ensure_running()?;
        // The path is a display/render reference for the panel, not a read the
        // host performs; resolve it now so a typo or an escape fails at the
        // facade instead of in the panel.
        let resolved = self.resolve_existing(path)?;
        let relative = self
            .workspace_relative(&resolved)
            .ok_or_else(|| outside_error(path))?;
        self.push_artifact(Artifact {
            id: id.to_owned(),
            title: title.map(str::to_owned),
            content: ArtifactContent::File(relative),
        })
    }
}
