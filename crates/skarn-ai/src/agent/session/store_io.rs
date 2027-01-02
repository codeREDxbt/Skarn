//! Redaction scrubbing, ID validation, JSONL tail recovery, and atomic file writes.

use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use serde_json::Value;
use skarn_core::SkarnError;

use crate::agent::ApprovalCard;

use super::types::{ParkedCard, TranscriptEntry, TranscriptLoad};

pub(super) fn scrub_text(redaction_keys: &[String], text: &str) -> String {
    let mut keys = redaction_keys.to_vec();
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    let redacted = keys
        .iter()
        .fold(text.to_owned(), |text, key| text.replace(key, "[REDACTED]"));
    crate::types::scrub_image_data_urls(&redacted)
}

pub(super) fn scrub_json_value(redaction_keys: &[String], mut value: Value) -> Value {
    fn embedded(value: Value, key: &str) -> Value {
        match value {
            Value::String(text) => {
                let replaced = if key.is_empty() {
                    text
                } else {
                    text.replace(key, "[REDACTED]")
                };
                Value::String(crate::types::scrub_image_data_urls(&replaced))
            }
            Value::Array(items) => {
                Value::Array(items.into_iter().map(|item| embedded(item, key)).collect())
            }
            Value::Object(items) => Value::Object(
                items
                    .into_iter()
                    .map(|(name, item)| {
                        let new_name = if key.is_empty() {
                            name
                        } else {
                            name.replace(key, "[REDACTED]")
                        };
                        (new_name, embedded(item, key))
                    })
                    .collect(),
            ),
            other => other,
        }
    }
    fn walk(value: &mut Value, key: &str) {
        match value {
            Value::String(text) => {
                let replaced = if key.is_empty() {
                    text.clone()
                } else {
                    text.replace(key, "[REDACTED]")
                };
                *text = crate::types::scrub_image_data_urls(&replaced);
            }
            Value::Array(items) => {
                for item in items {
                    walk(item, key);
                }
            }
            Value::Object(map) => {
                for (name, item) in map.iter_mut() {
                    if name == "arguments" {
                        if let Value::String(text) = item {
                            if let Ok(parsed) = serde_json::from_str::<Value>(text) {
                                *text = serde_json::to_string(&embedded(parsed, key))
                                    .expect("JSON serializes");
                                continue;
                            }
                        }
                    }
                    walk(item, key);
                }
            }
            Value::Null | Value::Bool(_) | Value::Number(_) => {}
        }
    }
    let mut keys = redaction_keys.to_vec();
    keys.sort_by_key(|key| std::cmp::Reverse(key.len()));
    if keys.is_empty() {
        walk(&mut value, "");
    } else {
        for key in &keys {
            walk(&mut value, key);
        }
    }
    value
}

pub(super) fn scrub_parked_card(redaction_keys: &[String], park: ParkedCard) -> ParkedCard {
    let scrub = |text: &str| scrub_text(redaction_keys, text);
    match park {
        ParkedCard::Approval {
            approval_id,
            tool_name,
            card,
            request_id,
            turn_id,
            created_at,
        } => {
            let card = match card {
                ApprovalCard::Diff { path, diff } => ApprovalCard::Diff {
                    path: scrub(&path),
                    diff: scrub(&diff),
                },
                ApprovalCard::Delete { path } => ApprovalCard::Delete { path: scrub(&path) },
                ApprovalCard::Command { command } => ApprovalCard::Command {
                    command: scrub(&command),
                },
                ApprovalCard::Plan { summary, steps } => ApprovalCard::Plan {
                    summary: summary.as_ref().map(|summary| scrub(summary)),
                    steps: steps.iter().map(|step| scrub(step)).collect(),
                },
                ApprovalCard::Workflow {
                    name,
                    script,
                    commands,
                    max_cost_usd,
                } => ApprovalCard::Workflow {
                    name: scrub(&name),
                    script: scrub(&script),
                    commands: commands.iter().map(|line| scrub(line)).collect(),
                    max_cost_usd,
                },
                ApprovalCard::Question(card) => {
                    ApprovalCard::Question(crate::agent::QuestionCard {
                        questions: card
                            .questions
                            .iter()
                            .map(|question| crate::agent::AgentQuestion {
                                question: scrub(&question.question),
                                options: question
                                    .options
                                    .iter()
                                    .map(|option| crate::agent::QuestionOption {
                                        label: scrub(&option.label),
                                        description: scrub(&option.description),
                                    })
                                    .collect(),
                                allow_free_text: question.allow_free_text,
                            })
                            .collect(),
                    })
                }
            };
            ParkedCard::Approval {
                approval_id,
                tool_name: scrub(&tool_name),
                card,
                request_id,
                turn_id,
                created_at,
            }
        }
        ParkedCard::Question {
            question_id,
            prompt,
            options,
            created_at,
        } => ParkedCard::Question {
            question_id,
            prompt: scrub(&prompt),
            options: options.iter().map(|option| scrub(option)).collect(),
            created_at,
        },
    }
}

pub(super) fn validate_safe_id(kind: &str, id: &str) -> Result<(), SkarnError> {
    let valid = !id.is_empty()
        && id.len() <= 128
        && id
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_');
    if valid {
        Ok(())
    } else {
        Err(SkarnError::Config(format!(
            "invalid agent {kind} id: {id:?}"
        )))
    }
}

pub(super) fn validate_session_id(session_id: &str) -> Result<(), SkarnError> {
    validate_safe_id("session", session_id)
}

/// Read a transcript body, keeping the longest valid prefix.
pub(super) fn scan_transcript(bytes: &[u8]) -> TranscriptLoad {
    let mut entries = Vec::new();
    let mut valid_bytes = 0usize;
    let mut consumed = 0usize;
    for chunk in bytes.split_inclusive(|byte| *byte == b'\n') {
        consumed += chunk.len();
        if !chunk.ends_with(b"\n") {
            // A torn final record: ignore it (recovered below).
            break;
        }
        let line = &chunk[..chunk.len() - 1];
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            valid_bytes = consumed;
            continue;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            break;
        };
        match serde_json::from_str::<TranscriptEntry>(text) {
            Ok(entry) => {
                entries.push(entry);
                valid_bytes = consumed;
            }
            Err(_) => break,
        }
    }
    TranscriptLoad {
        entries,
        valid_bytes,
        recovered_tail: valid_bytes < bytes.len(),
    }
}

/// Append one newline-terminated record, truncating a damaged tail first.
pub(super) fn append_line(path: &Path, line: &[u8]) -> Result<(), SkarnError> {
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let valid = scan_transcript(&bytes).valid_bytes;
    if valid < bytes.len() {
        file.set_len(valid as u64)?;
    }
    file.seek(SeekFrom::End(0))?;
    file.write_all(line)?;
    file.write_all(b"\n")?;
    file.sync_data()?;
    Ok(())
}

/// Write a file atomically: unique temp file, fsync, rename over the target.
pub(super) fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), SkarnError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_TMP: AtomicU64 = AtomicU64::new(0);

    let parent = path
        .parent()
        .ok_or_else(|| SkarnError::Config(format!("path has no parent: {}", path.display())))?;
    fs::create_dir_all(parent)?;
    let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
    let mut tmp = path.to_path_buf().into_os_string();
    tmp.push(format!(".{}-{seq}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        if let Err(error) = file.write_all(bytes).and_then(|()| file.sync_all()) {
            drop(file);
            let _ = fs::remove_file(&tmp);
            return Err(SkarnError::Io(error));
        }
    }
    match fs::rename(&tmp, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(SkarnError::Io(error))
        }
    }
}
