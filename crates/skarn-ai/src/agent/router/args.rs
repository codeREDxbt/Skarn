use serde_json::{Map, Value};

use super::super::{AgentQuestion, QuestionCard, QuestionOption};
use super::manifest::{
    tool_manifest, WORKFLOW_COMMAND_MAX_BYTES, WORKFLOW_DEFAULT_MAX_COST_USD,
    WORKFLOW_MAX_COMMANDS, WORKFLOW_SCRIPT_MAX_BYTES,
};
use super::types::WorkflowPlan;

/// Append a compact expected JSON schema hint when an error looks like an
/// argument parse or schema validation failure so the model can self-correct
/// cleanly on the next round.
pub(super) fn format_tool_error_with_schema(tool: &str, message: &str) -> String {
    if message.contains("Expected schema:") {
        return message.to_owned();
    }
    let lower = message.to_ascii_lowercase();
    let is_arg_error = lower.contains("invalid arguments")
        || lower.contains("arguments for")
        || lower.contains("arguments must be")
        || lower.contains("requires a")
        || lower.contains("parameter `")
        || lower.contains("needs at least one question");
    if !is_arg_error {
        return message.to_owned();
    }
    if let Some(spec) = tool_manifest().into_iter().find(|s| s.name == tool) {
        let schema = serde_json::to_string(&spec.parameters).unwrap_or_else(|_| "{}".to_owned());
        format!("Invalid arguments for {tool}: {message}. Expected schema: {schema}")
    } else {
        message.to_owned()
    }
}

// -----------------------------------------------------------------------------
// Argument parsing (§17.6 — the router's job, not the wire layer's)
// -----------------------------------------------------------------------------

/// Parse the call's raw arguments JSON into an object, applying lenient repair
/// (markdown fence stripping, outermost `{...}` extraction, and double-encoded
/// JSON string unwrapping) before returning a crisp self-correction error with
/// the expected schema.
pub(super) fn parse_arguments(tool: &str, raw: &str) -> Result<Map<String, Value>, String> {
    crate::chat_types::repair_json_arguments(raw).map_err(|e| {
        format_tool_error_with_schema(tool, &format!("invalid arguments JSON for `{tool}`: {e}"))
    })
}

/// Required string parameter (schema-checked, model-visible errors).
pub(super) fn req_str(args: &Map<String, Value>, tool: &str, key: &str) -> Result<String, String> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.clone()),
        Some(_) => Err(format!("`{tool}` parameter `{key}` must be a string")),
        None => Err(format!("`{tool}` requires a string parameter `{key}`")),
    }
}

/// Optional string parameter.
pub(super) fn opt_str(
    args: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<String>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(format!("`{tool}` parameter `{key}` must be a string")),
    }
}

/// Optional boolean parameter.
pub(super) fn opt_bool(
    args: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<bool>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(format!("`{tool}` parameter `{key}` must be a boolean")),
    }
}

/// Optional integer parameter.
pub(super) fn opt_u64(
    args: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<u64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(Some)
            .ok_or_else(|| format!("`{tool}` parameter `{key}` must be a non-negative integer")),
        Some(_) => Err(format!(
            "`{tool}` parameter `{key}` must be a non-negative integer"
        )),
    }
}

/// Optional floating-point parameter.
pub(super) fn opt_f64(
    args: &Map<String, Value>,
    tool: &str,
    key: &str,
) -> Result<Option<f64>, String> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_f64()
            .map(Some)
            .ok_or_else(|| format!("`{tool}` parameter `{key}` must be a number")),
        Some(_) => Err(format!("`{tool}` parameter `{key}` must be a number")),
    }
}

/// Required array-of-strings parameter (§18.1's confirmed command set).
fn req_str_array(args: &Map<String, Value>, tool: &str, key: &str) -> Result<Vec<String>, String> {
    match args.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .enumerate()
            .map(|(index, item)| match item {
                Value::String(s) => Ok(s.clone()),
                _ => Err(format!(
                    "`{tool}` parameter `{key}[{index}]` must be a string command literal"
                )),
            })
            .collect(),
        Some(_) => Err(format!(
            "`{tool}` parameter `{key}` must be an array of strings"
        )),
        None => Err(format!(
            "`{tool}` requires an array-of-strings parameter `{key}`"
        )),
    }
}

/// Validate a `run_workflow` argument set (§18.1's caps, §18.2's command
/// contract) into the [`WorkflowPlan`] the card shows.
///
/// Both the routing path (card) and [`execute_approved`] validate the original
/// call payload here. This does not parse JavaScript or extract commands;
/// the desktop and engine check the script against the supplied grant.
/// A policy rejection the parent model can read and adapt to. It names the
/// policy rather than pretending the tool does not exist.
pub(super) fn disabled_by_policy(tool: &str, policy: crate::agent::SubagentPolicy) -> String {
    format!(
        "tool `{tool}` is disabled by the `{}` subagent policy",
        policy.as_str()
    )
}

/// Validate one `ask_user_question` payload into the card the UI renders.
/// Up to four questions and up to four options each; free text is on by
/// default. An unanswerable question (no options, free text off) is a
/// model-visible error, never an empty card.
pub(super) fn parse_question_card(
    args: &Map<String, Value>,
    tool: &str,
) -> Result<QuestionCard, String> {
    let Some(Value::Array(raw_questions)) = args.get("questions") else {
        return Err(format!("`{tool}` requires an array parameter `questions`"));
    };
    if raw_questions.is_empty() {
        return Err(format!("`{tool}` needs at least one question"));
    }
    if raw_questions.len() > 1 {
        return Err(format!(
            "`{tool}` asks one question per card (received {}); call it again for the next question",
            raw_questions.len()
        ));
    }
    let mut questions = Vec::with_capacity(raw_questions.len());
    for (index, raw) in raw_questions.iter().enumerate() {
        let object = raw
            .as_object()
            .ok_or_else(|| format!("`{tool}` parameter `questions[{index}]` must be an object"))?;
        let question = object
            .get("question")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .ok_or_else(|| {
                format!(
                    "`{tool}` parameter `questions[{index}].question` must be a non-empty string"
                )
            })?
            .to_owned();
        let allow_free_text = match object.get("allow_free_text") {
            None | Some(Value::Null) => true,
            Some(Value::Bool(value)) => *value,
            Some(_) => {
                return Err(format!(
                    "`{tool}` parameter `questions[{index}].allow_free_text` must be a boolean"
                ))
            }
        };
        let mut options = Vec::new();
        if let Some(raw_options) = object.get("options") {
            let array = raw_options.as_array().ok_or_else(|| {
                format!("`{tool}` parameter `questions[{index}].options` must be an array")
            })?;
            if array.len() > 4 {
                return Err(format!(
                    "`{tool}` parameter `questions[{index}].options` accepts at most 4 options"
                ));
            }
            for (option_index, raw_option) in array.iter().enumerate() {
                let option = raw_option.as_object().ok_or_else(|| {
                    format!(
                        "`{tool}` parameter `questions[{index}].options[{option_index}]` must be an object"
                    )
                })?;
                let label = option
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|label| !label.is_empty())
                    .ok_or_else(|| {
                        format!(
                            "`{tool}` parameter `questions[{index}].options[{option_index}].label` must be a non-empty string"
                        )
                    })?
                    .to_owned();
                let description = match option.get("description") {
                    None | Some(Value::Null) => String::new(),
                    Some(Value::String(text)) => text.clone(),
                    Some(_) => {
                        return Err(format!(
                            "`{tool}` parameter `questions[{index}].options[{option_index}].description` must be a string"
                        ))
                    }
                };
                options.push(QuestionOption { label, description });
            }
        }
        if !allow_free_text && options.len() < 2 {
            return Err(format!(
                "`{tool}` question {index} cannot be answered: provide 2-4 options or allow free text"
            ));
        }
        questions.push(AgentQuestion {
            question,
            options,
            allow_free_text,
        });
    }
    Ok(QuestionCard { questions })
}

pub(super) fn parse_workflow(
    args: &Map<String, Value>,
    tool: &str,
) -> Result<WorkflowPlan, String> {
    let name = req_str(args, tool, "name")?;
    let name = name.trim();
    if name.is_empty() {
        return Err(format!("`{tool}` requires a non-empty workflow `name`"));
    }
    if name.len() > 200 || name.chars().any(|c| c == '\n' || c == '\r') {
        return Err(format!(
            "`{tool}` workflow `name` must be a single line of at most 200 bytes"
        ));
    }
    let script = req_str(args, tool, "script")?;
    if script.trim().is_empty() {
        return Err(format!("`{tool}` requires a non-empty `script` body"));
    }
    if script.len() > WORKFLOW_SCRIPT_MAX_BYTES {
        return Err(format!(
            "`{tool}` script is {} bytes — §18.1 caps it at {WORKFLOW_SCRIPT_MAX_BYTES} bytes (64 KiB); shorten the script",
            script.len()
        ));
    }
    let raw_commands = req_str_array(args, tool, "commands")?;
    if raw_commands.len() > WORKFLOW_MAX_COMMANDS {
        return Err(format!(
            "`{tool}` confirmed command set has {} entries — the cap is {WORKFLOW_MAX_COMMANDS}",
            raw_commands.len()
        ));
    }
    let mut commands: Vec<String> = Vec::with_capacity(raw_commands.len());
    for (index, command) in raw_commands.into_iter().enumerate() {
        let command = command.trim();
        if command.is_empty() {
            return Err(format!(
                "`{tool}` parameter `commands[{index}]` is empty — every confirmed command needs a literal"
            ));
        }
        if command.len() > WORKFLOW_COMMAND_MAX_BYTES {
            return Err(format!(
                "`{tool}` parameter `commands[{index}]` is longer than {WORKFLOW_COMMAND_MAX_BYTES} bytes"
            ));
        }
        if command.chars().any(|c| c == '\n' || c == '\r' || c == '\0') {
            return Err(format!(
                "`{tool}` parameter `commands[{index}]` must be a single-line command literal"
            ));
        }
        // The supplied grant is a set: identical literals appear once on the card.
        if !commands.iter().any(|existing| existing == command) {
            commands.push(command.to_owned());
        }
    }
    let max_cost_usd =
        opt_f64(args, tool, "max_cost_usd")?.unwrap_or(WORKFLOW_DEFAULT_MAX_COST_USD);
    if !max_cost_usd.is_finite() || max_cost_usd <= 0.0 {
        return Err(format!(
            "`{tool}` parameter `max_cost_usd` must be a positive number of USD"
        ));
    }
    Ok(WorkflowPlan {
        name: name.to_owned(),
        script,
        commands,
        max_cost_usd,
    })
}
