use serde_json::{json, Value};
use skarn_protocol::{DecisionDto, ProtocolErrorDto};

use crate::cli_process::{looks_like_auth_error, sanitize_diagnostic_text};

use super::CodexAppServerSpec;

pub(super) fn sanitize_codex_model_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.starts_with('-')
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower == "default" {
        return None;
    }
    let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
    if leaf.starts_with("gpt")
        || leaf.starts_with("codex")
        || leaf.starts_with("o1")
        || leaf.starts_with("o3")
        || leaf.starts_with("o4")
        || leaf.starts_with("o5")
        || leaf.starts_with("computer-use")
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

/// Sanitize a Codex App Server `turn/start` `effort` override (non-empty token
/// advertised by `model/list` `supportedReasoningEfforts`, e.g. `low`, `high`,
/// `xhigh`, `max`, `ultra`, `persistent`).
pub(super) fn sanitize_codex_effort_arg(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 32 {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphanumeric() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_')) {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

pub(super) fn build_codex_turn_start_params(
    thread_id: &str,
    prompt: &str,
    approval_policy: &str,
    model_id: Option<&str>,
    reasoning_effort: Option<&str>,
) -> Value {
    let mut turn_params = json!({
        "threadId": thread_id,
        "input": [{ "type": "text", "text": prompt }],
        "approvalPolicy": approval_policy,
    });
    if let Some(obj) = turn_params.as_object_mut() {
        if let Some(model) = model_id.and_then(sanitize_codex_model_arg) {
            obj.insert("model".to_owned(), json!(model));
        }
        if let Some(effort) = reasoning_effort.and_then(sanitize_codex_effort_arg) {
            obj.insert("effort".to_owned(), json!(effort));
        }
    }
    turn_params
}

/// Map Skarn's permission mode onto Codex App Server `(approvalPolicy, sandbox)`.
pub fn codex_permission_params(mode: skarn_protocol::AgentModeDto) -> (&'static str, &'static str) {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => ("on-request", "read-only"),
        skarn_protocol::AgentModeDto::Review => ("on-request", "workspace-write"),
        skarn_protocol::AgentModeDto::Auto => ("on-request", "workspace-write"),
        skarn_protocol::AgentModeDto::Autopilot => ("never", "danger-full-access"),
    }
}

pub(super) fn effective_codex_mode(
    live: &std::sync::atomic::AtomicU8,
    _fallback: skarn_protocol::AgentModeDto,
) -> skarn_protocol::AgentModeDto {
    let raw = live.load(std::sync::atomic::Ordering::Acquire);
    match skarn_ai::decode_permission_mode(raw) {
        skarn_decision::PermissionMode::ReadOnly => skarn_protocol::AgentModeDto::ReadOnly,
        skarn_decision::PermissionMode::Review => skarn_protocol::AgentModeDto::Review,
        skarn_decision::PermissionMode::Auto => skarn_protocol::AgentModeDto::Auto,
        skarn_decision::PermissionMode::Autopilot => skarn_protocol::AgentModeDto::Autopilot,
    }
}

pub(super) fn codex_error_dto(
    spec: &CodexAppServerSpec,
    code: i64,
    message: &str,
) -> ProtocolErrorDto {
    let is_auth = code == -32000 || code == -32001 || looks_like_auth_error(message);
    ProtocolErrorDto {
        code: if is_auth {
            "codex_auth_required".into()
        } else {
            "codex_turn_failed".into()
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

/// Format the JSON-RPC response payload for a Codex approval request.
pub fn codex_approval_decision_payload(decision: DecisionDto) -> Value {
    let decision_str = match decision {
        DecisionDto::Approve | DecisionDto::Answer => "accept",
        DecisionDto::ApproveAllThisTurn => "acceptForSession",
        DecisionDto::Deny | DecisionDto::Revise => "decline",
        DecisionDto::Stop => "cancel",
    };
    json!({ "decision": decision_str })
}

/// Insert clean paragraph breaks when Codex emits distinct `agentMessage`
/// items (or resumes prose after tool execution) inside one turn so replies
/// never fuse sentences together like `"PDFs.I found..."`.
pub(super) fn separator_between_codex_messages(
    existing: &str,
    next: &str,
    new_item: bool,
) -> &'static str {
    if !new_item || existing.trim().is_empty() || next.is_empty() {
        return "";
    }
    if existing.ends_with("\n\n") || next.starts_with('\n') {
        ""
    } else if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    }
}

/// Normalized events parsed from Codex App Server notifications.
#[derive(Debug, Clone, PartialEq)]
pub enum CodexEvent {
    AgentDelta {
        item_id: Option<String>,
        text: String,
    },
    AgentMessageCompleted {
        item_id: Option<String>,
        text: String,
    },
    Thinking,
    ToolStarted {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolCompleted {
        call_id: String,
        summary: String,
        is_err: bool,
    },
    TurnCompleted {
        status: String,
        error_message: Option<String>,
    },
    Error {
        message: String,
    },
    RateLimitsUpdated(Value),
    Ignore,
}

/// Parse a server-initiated Codex approval request (`item/commandExecution/requestApproval`
/// or `item/fileChange/requestApproval`) into `(tool_name, path_or_command, diff_or_input)`.
pub fn parse_codex_approval_request(
    method: &str,
    params: &Value,
) -> Option<(String, String, Option<String>)> {
    match method {
        "item/commandExecution/requestApproval" => {
            let cmd = params
                .get("command")
                .and_then(Value::as_str)
                .or_else(|| params.get("reason").and_then(Value::as_str))
                .unwrap_or("Command execution")
                .to_owned();
            let reason = params
                .get("reason")
                .and_then(Value::as_str)
                .map(str::to_owned);
            Some(("codex.command".to_owned(), cmd, reason))
        }
        "item/fileChange/requestApproval" => {
            let target = params
                .get("reason")
                .and_then(Value::as_str)
                .or_else(|| params.get("grantRoot").and_then(Value::as_str))
                .unwrap_or("File modification")
                .to_owned();
            let detail = params.get("changes").map(Value::to_string);
            Some(("codex.file_change".to_owned(), target, detail))
        }
        _ => None,
    }
}

/// Parse a Codex App Server notification into a normalized [`CodexEvent`].
pub fn parse_codex_notification(method: &str, params: &Value) -> CodexEvent {
    match method {
        "item/agentMessage/delta" => {
            let text = params
                .get("delta")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let item_id = params
                .get("itemId")
                .and_then(Value::as_str)
                .map(str::to_owned);
            CodexEvent::AgentDelta { item_id, text }
        }
        "item/reasoning/textDelta" | "item/reasoning/summaryTextDelta" => CodexEvent::Thinking,
        "item/started" => {
            let Some(item) = params.get("item").and_then(Value::as_object) else {
                return CodexEvent::Ignore;
            };
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            let call_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("codex-item")
                .to_owned();
            match item_type {
                "commandExecution" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: "codex.command".to_owned(),
                    args_json: json!({
                        "command": item.get("command").cloned().unwrap_or(Value::Null)
                    })
                    .to_string(),
                },
                "fileChange" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: "codex.file_change".to_owned(),
                    args_json: item
                        .get("changes")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "{}".to_owned()),
                },
                "mcpToolCall" => CodexEvent::ToolStarted {
                    call_id,
                    tool_name: item
                        .get("tool")
                        .and_then(Value::as_str)
                        .unwrap_or("codex.mcp_tool")
                        .to_owned(),
                    args_json: item
                        .get("arguments")
                        .map(Value::to_string)
                        .unwrap_or_else(|| "{}".to_owned()),
                },
                "reasoning" => CodexEvent::Thinking,
                _ => CodexEvent::Ignore,
            }
        }
        "item/completed" => {
            let Some(item) = params.get("item").and_then(Value::as_object) else {
                return CodexEvent::Ignore;
            };
            let item_type = item.get("type").and_then(Value::as_str).unwrap_or("");
            let call_id = item
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or("codex-item")
                .to_owned();
            match item_type {
                "agentMessage" => {
                    let text = item
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    CodexEvent::AgentMessageCompleted {
                        item_id: Some(call_id),
                        text,
                    }
                }
                "commandExecution" | "fileChange" | "mcpToolCall" => {
                    let status = item.get("status").and_then(Value::as_str).unwrap_or("");
                    let exit_code = item.get("exitCode").and_then(Value::as_i64);
                    let is_err = matches!(status, "failed" | "declined" | "error")
                        || exit_code.is_some_and(|c| c != 0);
                    let summary = item
                        .get("aggregatedOutput")
                        .or_else(|| item.get("output"))
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            if status.is_empty() {
                                "completed".to_owned()
                            } else {
                                status.to_owned()
                            }
                        });
                    CodexEvent::ToolCompleted {
                        call_id,
                        summary,
                        is_err,
                    }
                }
                _ => CodexEvent::Ignore,
            }
        }
        "turn/completed" => {
            let turn = params.get("turn").unwrap_or(params);
            let status = turn
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("completed")
                .to_owned();
            let error_message = turn
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .map(str::to_owned);
            CodexEvent::TurnCompleted {
                status,
                error_message,
            }
        }
        "account/rateLimits/updated" => CodexEvent::RateLimitsUpdated(params.clone()),
        "error" => {
            let message = params
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .or_else(|| params.get("message").and_then(Value::as_str))
                .unwrap_or("Codex reported an error.")
                .to_owned();
            CodexEvent::Error { message }
        }
        _ => CodexEvent::Ignore,
    }
}
