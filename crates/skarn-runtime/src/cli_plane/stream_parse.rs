//! Normalized parser for Claude Agent `stream-json` NDJSON lines.

use serde_json::Value;
use skarn_protocol::{PlaneId, PlaneUsageSnapshotDto};

use crate::plane_usage::now_epoch_secs;

use super::usage::parse_claude_rate_limit_event;

/// Normalized events extracted from one Claude Agent `stream-json` NDJSON line.
#[derive(Debug, Clone, PartialEq)]
pub enum ClaudeStreamEvent {
    Model(String),
    Thinking,
    TextDelta(String),
    AssistantText(String),
    ToolStarted {
        call_id: String,
        tool_name: String,
        args_json: String,
    },
    ToolFinished {
        call_id: String,
        summary: String,
        is_err: bool,
    },
    ResultOk {
        final_text: Option<String>,
        tokens: u64,
        cost: f64,
    },
    ResultError {
        message: String,
    },
    RateLimit(PlaneUsageSnapshotDto),
}

/// Parse one NDJSON line emitted by `claude -p --output-format stream-json --verbose --include-partial-messages`.
/// Unknown future event types and malformed lines return an empty `Vec`.
pub fn parse_claude_stream_line(line: &str) -> Vec<ClaudeStreamEvent> {
    let Ok(val) = serde_json::from_str::<Value>(line) else {
        return Vec::new();
    };
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    let Some(kind) = obj.get("type").and_then(Value::as_str) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    match kind {
        "system" => {
            if let Some(model) = obj
                .get("model")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                out.push(ClaudeStreamEvent::Model(model.to_owned()));
            }
        }
        "stream_event" => {
            if let Some(ev) = obj.get("event").and_then(Value::as_object) {
                match ev.get("type").and_then(Value::as_str) {
                    Some("content_block_delta") => {
                        if let Some(delta) = ev.get("delta").and_then(Value::as_object) {
                            match delta.get("type").and_then(Value::as_str) {
                                Some("text_delta") => {
                                    if let Some(text) = delta.get("text").and_then(Value::as_str) {
                                        out.push(ClaudeStreamEvent::TextDelta(text.to_owned()));
                                    }
                                }
                                Some("thinking_delta") => {
                                    out.push(ClaudeStreamEvent::Thinking);
                                }
                                _ => {}
                            }
                        }
                    }
                    Some("content_block_start") => {
                        if let Some(block) = ev.get("content_block").and_then(Value::as_object) {
                            if block.get("type").and_then(Value::as_str) == Some("tool_use") {
                                let call_id = block
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool-call")
                                    .to_owned();
                                let tool_name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_owned();
                                let args_json = block
                                    .get("input")
                                    .map(Value::to_string)
                                    .unwrap_or_else(|| "{}".to_owned());
                                out.push(ClaudeStreamEvent::ToolStarted {
                                    call_id,
                                    tool_name,
                                    args_json,
                                });
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        "assistant" => {
            if let Some(msg) = obj.get("message").and_then(Value::as_object) {
                if let Some(model) = msg
                    .get("model")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    out.push(ClaudeStreamEvent::Model(model.to_owned()));
                }
                if let Some(content) = msg.get("content").and_then(Value::as_array) {
                    for block in content {
                        let Some(b) = block.as_object() else {
                            continue;
                        };
                        match b.get("type").and_then(Value::as_str) {
                            Some("text") => {
                                if let Some(text) = b.get("text").and_then(Value::as_str) {
                                    out.push(ClaudeStreamEvent::AssistantText(text.to_owned()));
                                }
                            }
                            Some("thinking") => {
                                out.push(ClaudeStreamEvent::Thinking);
                            }
                            Some("tool_use") => {
                                let call_id = b
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool-call")
                                    .to_owned();
                                let tool_name = b
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_owned();
                                let args_json = b
                                    .get("input")
                                    .map(Value::to_string)
                                    .unwrap_or_else(|| "{}".to_owned());
                                out.push(ClaudeStreamEvent::ToolStarted {
                                    call_id,
                                    tool_name,
                                    args_json,
                                });
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        "user" => {
            if let Some(content) = obj
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
            {
                for block in content {
                    let Some(b) = block.as_object() else {
                        continue;
                    };
                    if b.get("type").and_then(Value::as_str) == Some("tool_result") {
                        let call_id = b
                            .get("tool_use_id")
                            .and_then(Value::as_str)
                            .unwrap_or("tool-call")
                            .to_owned();
                        let is_err = b.get("is_error").and_then(Value::as_bool).unwrap_or(false);
                        let summary = extract_tool_result_text(b.get("content"));
                        out.push(ClaudeStreamEvent::ToolFinished {
                            call_id,
                            summary,
                            is_err,
                        });
                    }
                }
            }
        }
        "result" => {
            // Compliance invariant: always inspect `is_error == true` even when
            // `subtype == "success"`.
            let is_error = obj
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let subtype = obj.get("subtype").and_then(Value::as_str).unwrap_or("");
            if is_error || subtype.starts_with("error") {
                let message = obj
                    .get("result")
                    .and_then(Value::as_str)
                    .or_else(|| obj.get("error").and_then(Value::as_str))
                    .or_else(|| {
                        obj.get("errors")
                            .and_then(Value::as_array)
                            .and_then(|arr| arr.first())
                            .and_then(Value::as_str)
                    })
                    .unwrap_or("Claude Agent turn failed.")
                    .to_owned();
                out.push(ClaudeStreamEvent::ResultError { message });
            } else {
                let final_text = obj.get("result").and_then(Value::as_str).map(str::to_owned);
                let usage = obj.get("usage").and_then(Value::as_object);
                let input_tok = usage
                    .and_then(|u| u.get("input_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let output_tok = usage
                    .and_then(|u| u.get("output_tokens"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let cost = obj
                    .get("total_cost_usd")
                    .or_else(|| obj.get("cost_usd"))
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0);
                out.push(ClaudeStreamEvent::ResultOk {
                    final_text,
                    tokens: input_tok.saturating_add(output_tok),
                    cost,
                });
            }
        }
        "rate_limit_event" => {
            if let Some(snapshot) =
                parse_claude_rate_limit_event(&PlaneId::claude_agent_cli(), &val, now_epoch_secs())
            {
                out.push(ClaudeStreamEvent::RateLimit(snapshot));
            }
        }
        "error" => {
            let message = obj
                .get("error")
                .and_then(|e| {
                    e.as_str()
                        .or_else(|| e.get("message").and_then(Value::as_str))
                })
                .or_else(|| obj.get("message").and_then(Value::as_str))
                .unwrap_or("Claude Agent reported an error.")
                .to_owned();
            out.push(ClaudeStreamEvent::ResultError { message });
        }
        _ => {}
    }
    out
}

fn extract_tool_result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|item| {
                item.as_str()
                    .or_else(|| item.get("text").and_then(Value::as_str))
            })
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}
