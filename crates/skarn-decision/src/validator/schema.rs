use std::collections::BTreeSet;
use std::path::Path;

use serde::Deserialize;

use crate::types::{
    DecisionRequest, DecisionResult, DecisionType, ProviderUsage, RiskLevel, ValidationError,
};

use super::path::{canonical_root, is_secret_path, rel_display, resolve_rooted, same_path};
use super::registry::{ActionRegistry, ValidatedAction, ValidatedDecision};
use super::{MAX_CONTENT_BYTES, MAX_EVIDENCE_REFS, MAX_PATH_LEN, MAX_RAW_PAYLOAD_BYTES};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StrictDecisionResult {
    provider: String,
    model: String,
    decision_type: DecisionType,
    value: serde_json::Value,
    probabilities: std::collections::BTreeMap<String, f64>,
    raw_confidence: f64,
    evidence_refs: Vec<String>,
    risk: RiskLevel,
    latency_ms: u64,
    reasoning_summary: Option<String>,
    validation_errors: Vec<ValidationError>,
    #[serde(default)]
    usage: Option<ProviderUsage>,
}

impl From<StrictDecisionResult> for DecisionResult {
    fn from(strict: StrictDecisionResult) -> Self {
        Self {
            provider: strict.provider,
            model: strict.model,
            decision_type: strict.decision_type,
            value: strict.value,
            probabilities: strict.probabilities,
            raw_confidence: strict.raw_confidence,
            evidence_refs: strict.evidence_refs,
            risk: strict.risk,
            latency_ms: strict.latency_ms,
            reasoning_summary: strict.reasoning_summary,
            validation_errors: strict.validation_errors,
            usage: strict.usage,
        }
    }
}

/// Strictly parse raw JSON from a decision provider, rejecting malformed JSON,
/// truncated payloads, oversized payloads, unknown top-level fields, and wrong types.
pub fn parse_provider_json_strict(raw: &str) -> Result<DecisionResult, Vec<ValidationError>> {
    if raw.len() > MAX_RAW_PAYLOAD_BYTES {
        return Err(vec![ValidationError::new(
            "payload_too_large",
            "payload",
            "provider JSON exceeds maximum payload size",
        )]);
    }
    serde_json::from_str::<StrictDecisionResult>(raw)
        .map(DecisionResult::from)
        .map_err(|e| {
            vec![ValidationError::new(
                "invalid_schema",
                "payload",
                format!("provider JSON failed strict DecisionResult schema: {e}"),
            )]
        })
}

pub fn validate_decision_result(
    request: &DecisionRequest,
    result: &DecisionResult,
    registry: &ActionRegistry,
) -> Result<ValidatedDecision, Vec<ValidationError>> {
    let mut errors = Vec::new();

    if !result.validation_errors.is_empty() {
        errors.extend(
            result
                .validation_errors
                .iter()
                .map(|e| ValidationError::new(&e.code, &e.field, &e.message)),
        );
    }

    if !result.raw_confidence.is_finite() || !(0.0..=1.0).contains(&result.raw_confidence) {
        errors.push(ValidationError::new(
            "invalid_confidence",
            "raw_confidence",
            "raw_confidence must be finite and within [0.0, 1.0]",
        ));
    }

    for (k, v) in &result.probabilities {
        if !v.is_finite() || !(0.0..=1.0).contains(v) {
            errors.push(ValidationError::new(
                "invalid_probability",
                format!("probabilities.{k}"),
                "probability must be finite and within [0.0, 1.0]",
            ));
        }
    }

    if result.evidence_refs.len() > MAX_EVIDENCE_REFS {
        errors.push(ValidationError::new(
            "too_many_evidence_refs",
            "evidence_refs",
            "evidence_refs exceeds cap",
        ));
    }

    if !errors.is_empty() {
        return Err(errors);
    }

    match result.decision_type {
        DecisionType::Action => validate_action_value(request, result, registry),
        DecisionType::Choice => {
            let option_id = match result.value.as_str() {
                Some(s) => s.to_owned(),
                None => match result.value.as_object() {
                    Some(obj) if obj.len() == 1 => obj
                        .get("option_id")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            vec![ValidationError::new(
                                "invalid_choice",
                                "value",
                                "choice value must be an option id string",
                            )]
                        })?
                        .to_owned(),
                    _ => {
                        return Err(vec![ValidationError::new(
                            "invalid_choice",
                            "value",
                            "choice value must be an option id string",
                        )])
                    }
                },
            };
            let opt = request
                .trusted_frame
                .options
                .iter()
                .find(|o| o.id == option_id)
                .ok_or_else(|| {
                    vec![ValidationError::new(
                        "unknown_choice_option",
                        "value",
                        format!("option `{option_id}` is not in trusted_frame.options"),
                    )]
                })?;

            let mut effective_risk = result.risk;
            if let Some(ref aid) = opt.action_id {
                let spec = registry.get(aid).ok_or_else(|| {
                    vec![ValidationError::new(
                        "unregistered_action",
                        "action_id",
                        format!("action `{aid}` is not in closed ActionRegistry"),
                    )]
                })?;
                effective_risk = effective_risk.max(spec.min_risk);
            }
            Ok(ValidatedDecision::Choice {
                option_id,
                action_id: opt.action_id.clone(),
                effective_risk,
            })
        }
        DecisionType::Binary => match result.value.as_bool() {
            Some(accepted) => Ok(ValidatedDecision::Binary {
                accepted,
                effective_risk: result.risk,
            }),
            None => Err(vec![ValidationError::new(
                "invalid_binary",
                "value",
                "binary decision value must be boolean",
            )]),
        },
        DecisionType::Score => match result.value.as_f64() {
            Some(score) if score.is_finite() && (0.0..=1.0).contains(&score) => {
                Ok(ValidatedDecision::Score {
                    score,
                    effective_risk: result.risk,
                })
            }
            _ => Err(vec![ValidationError::new(
                "invalid_score",
                "value",
                "score decision value must be finite number in [0.0, 1.0]",
            )]),
        },
    }
}

fn validate_action_value(
    request: &DecisionRequest,
    result: &DecisionResult,
    registry: &ActionRegistry,
) -> Result<ValidatedDecision, Vec<ValidationError>> {
    let obj = result.value.as_object().ok_or_else(|| {
        vec![ValidationError::new(
            "invalid_action_payload",
            "value",
            "action value must be a JSON object",
        )]
    })?;

    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "action_id" | "args" | "target_path" | "summary"
        ) {
            return Err(vec![ValidationError::new(
                "unknown_field",
                format!("value.{key}"),
                format!("unexpected field `{key}` in action payload"),
            )]);
        }
    }

    let action_id = obj
        .get("action_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            vec![ValidationError::new(
                "missing_action_id",
                "value.action_id",
                "action_id must be a non-empty string",
            )]
        })?;

    let spec = registry.get(action_id).ok_or_else(|| {
        vec![ValidationError::new(
            "unregistered_action",
            "value.action_id",
            format!("action `{action_id}` is not registered in closed ActionRegistry"),
        )]
    })?;

    let frame_desc = request
        .trusted_frame
        .allowed_actions
        .iter()
        .find(|a| a.action_id == action_id)
        .ok_or_else(|| {
            vec![ValidationError::new(
                "capability_escalation",
                "value.action_id",
                format!("action `{action_id}` is not allowed by trusted_frame"),
            )]
        })?;

    let args_val = obj.get("args").ok_or_else(|| {
        vec![ValidationError::new(
            "missing_args",
            "value.args",
            "args object is required",
        )]
    })?;
    let args = args_val.as_object().ok_or_else(|| {
        vec![ValidationError::new(
            "invalid_args",
            "value.args",
            "args must be a JSON object",
        )]
    })?;

    let allowed: BTreeSet<&str> = spec.allowed_arg_keys.iter().copied().collect();
    for key in args.keys() {
        if !allowed.contains(key.as_str()) {
            return Err(vec![ValidationError::new(
                "unknown_arg_field",
                format!("value.args.{key}"),
                format!("unexpected argument `{key}` for `{action_id}`"),
            )]);
        }
    }
    for req_key in spec.required_arg_keys {
        if !args.contains_key(*req_key) {
            return Err(vec![ValidationError::new(
                "missing_required_arg",
                format!("value.args.{req_key}"),
                format!("missing required argument `{req_key}` for `{action_id}`"),
            )]);
        }
    }

    validate_action_arg_types(action_id, args)?;

    let root = canonical_root(Path::new(&request.snapshot.workspace_root));
    let mut target_rel_path = None;
    let mut resolved_path = None;

    if let Some(path_val) = args.get("path") {
        let user_path = path_val.as_str().ok_or_else(|| {
            vec![ValidationError::new(
                "invalid_arg_type",
                "value.args.path",
                "path must be a string",
            )]
        })?;
        let resolved = resolve_rooted(&root, user_path).map_err(|e| vec![e])?;
        let rel = rel_display(&root, &resolved);

        if matches!(
            action_id,
            "read_file"
                | "write_file"
                | "edit_file"
                | "delete_file"
                | "list_dir"
                | "fuzzy_find"
                | "search_files"
        ) && is_secret_path(&rel)
        {
            return Err(vec![ValidationError::new(
                "secret_path_blocked",
                "value.args.path",
                format!("refusing secret-looking path `{rel}`"),
            )]);
        }

        if spec.is_mutating && same_path(&resolved, &root) {
            return Err(vec![ValidationError::new(
                "root_mutation_forbidden",
                "value.args.path",
                "refusing to mutate workspace root directly",
            )]);
        }

        if let Some(ref allowed_target) = frame_desc.target_path {
            let allowed_resolved = resolve_rooted(&root, allowed_target).map_err(|e| vec![e])?;
            if !same_path(&resolved, &allowed_resolved) {
                return Err(vec![ValidationError::new(
                    "target_path_mismatch",
                    "value.args.path",
                    "action target path does not match trusted_frame target_path",
                )]);
            }
        }

        target_rel_path = Some(rel);
        resolved_path = Some(resolved);
    }

    if action_id == "bash_allowlisted" {
        let cmd = args
            .get("command")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if !is_simple_allowlisted_command(cmd) {
            return Err(vec![ValidationError::new(
                "command_not_allowlisted",
                "value.args.command",
                "command is not a simple allowlisted read-only invocation",
            )]);
        }
    }

    let effective_risk = result.risk.max(spec.min_risk).max(frame_desc.risk);

    Ok(ValidatedDecision::Action(ValidatedAction {
        action_id: action_id.to_owned(),
        action_class: spec.action_class,
        effective_risk,
        is_mutating: spec.is_mutating,
        target_rel_path,
        resolved_path,
        args: args.clone(),
    }))
}

fn validate_action_arg_types(
    action_id: &str,
    args: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), Vec<ValidationError>> {
    let mut errs = Vec::new();
    let check_str =
        |k: &str, max_bytes: usize, non_empty: bool, errs: &mut Vec<ValidationError>| {
            if let Some(v) = args.get(k) {
                match v.as_str() {
                    Some(s) if non_empty && s.trim().is_empty() => errs.push(ValidationError::new(
                        "empty_arg",
                        format!("value.args.{k}"),
                        format!("`{k}` must not be empty"),
                    )),
                    Some(s) if s.len() > max_bytes => errs.push(ValidationError::new(
                        "arg_too_large",
                        format!("value.args.{k}"),
                        format!("`{k}` exceeds byte cap"),
                    )),
                    Some(_) => {}
                    None => errs.push(ValidationError::new(
                        "invalid_arg_type",
                        format!("value.args.{k}"),
                        format!("`{k}` must be a string"),
                    )),
                }
            }
        };
    let check_u64 = |k: &str, errs: &mut Vec<ValidationError>| {
        if let Some(v) = args.get(k) {
            if v.as_u64().is_none() {
                errs.push(ValidationError::new(
                    "invalid_arg_type",
                    format!("value.args.{k}"),
                    format!("`{k}` must be a non-negative integer"),
                ));
            }
        }
    };
    let check_bool = |k: &str, errs: &mut Vec<ValidationError>| {
        if let Some(v) = args.get(k) {
            if !v.is_boolean() {
                errs.push(ValidationError::new(
                    "invalid_arg_type",
                    format!("value.args.{k}"),
                    format!("`{k}` must be a boolean"),
                ));
            }
        }
    };

    match action_id {
        "read_file" => {
            check_str("path", MAX_PATH_LEN, true, &mut errs);
            check_u64("start_line", &mut errs);
            check_u64("end_line", &mut errs);
        }
        "list_dir" => {
            check_str("path", MAX_PATH_LEN, true, &mut errs);
            check_u64("max_depth", &mut errs);
        }
        "fuzzy_find" => {
            check_str("query", 1024, true, &mut errs);
            check_str("path", MAX_PATH_LEN, true, &mut errs);
        }
        "search_files" => {
            check_str("pattern", 2048, true, &mut errs);
            check_str("path", MAX_PATH_LEN, true, &mut errs);
        }
        "write_file" => {
            check_str("path", MAX_PATH_LEN, true, &mut errs);
            check_str("content", MAX_CONTENT_BYTES, false, &mut errs);
        }
        "edit_file" => {
            check_str("path", MAX_PATH_LEN, true, &mut errs);
            check_str("old_str", MAX_CONTENT_BYTES, true, &mut errs);
            check_str("new_str", MAX_CONTENT_BYTES, false, &mut errs);
            check_bool("replace_all", &mut errs);
        }
        "delete_file" => {
            check_str("path", MAX_PATH_LEN, true, &mut errs);
        }
        "bash_allowlisted" | "bash_gated" => {
            check_str("command", 8192, true, &mut errs);
        }
        "run_workflow" => {
            check_str("workflow_id", 256, true, &mut errs);
            if let Some(v) = args.get("inputs") {
                if !v.is_object() {
                    errs.push(ValidationError::new(
                        "invalid_arg_type",
                        "value.args.inputs",
                        "`inputs` must be a JSON object",
                    ));
                }
            }
        }
        "exit_plan_mode" => {
            check_str("summary", 16384, false, &mut errs);
        }
        "ask_user_question" => {
            check_str("question", 4096, true, &mut errs);
            if let Some(v) = args.get("options") {
                match v.as_array() {
                    Some(arr) if arr.iter().all(|item| item.is_string()) => {}
                    _ => errs.push(ValidationError::new(
                        "invalid_arg_type",
                        "value.args.options",
                        "`options` must be an array of strings",
                    )),
                }
            }
        }
        _ => {}
    }

    if errs.is_empty() {
        Ok(())
    } else {
        Err(errs)
    }
}

/// Simple read-only command allowlist with strict control-operator and flag rejection.
pub fn is_simple_allowlisted_command(cmd: &str) -> bool {
    let trimmed = cmd.trim();
    if trimmed.is_empty() {
        return false;
    }
    let forbidden = [
        '\0', '\n', '\r', ';', '|', '&', '`', '>', '<', '$', '%', '(', ')', '"', '\'',
    ];
    if trimmed
        .chars()
        .any(|c| forbidden.contains(&c) || c.is_control())
    {
        return false;
    }
    let tokens: Vec<&str> = trimmed.split_whitespace().collect();
    let Some((&first, rest)) = tokens.split_first() else {
        return false;
    };
    let first_lc = first.to_ascii_lowercase();
    let has_dangerous_flag = |args: &[&str]| {
        args.iter().any(|arg| {
            let a = arg.to_ascii_lowercase();
            a == "-c"
                || a == "-o"
                || a.starts_with("--output")
                || a == "--ext-diff"
                || a.starts_with("--exec")
                || a.starts_with("--manifest-path")
                || a.starts_with("--target-dir")
                || a.starts_with("--config")
        })
    };
    let has_external_path = |args: &[&str]| {
        args.iter().any(|arg| {
            arg.starts_with('/') || arg.starts_with('\\') || arg.contains("..") || arg.contains(':')
        })
    };
    match first_lc.as_str() {
        "pwd" => rest.is_empty(),
        "echo" => true,
        "ls" | "dir" => !has_external_path(rest),
        "git" => match rest.split_first() {
            Some((&sub, args)) => match sub.to_ascii_lowercase().as_str() {
                "status" | "diff" | "log" | "show" => !has_dangerous_flag(args),
                "branch" => args.iter().all(|arg| {
                    matches!(
                        *arg,
                        "--show-current"
                            | "-a"
                            | "--all"
                            | "-r"
                            | "--remotes"
                            | "-l"
                            | "--list"
                            | "-v"
                            | "-vv"
                            | "--verbose"
                            | "--no-color"
                            | "--color=never"
                    )
                }),
                _ => false,
            },
            None => false,
        },
        "cargo" => match rest.split_first() {
            Some((&sub, args)) => {
                matches!(
                    sub.to_ascii_lowercase().as_str(),
                    "check" | "test" | "clippy"
                ) && !has_dangerous_flag(args)
            }
            None => false,
        },
        _ => false,
    }
}
