//! Native JS handlers for the eight workflow facade globals.

use boa_engine::object::ObjectInitializer;
use boa_engine::{js_string, Context, JsObject, JsResult, JsString, JsValue};

use crate::schema::Schema;
use crate::{Artifact, ArtifactContent, StepKind, WorkflowError, WorkflowEvent};

use super::helpers::{
    facade_of, native, optional_number, optional_string, require_string, run_js, script_error,
    string_array, to_js, truncate, AGENT_NAME_KEY, AGENT_PERSONA_KEY, IDENTITY_ATTR, METHOD_ATTR,
};

/* ------------------------------- globals -------------------------------- */

pub(super) fn js_agent(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let name = optional_string(args, 0, "agent name")?
            .map(|name| name.trim().to_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "default".to_owned());
        if name.chars().count() > 128 {
            return Err(WorkflowError::Script {
                message: "agent name must be at most 128 characters".to_owned(),
            });
        }
        let persona = optional_string(args, 1, "agent persona")?;
        let agent = facade.intern_agent(&name, persona.as_deref());

        let ask = native(ctx, js_ask, "ask", 2);
        let persona_value = match &agent.persona {
            Some(persona) => JsValue::from(JsString::from(persona.as_str())),
            None => JsValue::undefined(),
        };
        let mut initializer = ObjectInitializer::new(ctx);
        initializer
            .property(js_string!("ask"), ask, METHOD_ATTR)
            .property(
                JsString::from(AGENT_NAME_KEY),
                JsValue::from(JsString::from(agent.name.as_str())),
                IDENTITY_ATTR,
            )
            .property(
                JsString::from(AGENT_PERSONA_KEY),
                persona_value,
                IDENTITY_ATTR,
            );
        Ok(JsValue::from(initializer.build()))
    })
}

fn js_ask(this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let receiver = this.as_object().ok_or_else(|| WorkflowError::Script {
            message: "`ask` must be called as `agent(...).ask(...)`".to_owned(),
        })?;
        let name =
            identity_of(&receiver, AGENT_NAME_KEY, ctx)?.ok_or_else(|| WorkflowError::Script {
                message: "`ask` must be called as `agent(...).ask(...)`".to_owned(),
            })?;
        // Resolve against the Rust-side registry so JS cannot spoof an
        // unregistered name or forged `__wfAgentPersona` via `.call(...)`.
        let registered = facade
            .registered_agent(&name)
            .ok_or_else(|| WorkflowError::Script {
                message: "`ask` must be called on a handle returned by `agent(...)`".to_owned(),
            })?;
        let name = registered.name;
        let persona = registered.persona;

        let (schema_json, instructions) = parse_ask_args(args, ctx)?;
        let schema = match &schema_json {
            Some(value) => Some(
                Schema::parse(value).map_err(|message| WorkflowError::InvalidSchema { message })?,
            ),
            None => None,
        };

        let label = truncate(&instructions, 80);
        let answer = facade.step(StepKind::Ask, Some(&name), label,
            serde_json::json!({"agent": name, "persona": persona, "schema": schema_json, "instructions": instructions}), || {
            let host = facade.host();
            let answer = host.ask_with_schema(
                &name,
                persona.as_deref(),
                &instructions,
                schema_json.as_ref(),
            );
            facade.set_spent(host.cost_usd());
            let answer = answer.map_err(|error| if host.is_cancelled() { WorkflowError::Stopped } else { error.into() })?;
            if let Some(schema) = &schema {
                schema
                    .validate(&answer)
                    .map_err(|error| WorkflowError::SchemaMismatch {
                        field: error.field,
                        expected: error.expected,
                        actual: error.actual,
                    })?;
            }
            Ok(answer)
        })?;
        if let Some(schema) = &schema {
            schema
                .validate(&answer)
                .map_err(|error| WorkflowError::SchemaMismatch {
                    field: error.field,
                    expected: error.expected,
                    actual: error.actual,
                })?;
        }
        JsValue::from_json(&answer, ctx).map_err(script_error)
    })
}

fn parse_ask_args(
    args: &[JsValue],
    ctx: &mut Context,
) -> Result<(Option<serde_json::Value>, String), WorkflowError> {
    match args {
        [] => Err(WorkflowError::Script {
            message: "`ask` needs instructions".to_owned(),
        }),
        [instructions] => {
            let _ = instructions;
            Ok((None, require_string(args, 0, "ask instructions")?))
        }
        [schema, instructions, ..] => {
            let schema_json = if schema.is_undefined() || schema.is_null() {
                None
            } else {
                Some(schema.to_json(ctx).map_err(script_error)?.ok_or_else(|| {
                    WorkflowError::InvalidSchema {
                        message: "the `type` argument must be an object literal".to_owned(),
                    }
                })?)
            };
            let _ = instructions;
            Ok((schema_json, require_string(args, 1, "ask instructions")?))
        }
    }
}

fn identity_of(
    object: &JsObject,
    key: &str,
    ctx: &mut Context,
) -> Result<Option<String>, WorkflowError> {
    let value = object.get(JsString::from(key), ctx).map_err(script_error)?;
    Ok(value.as_string().map(|text| text.to_std_string_escaped()))
}

pub(super) fn js_phase(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let name = require_string(args, 0, "phase name")?;
        facade.step(
            StepKind::Phase,
            None,
            name.clone(),
            serde_json::json!([name]),
            || {
                facade.record_phase(&name)?;
                Ok(())
            },
        )?;
        Ok(JsValue::undefined())
    })
}

pub(super) fn js_world_run(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let command = require_string(args, 0, "world.run command")?;
        let command_args = match args.get(1) {
            Some(value) if !value.is_undefined() && !value.is_null() => {
                string_array(value, "world.run args", ctx)?
            }
            _ => Vec::new(),
        };
        let timeout_ms = world_run_timeout(args.get(2), ctx)?;
        if !facade.is_confirmed(&command) {
            return Err(WorkflowError::UnconfirmedCommand { command });
        }
        let label = if command_args.is_empty() {
            command.clone()
        } else {
            format!("{command} {}", command_args.join(" "))
        };
        let output = facade.step(
            StepKind::WorldRun,
            None,
            label,
            serde_json::json!([command, command_args, timeout_ms]),
            || {
                let output = facade
                    .host()
                    .world_run(&command, &command_args, timeout_ms)?;
                Ok(output)
            },
        )?;
        to_js(&output, ctx)
    })
}

fn world_run_timeout(
    value: Option<&JsValue>,
    ctx: &mut Context,
) -> Result<Option<u64>, WorkflowError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let Some(options) = value.as_object() else {
        return Err(WorkflowError::Script {
            message: "world.run options must be an object like { timeoutMs: 30000 }".to_owned(),
        });
    };
    let timeout = options
        .get(js_string!("timeoutMs"), ctx)
        .map_err(script_error)?;
    if timeout.is_undefined() || timeout.is_null() {
        return Ok(None);
    }
    let millis = timeout.as_number().ok_or_else(|| WorkflowError::Script {
        message: "timeoutMs must be a number".to_owned(),
    })?;
    if !millis.is_finite() || millis < 0.0 {
        return Err(WorkflowError::Script {
            message: "timeoutMs must be a finite, non-negative number".to_owned(),
        });
    }
    Ok(Some(millis as u64))
}

pub(super) fn js_files_glob(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let pattern = require_string(args, 0, "files.glob pattern")?;
        let paths = facade.step(
            StepKind::Files,
            None,
            format!("glob {pattern}"),
            serde_json::json!(["glob", pattern]),
            || {
                let paths = facade.host().files_glob(&pattern)?;
                Ok(paths)
            },
        )?;
        to_js(&paths, ctx)
    })
}

pub(super) fn js_files_grep(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let pattern = require_string(args, 0, "files.grep pattern")?;
        let glob = optional_string(args, 1, "files.grep glob")?;
        let label = match &glob {
            Some(glob) => format!("grep {pattern} in {glob}"),
            None => format!("grep {pattern}"),
        };
        let hits = facade.step(
            StepKind::Files,
            None,
            label,
            serde_json::json!(["grep", pattern, glob]),
            || {
                let hits = facade.host().files_grep(&pattern, glob.as_deref())?;
                Ok(hits)
            },
        )?;
        to_js(&hits, ctx)
    })
}

pub(super) fn js_files_read(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let path = require_string(args, 0, "files.read path")?;
        let content = facade.step(
            StepKind::Files,
            None,
            format!("read {path}"),
            serde_json::json!(["read", path]),
            || {
                let content = facade.host().files_read(&path)?;
                Ok(content)
            },
        )?;
        to_js(&content, ctx)
    })
}

pub(super) fn js_git_changed_files(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let base = optional_string(args, 0, "git.changedFiles base")?;
        let paths = facade.step(
            StepKind::Git,
            None,
            "changedFiles",
            serde_json::json!(["changedFiles", base]),
            || {
                let paths = facade.host().git_changed_files(base.as_deref())?;
                Ok(paths)
            },
        )?;
        to_js(&paths, ctx)
    })
}

pub(super) fn js_git_diff(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let base = optional_string(args, 0, "git.diff base")?;
        let path = optional_string(args, 1, "git.diff path")?;
        let diff = facade.step(
            StepKind::Git,
            None,
            "diff",
            serde_json::json!(["diff", base, path]),
            || {
                let diff = facade.host().git_diff(base.as_deref(), path.as_deref())?;
                Ok(diff)
            },
        )?;
        to_js(&diff, ctx)
    })
}

pub(super) fn js_git_status(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let _ = args;
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let status = facade.step(
            StepKind::Git,
            None,
            "status",
            serde_json::json!(["status"]),
            || {
                let status = facade.host().git_status()?;
                Ok(status)
            },
        )?;
        to_js(&status, ctx)
    })
}

pub(super) fn js_git_log(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let count = optional_number(args, 0, "git.log count")?;
        if let Some(count) = count {
            if !count.is_finite() || count < 0.0 {
                return Err(WorkflowError::Script {
                    message: "git.log count must be a finite, non-negative number".to_owned(),
                });
            }
        }
        let count = count.map(|count| count as usize);
        let commits = facade.step(
            StepKind::Git,
            None,
            "log",
            serde_json::json!(["log", count]),
            || {
                let commits = facade.host().git_log(count)?;
                Ok(commits)
            },
        )?;
        to_js(&commits, ctx)
    })
}

pub(super) fn js_report(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let Some(value) = args.first() else {
            return Err(WorkflowError::Script {
                message: "report needs an item".to_owned(),
            });
        };
        let item =
            value
                .to_json(ctx)
                .map_err(script_error)?
                .ok_or_else(|| WorkflowError::Script {
                    message: "report item must be a JSON value (not undefined)".to_owned(),
                })?;
        let artifact_id = optional_string(args, 1, "report artifactId")?;
        facade.step(
            StepKind::Report,
            None,
            "report",
            serde_json::json!([item, artifact_id]),
            || {
                facade.record_report(item, artifact_id)?;
                Ok(())
            },
        )?;
        Ok(JsValue::undefined())
    })
}

pub(super) fn js_artifact_markdown(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let id = require_string(args, 0, "artifact.markdown id")?;
        let content = require_string(args, 1, "artifact.markdown content")?;
        let title = artifact_title(args.get(2), ctx)?;
        facade.step(
            StepKind::Artifact,
            None,
            format!("markdown {id}"),
            serde_json::json!(["markdown", id, title, content]),
            || {
                facade.record_artifact(Artifact {
                    id,
                    title,
                    content: ArtifactContent::Markdown(content),
                })
            },
        )?;
        Ok(JsValue::undefined())
    })
}

pub(super) fn js_artifact_file(
    _this: &JsValue,
    args: &[JsValue],
    ctx: &mut Context,
) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let id = require_string(args, 0, "artifact.file id")?;
        let path = require_string(args, 1, "artifact.file path")?;
        let title = artifact_title(args.get(2), ctx)?;
        facade.step(
            StepKind::Artifact,
            None,
            format!("file {id}"),
            serde_json::json!(["file", id, title, path]),
            || {
                facade.record_artifact(Artifact {
                    id,
                    title,
                    content: ArtifactContent::File(path),
                })
            },
        )?;
        Ok(JsValue::undefined())
    })
}

fn artifact_title(
    value: Option<&JsValue>,
    ctx: &mut Context,
) -> Result<Option<String>, WorkflowError> {
    let Some(value) = value else {
        return Ok(None);
    };
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let Some(options) = value.as_object() else {
        return Err(WorkflowError::Script {
            message: "artifact options must be an object like { title: \"…\" }".to_owned(),
        });
    };
    let title = options
        .get(js_string!("title"), ctx)
        .map_err(script_error)?;
    match title.as_string() {
        Some(text) => Ok(Some(text.to_std_string_escaped())),
        None => Ok(None),
    }
}

pub(super) fn js_log(_this: &JsValue, args: &[JsValue], ctx: &mut Context) -> JsResult<JsValue> {
    let facade = facade_of(ctx)?;
    run_js(&facade, || {
        let message = require_string(args, 0, "log message")?;
        facade.step(
            StepKind::Log,
            None,
            truncate(&message, 120),
            serde_json::json!([message]),
            || {
                if !facade.inner.borrow().replaying {
                    facade.host().log(&message);
                }
                Ok(())
            },
        )?;
        facade.emit(WorkflowEvent::Log {
            message: message.clone(),
        });
        Ok(JsValue::undefined())
    })
}
