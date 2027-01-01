//! ACP v1 JSON-RPC protocol types, parsers, error mapping, and `session/update` dispatch.

use std::collections::BTreeSet;

use serde_json::{json, Value};
use skarn_protocol::{
    AgentPhase, AgentStateDto, ChatDeltaDto, DecisionDto, FrontendEvent, MessageId, PlaneKind,
    PlaneSlashCommand, ProtocolErrorDto, ToolCallStartedDto, ToolResultDto,
};
use uuid::Uuid;

use crate::cli_process::{looks_like_auth_error, sanitize_diagnostic_text};

use super::session::record_available_commands_update;
use super::swarm::{is_swarm_coordination_tool, split_worker_tool_call_id, AcpSwarmTracker};
use super::turn::AcpTurnCtx;
use super::AcpPlaneSpec;

/// Option offered by an ACP `session/request_permission` prompt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpPermissionOption {
    pub option_id: String,
    pub name: String,
    pub kind: String,
}

pub(super) fn sanitize_acp_model_arg(kind: PlaneKind, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.contains('/')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "default" {
        return None;
    }
    match kind {
        PlaneKind::AntigravityAcp => {
            if lower.starts_with("gemini") || lower.starts_with("claude") {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
        PlaneKind::GeminiCliAcp => {
            if lower.starts_with("gemini") {
                Some(trimmed.to_owned())
            } else {
                None
            }
        }
        _ => Some(trimmed.to_owned()),
    }
}

/// Map an ACP JSON-RPC error into a clear, non-panicking [`ProtocolErrorDto`].
/// Code `-32000` (authentication required) returns actionable native login guidance.
pub fn acp_error_dto(spec: &AcpPlaneSpec, code: i64, message: &str) -> ProtocolErrorDto {
    let is_auth = code == -32000 || looks_like_auth_error(message);
    ProtocolErrorDto {
        code: if is_auth {
            "acp_auth_required".into()
        } else {
            "acp_turn_failed".into()
        },
        message: if is_auth {
            spec.auth_guidance.clone()
        } else {
            sanitize_diagnostic_text(message)
        },
        retryable: false,
        is_auth_error: is_auth,
        http_status: None,
    }
}

/// Build the ACP v1 JSON-RPC response payload for `session/request_permission`.
pub fn build_acp_permission_response(
    options: &[AcpPermissionOption],
    decision: DecisionDto,
) -> Value {
    match decision {
        DecisionDto::Approve | DecisionDto::Answer => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "allow_once")
                .or_else(|| options.iter().find(|o| o.kind.starts_with("allow")))
                .or_else(|| options.first());
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::ApproveAllThisTurn => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "allow_always")
                .or_else(|| options.iter().find(|o| o.kind == "allow_once"))
                .or_else(|| options.iter().find(|o| o.kind.starts_with("allow")))
                .or_else(|| options.first());
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::Deny | DecisionDto::Revise => {
            let chosen = options
                .iter()
                .find(|o| o.kind == "reject_once")
                .or_else(|| options.iter().find(|o| o.kind.starts_with("reject")));
            match chosen {
                Some(opt) => json!({
                    "outcome": { "outcome": "selected", "optionId": opt.option_id }
                }),
                None => json!({ "outcome": { "outcome": "cancelled" } }),
            }
        }
        DecisionDto::Stop => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// Normalized ACP v1 `session/update` notification variants.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpUpdateEvent {
    MessageChunk(String),
    ThoughtChunk,
    ToolCall {
        call_id: String,
        subagent_id: Option<String>,
        tool_name: String,
        args_json: String,
    },
    ToolCallUpdate {
        call_id: String,
        subagent_id: Option<String>,
        status: String,
        summary: String,
    },
    AvailableCommands(Vec<PlaneSlashCommand>),
    Ignore,
}

/// Parse an ACP v1 `session/update` notification payload. Unknown variants return `Ignore`.
pub fn parse_acp_session_update(params: &Value) -> AcpUpdateEvent {
    let update = params.get("update").unwrap_or(params);
    let kind = update
        .get("sessionUpdate")
        .and_then(Value::as_str)
        .unwrap_or("");
    match kind {
        "available_commands_update" => {
            match crate::plane_discovery::parse_available_commands_update(params) {
                Some(cmds) => AcpUpdateEvent::AvailableCommands(cmds),
                None => AcpUpdateEvent::Ignore,
            }
        }
        "agent_message_chunk" => {
            let text = update
                .get("content")
                .and_then(|c| c.as_str().or_else(|| c.get("text").and_then(Value::as_str)))
                .unwrap_or_default()
                .to_owned();
            AcpUpdateEvent::MessageChunk(text)
        }
        "agent_thought_chunk" => AcpUpdateEvent::ThoughtChunk,
        "tool_call" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let (subagent_id, _) = split_worker_tool_call_id(&call_id);
            let tool_name = update
                .get("title")
                .or_else(|| update.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("acp.tool")
                .to_owned();
            let args_json = update
                .get("rawInput")
                .map(Value::to_string)
                .unwrap_or_else(|| "{}".to_owned());
            AcpUpdateEvent::ToolCall {
                call_id,
                subagent_id,
                tool_name,
                args_json,
            }
        }
        "tool_call_update" => {
            let call_id = update
                .get("toolCallId")
                .and_then(Value::as_str)
                .unwrap_or("acp-tool")
                .to_owned();
            let (subagent_id, _) = split_worker_tool_call_id(&call_id);
            let status = update
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("in_progress")
                .to_owned();
            let summary = update
                .get("rawOutput")
                .map(|v| {
                    v.as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string())
                })
                .or_else(|| {
                    update.get("content").and_then(Value::as_array).map(|arr| {
                        arr.iter()
                            .filter_map(|item| {
                                item.get("content")
                                    .and_then(|c| c.get("text"))
                                    .and_then(Value::as_str)
                                    .or_else(|| item.get("text").and_then(Value::as_str))
                            })
                            .collect::<Vec<_>>()
                            .join("\n")
                    })
                })
                .unwrap_or_else(|| status.clone());
            AcpUpdateEvent::ToolCallUpdate {
                call_id,
                subagent_id,
                status,
                summary,
            }
        }
        _ => AcpUpdateEvent::Ignore,
    }
}

/// Parse an ACP v1 `session/request_permission` request into
/// `(tool_name, path_or_command, diff_or_input, options, subagent_id)`.
pub fn parse_acp_permission_request(
    params: &Value,
) -> (
    String,
    String,
    Option<String>,
    Vec<AcpPermissionOption>,
    Option<String>,
) {
    let tool = params.get("toolCall");
    let raw_call_id = tool
        .and_then(|t| t.get("toolCallId"))
        .or_else(|| params.get("toolCallId"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let (subagent_id, _) = split_worker_tool_call_id(raw_call_id);
    let tool_name = tool
        .and_then(|t| t.get("kind").or_else(|| t.get("title")))
        .and_then(Value::as_str)
        .unwrap_or("acp.permission")
        .to_owned();
    let path_or_command = tool
        .and_then(|t| t.get("title"))
        .and_then(Value::as_str)
        .unwrap_or("Permission requested")
        .to_owned();
    let diff_or_input = tool.and_then(|t| t.get("rawInput")).map(Value::to_string);
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|opt| {
                    let option_id = opt.get("optionId")?.as_str()?.to_owned();
                    let name = opt
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(&option_id)
                        .to_owned();
                    let kind = opt
                        .get("kind")
                        .and_then(Value::as_str)
                        .unwrap_or("allow_once")
                        .to_owned();
                    Some(AcpPermissionOption {
                        option_id,
                        name,
                        kind,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    (
        tool_name,
        path_or_command,
        diff_or_input,
        options,
        subagent_id,
    )
}

pub(super) struct TurnStreamState {
    pub(super) message_id: MessageId,
    pub(super) seq: u64,
    pub(super) streamed_text: String,
    pub(super) last_non_empty_segment: Option<(MessageId, String)>,
    pub(super) started_tools: BTreeSet<String>,
    pub(super) num_tools: u32,
    pub(super) swarm_tracker: AcpSwarmTracker,
}

pub(super) fn handle_session_update(ctx: &AcpTurnCtx, params: &Value, state: &mut TurnStreamState) {
    match parse_acp_session_update(params) {
        AcpUpdateEvent::MessageChunk(text) => {
            if !text.is_empty() {
                state.streamed_text.push_str(&text);
                state.seq += 1;
                ctx.log.record_session(
                    FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        message_id: state.message_id.clone(),
                        sequence: state.seq,
                        text,
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
            }
        }
        AcpUpdateEvent::ThoughtChunk => {
            ctx.log.record_session(
                FrontendEvent::AgentStateChanged(AgentStateDto {
                    request_id: ctx.request_id.clone(),
                    session_id: ctx.session_id.clone(),
                    turn_id: ctx.turn_id.clone(),
                    state: AgentPhase::Thinking,
                    tool_name: None,
                }),
                Some(ctx.request_id.clone()),
                ctx.session_id.clone(),
            );
        }
        AcpUpdateEvent::ToolCall {
            call_id,
            subagent_id,
            tool_name,
            args_json,
        } => {
            if state.started_tools.insert(call_id.clone()) {
                // Rotate message_id when a tool call arrives after
                // visible prose so mid-turn progress updates stay
                // inside the work drawer as InterimNarration rather
                // than concatenating into the final summary.
                if !state.streamed_text.trim().is_empty() {
                    state.last_non_empty_segment = Some((
                        state.message_id.clone(),
                        std::mem::take(&mut state.streamed_text),
                    ));
                    state.message_id =
                        MessageId::new(format!("msg-{}", Uuid::new_v4())).expect("uuid msg id");
                    state.seq = 0;
                }
                state.num_tools = state.num_tools.saturating_add(1);
                if let Some(worker_id) = subagent_id.as_deref() {
                    state
                        .swarm_tracker
                        .on_tool_call(&ctx.log, worker_id, &call_id, &tool_name, &args_json);
                } else if is_swarm_coordination_tool(&tool_name) {
                    state.swarm_tracker.on_swarm_coordination_tool(&ctx.log);
                }
                ctx.log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        state: AgentPhase::RunningTool,
                        tool_name: Some(tool_name.clone()),
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
                ctx.log.record_session(
                    FrontendEvent::ToolCallStarted(ToolCallStartedDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        call_id,
                        tool_name,
                        args_json,
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
            }
        }
        AcpUpdateEvent::ToolCallUpdate {
            call_id,
            subagent_id,
            status,
            summary,
        } => {
            let is_terminal = matches!(
                status.as_str(),
                "completed" | "failed" | "error" | "cancelled" | "canceled"
            );
            if let Some(worker_id) = subagent_id.as_deref() {
                state
                    .swarm_tracker
                    .on_tool_call_update(&ctx.log, worker_id, &call_id, &status, &summary);
            }
            if is_terminal {
                ctx.log.record_session(
                    FrontendEvent::ToolResult(ToolResultDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        call_id,
                        result_summary: sanitize_diagnostic_text(&summary),
                        is_err: matches!(
                            status.as_str(),
                            "failed" | "error" | "cancelled" | "canceled"
                        ),
                        policy_blocked: false,
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
            } else {
                ctx.log.record_session(
                    FrontendEvent::AgentStateChanged(AgentStateDto {
                        request_id: ctx.request_id.clone(),
                        session_id: ctx.session_id.clone(),
                        turn_id: ctx.turn_id.clone(),
                        state: AgentPhase::RunningTool,
                        tool_name: None,
                    }),
                    Some(ctx.request_id.clone()),
                    ctx.session_id.clone(),
                );
            }
        }
        AcpUpdateEvent::AvailableCommands(cmds) => {
            record_available_commands_update(&ctx.shared, &ctx.spec.id, cmds);
        }
        AcpUpdateEvent::Ignore => {}
    }
}
