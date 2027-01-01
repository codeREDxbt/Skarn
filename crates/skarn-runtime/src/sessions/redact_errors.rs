//! Status events, secret redaction helpers, and protocol error constructors.

use super::*;

pub(super) fn status_changed(
    status: ConnectionStatus,
    active_model: &Option<String>,
) -> FrontendEvent {
    status_changed_with_error(status, active_model, None)
}

pub fn status_changed_with_error(
    status: ConnectionStatus,
    active_model: &Option<String>,
    error: Option<String>,
) -> FrontendEvent {
    FrontendEvent::SkarnStatusChanged(SkarnStatusDto {
        status,
        active_model_id: active_model.clone(),
        error,
    })
}

/// A Skarn error into the protocol's typed error, with the key redacted
/// from the message (the client scrubs its own error bodies; this is the
/// second seam, for anything that slipped through).
pub(crate) fn to_protocol_error(error: &SkarnError, api_key: &str) -> ProtocolErrorDto {
    // The failure class comes from the client's typed view (timeout, auth,
    // network, gateway down, rejected, unparseable). Codes stay stable for
    // the frontend; the message is actionable copy, never a raw transport
    // dump and never the key.
    let (code, retryable) = match skarn_ai::classify_failure(error) {
        skarn_ai::GatewayFailure::Timeout => ("timeout", true),
        skarn_ai::GatewayFailure::Auth => ("auth_failed", false),
        skarn_ai::GatewayFailure::Network => ("network_error", true),
        skarn_ai::GatewayFailure::Unavailable => ("gateway_unavailable", true),
        skarn_ai::GatewayFailure::ModelUnavailable => ("model_unavailable", false),
        skarn_ai::GatewayFailure::ToolUnsupported => ("model_capability_unsupported", false),
        skarn_ai::GatewayFailure::Rejected => ("gateway_error", false),
        skarn_ai::GatewayFailure::InvalidResponse => match error {
            SkarnError::Auth(_) => ("auth_failed", false),
            SkarnError::Net(_) => ("network_error", true),
            SkarnError::Ai(_) => ("gateway_error", true),
            _ => ("chat_failed", false),
        },
    };
    ProtocolErrorDto {
        code: code.into(),
        message: redact(&skarn_ai::user_message(error), api_key),
        retryable,
        is_auth_error: skarn_ai::is_auth_failure(error),
        http_status: skarn_ai::extract_http_status(error),
    }
}

pub(super) fn redact(text: &str, api_key: &str) -> String {
    if api_key.is_empty() {
        text.to_owned()
    } else {
        text.replace(api_key, "[REDACTED]")
    }
}

pub(super) fn redact_json_text(text: &str, keys: &[String]) -> String {
    fn walk(value: serde_json::Value, keys: &[String]) -> serde_json::Value {
        match value {
            serde_json::Value::String(text) => {
                serde_json::Value::String(redact_with_keys(&text, keys))
            }
            serde_json::Value::Array(items) => {
                serde_json::Value::Array(items.into_iter().map(|item| walk(item, keys)).collect())
            }
            serde_json::Value::Object(items) => serde_json::Value::Object(
                items
                    .into_iter()
                    .map(|(name, item)| (redact_with_keys(&name, keys), walk(item, keys)))
                    .collect(),
            ),
            other => other,
        }
    }
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(value) => serde_json::to_string(&walk(value, keys)).expect("JSON serializes"),
        Err(_) => redact_with_keys(text, keys),
    }
}

pub(super) fn scrub_serializable<T: serde::Serialize + serde::de::DeserializeOwned>(
    value: T,
    keys: &[String],
) -> T {
    fn walk(value: &mut serde_json::Value, keys: &[String]) {
        match value {
            serde_json::Value::String(text) => *text = redact_with_keys(text, keys),
            serde_json::Value::Array(items) => items.iter_mut().for_each(|item| walk(item, keys)),
            serde_json::Value::Object(items) => {
                for (name, item) in items {
                    if !name.ends_with("_id")
                        && !matches!(name.as_str(), "status" | "kind" | "type" | "role" | "phase")
                    {
                        walk(item, keys);
                    }
                }
            }
            _ => {}
        }
    }
    let mut value = serde_json::to_value(value).expect("DTO serializes");
    walk(&mut value, keys);
    serde_json::from_value(value).expect("redaction preserves DTO schema")
}

/// Apply the same approval redaction to plan summaries and every plan step.
#[cfg(test)]
pub(super) fn redact_card(card: ApprovalCard, api_key: &str) -> ApprovalCard {
    redact_card_with_keys(card, &[api_key.to_owned()])
}

pub(super) fn redact_card_with_keys(card: ApprovalCard, keys: &[String]) -> ApprovalCard {
    fn scrub(value: &mut serde_json::Value, keys: &[String]) {
        match value {
            serde_json::Value::String(text) => *text = redact_with_keys(text, keys),
            serde_json::Value::Array(values) => {
                values.iter_mut().for_each(|value| scrub(value, keys))
            }
            serde_json::Value::Object(values) => {
                values.values_mut().for_each(|value| scrub(value, keys))
            }
            _ => {}
        }
    }
    let mut value = serde_json::to_value(card).expect("approval card serializes");
    scrub(&mut value, keys);
    serde_json::from_value(value).expect("redaction preserves approval schema")
}

pub(super) fn stale_session() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "stale_workspace_or_session".into(),
        message: "Request a fresh bootstrap snapshot.".into(),
        retryable: true,
        ..Default::default()
    }
}

pub(super) fn session_busy() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "session_busy".into(),
        message: "A request is already running for this session — stop it first.".into(),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn unknown_session(session_id: &SessionId) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "unknown_session".into(),
        message: format!(
            "No session `{}` exists; request a fresh bootstrap.",
            session_id.as_str()
        ),
        retryable: true,
        ..Default::default()
    }
}

pub(super) fn unknown_message(message_id: &MessageId) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "unknown_message".into(),
        message: format!(
            "No message `{}` exists in this session.",
            message_id.as_str()
        ),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn not_a_user_message(message_id: &MessageId) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "not_a_user_message".into(),
        message: format!(
            "Message `{}` is not a user turn; retry needs the user message.",
            message_id.as_str()
        ),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn no_model_selected() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "no_model_selected".into(),
        message: "No model selected — pass model_id or set an active model.".into(),
        retryable: false,
        ..Default::default()
    }
}

pub(super) fn no_workspace() -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "no_workspace".into(),
        message: "Agent mode needs a workspace root — open a folder so the agent can \
                  read and write files."
            .into(),
        retryable: false,
        ..Default::default()
    }
}
