//! ACP swarm worker tracking and mtime-cached `plan.json` parsing.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use skarn_protocol::{
    FrontendEvent, RequestId, SessionId, SubagentActivityDto, SubagentPolicyDto, SubagentRunState,
    SubagentTerminalStatus,
};
use uuid::Uuid;

use crate::cli_process::sanitize_diagnostic_text;
use crate::events::{RuntimeEvent, SwarmWorkerMeta};

/// Split an ACP `toolCallId` formatted as `<worker_conversation_id>:<tool_call_id>`.
///
/// Only accepts a UUID or a worker/conversation-style identifier prefix (length 12..=64,
/// ASCII `[A-Za-z0-9_-]`, containing at least one digit) with a non-empty remainder so
/// ordinary tool IDs and namespaced tools (e.g. `mcp:read_file`, `http://...`) remain
/// attributed to the coordinator (`None`).
pub fn split_worker_tool_call_id(raw_id: &str) -> (Option<String>, String) {
    let Some((prefix, rest)) = raw_id.split_once(':') else {
        return (None, raw_id.to_owned());
    };
    let prefix = prefix.trim();
    let rest = rest.trim();
    if prefix.is_empty() || rest.is_empty() || rest.starts_with("//") {
        return (None, raw_id.to_owned());
    }
    let looks_like_uuid = Uuid::parse_str(prefix).is_ok();
    let looks_like_worker_id = (12..=64).contains(&prefix.len())
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && prefix.bytes().any(|b| b.is_ascii_digit());
    if looks_like_uuid || looks_like_worker_id {
        (Some(prefix.to_owned()), rest.to_owned())
    } else {
        (None, raw_id.to_owned())
    }
}

/// Returns `true` for coordinator swarm coordination tools (`swarm`, `read_board`,
/// `post_message`, `swarm_wait`), optionally prefixed by a tool namespace (`ns:tool` / `ns.tool`).
pub fn is_swarm_coordination_tool(tool_name: &str) -> bool {
    let trimmed = tool_name.trim();
    let leaf = trimmed
        .rsplit([':', '.', '/'])
        .next()
        .unwrap_or(trimmed)
        .trim();
    matches!(
        leaf.to_ascii_lowercase().as_str(),
        "swarm" | "read_board" | "post_message" | "swarm_wait"
    )
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlanGoal {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub line: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlanThread {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub goal: Option<String>,
    #[serde(default)]
    pub tasks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub struct AcpSwarmPlan {
    #[serde(default)]
    pub goal: Option<AcpSwarmPlanGoal>,
    #[serde(default)]
    pub tasks: BTreeMap<String, String>,
    #[serde(default)]
    pub threads: Vec<AcpSwarmPlanThread>,
}

/// Fail-soft, tolerant parser for ACP swarm `plan.json` files.
/// Never panics and tolerates missing, partial, or differently typed fields.
pub fn parse_acp_swarm_plan(raw: &str) -> Option<AcpSwarmPlan> {
    let value: Value = serde_json::from_str(raw).ok()?;
    let obj = value.as_object()?;
    let goal = obj.get("goal").and_then(|g| {
        let gobj = g.as_object()?;
        let title = gobj
            .get("title")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let line = gobj
            .get("line")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        (title.is_some() || line.is_some()).then_some(AcpSwarmPlanGoal { title, line })
    });
    let mut tasks = BTreeMap::new();
    if let Some(tobj) = obj.get("tasks").and_then(Value::as_object) {
        for (k, v) in tobj {
            let key = k.trim();
            if key.is_empty() {
                continue;
            }
            let desc = v
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            if let Some(desc) = desc {
                tasks.insert(key.to_owned(), desc);
            }
        }
    }
    let mut threads = Vec::new();
    if let Some(arr) = obj.get("threads").and_then(Value::as_array) {
        for item in arr {
            let Some(th) = item.as_object() else {
                continue;
            };
            let id = th
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let title = th
                .get("title")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let thread_goal = th
                .get("goal")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let thread_tasks = th
                .get("tasks")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|t| {
                            t.as_str()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned)
                                .or_else(|| {
                                    t.as_object()
                                        .and_then(|o| o.get("title").or_else(|| o.get("name")))
                                        .and_then(Value::as_str)
                                        .map(str::trim)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_owned)
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            threads.push(AcpSwarmPlanThread {
                id,
                title,
                goal: thread_goal,
                tasks: thread_tasks,
            });
        }
    }
    if goal.is_none() && tasks.is_empty() && threads.is_empty() {
        return None;
    }
    Some(AcpSwarmPlan {
        goal,
        tasks,
        threads,
    })
}

/// Build the fail-soft path `<isolated_app_data>/brain/<acp_session_id>/.system_generated/swarm/plan.json`,
/// returning `None` if `acp_session_id` is empty or contains path separators / traversal.
pub fn acp_swarm_plan_path(isolated_app_data: &Path, acp_session_id: &str) -> Option<PathBuf> {
    let sid = acp_session_id.trim();
    if sid.is_empty()
        || sid.contains('/')
        || sid.contains('\\')
        || sid.contains("..")
        || sid.contains('\0')
    {
        return None;
    }
    Some(
        isolated_app_data
            .join("brain")
            .join(sid)
            .join(".system_generated")
            .join("swarm")
            .join("plan.json"),
    )
}

/// Event-driven mtime-cached reader for `plan.json` (zero background polling).
#[derive(Default)]
pub struct AcpSwarmPlanCache {
    last_mtime: Option<SystemTime>,
    last_len: Option<u64>,
    cached: Option<AcpSwarmPlan>,
}

impl AcpSwarmPlanCache {
    /// Returns `(current_plan, did_change)`.
    pub fn load_if_changed(&mut self, path: &Path) -> (Option<&AcpSwarmPlan>, bool) {
        let Ok(meta) = std::fs::metadata(path) else {
            return (self.cached.as_ref(), false);
        };
        let mtime = meta.modified().ok();
        let len = Some(meta.len());
        if mtime.is_some() && mtime == self.last_mtime && len == self.last_len {
            return (self.cached.as_ref(), false);
        }
        let Ok(raw) = std::fs::read_to_string(path) else {
            return (self.cached.as_ref(), false);
        };
        self.last_mtime = mtime;
        self.last_len = len;
        let next = parse_acp_swarm_plan(&raw);
        let changed = next != self.cached;
        if next.is_some() {
            self.cached = next;
        }
        (self.cached.as_ref(), changed && self.cached.is_some())
    }
}

struct AcpWorkerState {
    ordinal: usize,
    title: String,
    task_preview: Option<String>,
    task_count: usize,
    steps: u32,
    active_tool: Option<String>,
    summary_line: Option<String>,
    started_at_ms: u64,
    settled: bool,
}

/// Tracks ACP swarm workers within a single coordinator turn and projects them into
/// Skarn's existing `RuntimeEvent::Subagent*` + `SwarmPlanUpdated` pipeline.
pub(crate) struct AcpSwarmTracker {
    parent_session_id: SessionId,
    plan_path: Option<PathBuf>,
    plan_cache: AcpSwarmPlanCache,
    workers: BTreeMap<String, AcpWorkerState>,
    order: Vec<String>,
}

impl AcpSwarmTracker {
    pub(crate) fn new(
        parent_session_id: SessionId,
        isolated_app_data: Option<PathBuf>,
        acp_session_id: String,
    ) -> Self {
        let plan_path = isolated_app_data
            .as_deref()
            .and_then(|dir| acp_swarm_plan_path(dir, &acp_session_id));
        Self {
            parent_session_id,
            plan_path,
            plan_cache: AcpSwarmPlanCache::default(),
            workers: BTreeMap::new(),
            order: Vec::new(),
        }
    }

    fn worker_meta_from_plan(plan: &AcpSwarmPlan, worker_id: &str) -> Option<SwarmWorkerMeta> {
        let thread = plan
            .threads
            .iter()
            .find(|th| th.id.as_deref() == Some(worker_id))?;
        let title = thread.title.clone()?;
        let task_count = thread.tasks.len();
        let task_preview = thread
            .goal
            .clone()
            .or_else(|| thread.tasks.first().cloned())
            .or_else(|| {
                plan.tasks
                    .get(&title)
                    .cloned()
                    .or_else(|| plan.tasks.get(worker_id).cloned())
            });
        Some(SwarmWorkerMeta {
            id: worker_id.to_owned(),
            title,
            task_preview,
            task_count,
        })
    }

    fn refresh_plan(&mut self, log: &crate::state::EventLog) {
        let Some(path) = self.plan_path.clone() else {
            return;
        };
        let (plan_opt, changed) = self.plan_cache.load_if_changed(&path);
        let Some(plan) = plan_opt.cloned() else {
            return;
        };
        let mut updated_workers = Vec::new();
        for worker_id in &self.order {
            if let Some(meta) = Self::worker_meta_from_plan(&plan, worker_id) {
                if let Some(state) = self.workers.get_mut(worker_id) {
                    if state.title != meta.title
                        || state.task_preview != meta.task_preview
                        || state.task_count != meta.task_count
                    {
                        state.title = meta.title.clone();
                        state.task_preview = meta.task_preview.clone();
                        state.task_count = meta.task_count;
                    }
                }
                updated_workers.push(meta);
            }
        }
        // Also emit thread metadata for any plan.json threads not yet seen on the wire.
        for th in &plan.threads {
            let Some(tid) = th.id.as_deref() else {
                continue;
            };
            if updated_workers.iter().any(|w| w.id == tid) {
                continue;
            }
            if let Some(meta) = Self::worker_meta_from_plan(&plan, tid) {
                updated_workers.push(meta);
            }
        }
        if changed {
            let goal_title = plan.goal.as_ref().and_then(|g| g.title.clone());
            let goal_line = plan.goal.as_ref().and_then(|g| g.line.clone());
            log.emit_runtime_event(RuntimeEvent::SwarmPlanUpdated {
                parent_session_id: self.parent_session_id.clone(),
                goal_title,
                goal_line,
                workers: updated_workers,
            });
        }
    }

    fn ensure_worker(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
    ) -> &mut AcpWorkerState {
        if !self.workers.contains_key(worker_id) {
            let ordinal = self.order.len() + 1;
            let now_ms = skarn_ai::now_millis();
            let (title, task_preview, task_count) = self
                .plan_cache
                .cached
                .as_ref()
                .and_then(|plan| Self::worker_meta_from_plan(plan, worker_id))
                .map(|m| (m.title, m.task_preview, m.task_count))
                .unwrap_or_else(|| (format!("Worker {ordinal}"), None, 0));
            self.order.push(worker_id.to_owned());
            self.workers.insert(
                worker_id.to_owned(),
                AcpWorkerState {
                    ordinal,
                    title: title.clone(),
                    task_preview: task_preview.clone(),
                    task_count,
                    steps: 0,
                    active_tool: None,
                    summary_line: Some("Starting…".to_owned()),
                    started_at_ms: now_ms,
                    settled: false,
                },
            );
            log.emit_runtime_event(RuntimeEvent::SubagentStarted {
                id: worker_id.to_owned(),
                parent_session_id: self.parent_session_id.clone(),
                mission: title.clone(),
                policy: SubagentPolicyDto::ReadOnly,
                max_steps: 0,
                started_at_ms: now_ms,
            });
            if task_preview.is_some() || task_count > 0 {
                log.emit_runtime_event(RuntimeEvent::SwarmPlanUpdated {
                    parent_session_id: self.parent_session_id.clone(),
                    goal_title: self
                        .plan_cache
                        .cached
                        .as_ref()
                        .and_then(|p| p.goal.as_ref())
                        .and_then(|g| g.title.clone()),
                    goal_line: self
                        .plan_cache
                        .cached
                        .as_ref()
                        .and_then(|p| p.goal.as_ref())
                        .and_then(|g| g.line.clone()),
                    workers: vec![SwarmWorkerMeta {
                        id: worker_id.to_owned(),
                        title,
                        task_preview,
                        task_count,
                    }],
                });
            }
        }
        self.workers
            .get_mut(worker_id)
            .expect("worker just inserted")
    }

    pub(crate) fn on_swarm_coordination_tool(&mut self, log: &crate::state::EventLog) {
        self.refresh_plan(log);
    }

    pub(crate) fn on_tool_call(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        call_id: &str,
        tool_name: &str,
        args_json: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let ticker = skarn_ai::format_tool_activity_ticker(tool_name, args_json);
        let state = self.ensure_worker(log, worker_id);
        state.steps = state.steps.saturating_add(1);
        state.active_tool = Some(tool_name.to_owned());
        state.summary_line = Some(ticker.clone());
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        let steps = state.steps;
        log.record_session(
            FrontendEvent::SubagentActivity(SubagentActivityDto::ToolCallStarted {
                child_id: worker_id.to_owned(),
                parent_session_id: parent_session_id.clone(),
                call_id: call_id.to_owned(),
                tool_name: tool_name.to_owned(),
                args_json: args_json.to_owned(),
            }),
            RequestId::new(worker_id.to_owned()).ok(),
            parent_session_id.clone(),
        );
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool: Some(tool_name.to_owned()),
            summary_line: Some(ticker),
            elapsed_ms,
        });
    }

    pub(crate) fn on_tool_call_update(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        call_id: &str,
        status: &str,
        summary: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let is_terminal = matches!(status, "completed" | "failed" | "error");
        let is_err = matches!(status, "failed" | "error");
        let clean = sanitize_diagnostic_text(summary);
        let state = self.ensure_worker(log, worker_id);
        let steps = state.steps;
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        if is_terminal {
            state.active_tool = None;
            if !clean.trim().is_empty() {
                state.summary_line = Some(clean.clone());
            }
            log.record_session(
                FrontendEvent::SubagentActivity(SubagentActivityDto::ToolResult {
                    child_id: worker_id.to_owned(),
                    parent_session_id: parent_session_id.clone(),
                    call_id: call_id.to_owned(),
                    result_summary: clean.clone(),
                    is_err,
                }),
                RequestId::new(worker_id.to_owned()).ok(),
                parent_session_id.clone(),
            );
            log.emit_runtime_event(RuntimeEvent::SubagentProgress {
                id: worker_id.to_owned(),
                parent_session_id,
                step: steps,
                max_steps: 0,
                active_tool: None,
                summary_line: (!clean.trim().is_empty()).then_some(clean),
                elapsed_ms,
            });
        } else {
            let line = if clean.trim().is_empty() {
                None
            } else {
                state.summary_line = Some(clean.clone());
                Some(clean)
            };
            log.emit_runtime_event(RuntimeEvent::SubagentProgress {
                id: worker_id.to_owned(),
                parent_session_id,
                step: steps,
                max_steps: 0,
                active_tool: state.active_tool.clone(),
                summary_line: line,
                elapsed_ms,
            });
        }
    }

    pub(crate) fn on_permission_requested(
        &mut self,
        log: &crate::state::EventLog,
        worker_id: &str,
        tool_name: &str,
    ) {
        self.refresh_plan(log);
        let parent_session_id = self.parent_session_id.clone();
        let state = self.ensure_worker(log, worker_id);
        state.active_tool = Some(tool_name.to_owned());
        state.summary_line = Some("Waiting approval".to_owned());
        let steps = state.steps;
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        log.record_session(
            FrontendEvent::SubagentActivity(SubagentActivityDto::StateChanged {
                child_id: worker_id.to_owned(),
                parent_session_id: parent_session_id.clone(),
                state: SubagentRunState::AwaitingApproval,
                tool_name: Some(tool_name.to_owned()),
            }),
            RequestId::new(worker_id.to_owned()).ok(),
            parent_session_id.clone(),
        );
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool: Some(tool_name.to_owned()),
            summary_line: Some("Waiting approval".to_owned()),
            elapsed_ms,
        });
    }

    pub(crate) fn on_permission_resolved(&mut self, log: &crate::state::EventLog, worker_id: &str) {
        let Some(state) = self.workers.get_mut(worker_id) else {
            return;
        };
        if state.settled {
            return;
        }
        let next_line = state
            .active_tool
            .as_deref()
            .map(|t| format!("Running {t}"))
            .unwrap_or_else(|| "Running…".to_owned());
        state.summary_line = Some(next_line.clone());
        let steps = state.steps;
        let active_tool = state.active_tool.clone();
        let elapsed_ms = skarn_ai::now_millis().saturating_sub(state.started_at_ms);
        let parent_session_id = self.parent_session_id.clone();
        log.emit_runtime_event(RuntimeEvent::SubagentProgress {
            id: worker_id.to_owned(),
            parent_session_id,
            step: steps,
            max_steps: 0,
            active_tool,
            summary_line: Some(next_line),
            elapsed_ms,
        });
    }

    pub(crate) fn settle_all(
        &mut self,
        log: &crate::state::EventLog,
        status: SubagentTerminalStatus,
        summary: &str,
    ) {
        if self.order.is_empty() {
            return;
        }
        let now_ms = skarn_ai::now_millis();
        for worker_id in self.order.clone() {
            let Some(state) = self.workers.get_mut(&worker_id) else {
                continue;
            };
            if state.settled {
                continue;
            }
            state.settled = true;
            state.active_tool = None;
            let elapsed_ms = now_ms.saturating_sub(state.started_at_ms);
            let final_summary = state
                .summary_line
                .clone()
                .filter(|s| !s.trim().is_empty() && s != "Waiting approval" && s != "Starting…")
                .unwrap_or_else(|| summary.to_owned());
            let _ = state.ordinal;
            log.emit_runtime_event(RuntimeEvent::SubagentFinished {
                id: worker_id,
                parent_session_id: self.parent_session_id.clone(),
                status,
                steps_used: state.steps,
                max_steps: 0,
                elapsed_ms,
                summary: final_summary,
            });
        }
    }
}
