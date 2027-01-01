//! Attachment validation, system prompt assembly, and turn-history helpers.

use super::*;

// ---------------------------------------------------------------------------
// Shared helpers
// ---------------------------------------------------------------------------

pub(super) fn has_image_attachments(attachments: &[skarn_protocol::AttachmentDto]) -> bool {
    attachments
        .iter()
        .any(|att| att.kind == AttachmentKindDto::Image)
}

pub(super) fn has_file_attachments(attachments: &[skarn_protocol::AttachmentDto]) -> bool {
    attachments
        .iter()
        .any(|att| att.kind == AttachmentKindDto::File)
}

pub(super) fn validate_attachments(
    attachments: &[skarn_protocol::AttachmentDto],
) -> Result<Vec<skarn_ai::ImageAttachment>, ProtocolErrorDto> {
    let mut images = Vec::new();
    for att in attachments {
        match att.kind {
            AttachmentKindDto::File => {
                let has_label = att.label.as_deref().is_some_and(|s| !s.trim().is_empty());
                let has_name = att.name.as_deref().is_some_and(|s| !s.trim().is_empty());
                if att.path.is_none() && !has_label && !has_name {
                    return Err(ProtocolErrorDto {
                        code: "invalid_attachment".into(),
                        message: "File attachments require a workspace path or file label.".into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
            }
            AttachmentKindDto::Selection | AttachmentKindDto::Symbol => {
                if att.path.is_none() {
                    return Err(ProtocolErrorDto {
                        code: "invalid_attachment".into(),
                        message: "Selection and symbol attachments require a workspace path."
                            .into(),
                        retryable: false,
                        ..Default::default()
                    });
                }
            }
            AttachmentKindDto::Image => {
                if images.len() >= skarn_ai::MAX_IMAGES_PER_MESSAGE {
                    return Err(ProtocolErrorDto {
                        code: "invalid_attachment".into(),
                        message: format!(
                            "Too many image attachments (max {} per message).",
                            skarn_ai::MAX_IMAGES_PER_MESSAGE
                        ),
                        retryable: false,
                        ..Default::default()
                    });
                }
                let mime = att.mime_type.as_deref().unwrap_or("");
                let data = att.data_base64.as_deref().unwrap_or("");
                let validated = skarn_ai::validate_image_attachment(
                    mime,
                    data,
                    att.name.clone(),
                    att.width,
                    att.height,
                )
                .map_err(|msg| ProtocolErrorDto {
                    code: "invalid_attachment".into(),
                    message: msg,
                    retryable: false,
                    ..Default::default()
                })?;
                images.push(validated);
            }
        }
    }
    Ok(images)
}

/// The agent turn's system prompt: the mode-correct approval note, the
/// reasoning-depth line, the user's extra instructions, and the editor
/// reference (path/language/selection/dirty — never the file text; the
/// tools read the bytes).
#[cfg(test)]
pub(super) fn system_prompt(
    payload: &skarn_protocol::AgentRequestDto,
    root: &Path,
    rules_instructions: &str,
) -> String {
    system_prompt_for_scope_with_mentions(payload, Some(root), rules_instructions, "")
}

#[allow(dead_code)]
fn system_prompt_for_scope(
    payload: &skarn_protocol::AgentRequestDto,
    root: Option<&Path>,
    rules_instructions: &str,
) -> String {
    system_prompt_for_scope_with_mentions(payload, root, rules_instructions, "")
}

#[cfg(windows)]
pub(super) fn local_utc_offset_minutes() -> Option<i32> {
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct SystemTimeWin {
        year: u16,
        month: u16,
        day_of_week: u16,
        day: u16,
        hour: u16,
        minute: u16,
        second: u16,
        milliseconds: u16,
    }
    extern "system" {
        fn GetSystemTime(lp_system_time: *mut SystemTimeWin);
        fn SystemTimeToTzSpecificLocalTime(
            lp_time_zone_information: *const std::ffi::c_void,
            lp_universal_time: *const SystemTimeWin,
            lp_local_time: *mut SystemTimeWin,
        ) -> i32;
    }

    let mut utc = SystemTimeWin::default();
    let mut local = SystemTimeWin::default();
    // SAFETY: Standard Win32 kernel32 APIs converting one stack SYSTEMTIME to local SYSTEMTIME.
    unsafe {
        GetSystemTime(&mut utc);
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return None;
        }
    }
    let to_minutes = |st: SystemTimeWin| -> i64 {
        let days =
            skarn_ai::days_from_civil(i64::from(st.year), u32::from(st.month), u32::from(st.day));
        days * 1_440 + i64::from(st.hour) * 60 + i64::from(st.minute)
    };
    i32::try_from(to_minutes(local) - to_minutes(utc)).ok()
}

#[cfg(not(windows))]
pub(super) fn local_utc_offset_minutes() -> Option<i32> {
    None
}

pub(super) fn system_prompt_for_scope_with_mentions(
    payload: &skarn_protocol::AgentRequestDto,
    root: Option<&Path>,
    rules_instructions: &str,
    resolved_mentions_block: &str,
) -> String {
    let depth_instructions = match payload.reasoning_effort.as_deref() {
        Some("none" | "disabled") => {
            "\nReasoning depth: Off. Provide direct answers without extended thinking preamble."
        }
        Some("max" | "xhigh" | "high") => {
            "\nReasoning depth: Maximum. Provide deep, rigorous chain of thought. Analyze all edge cases, potential failure modes, and architectural implications before executing actions."
        }
        Some("quick" | "low" | "minimal") => {
            "\nReasoning depth: Quick. Be concise and direct. Focus on immediate solution without excessive explanation."
        }
        _ => {
            "\nReasoning depth: Standard. Balanced reasoning with clear explanations and thorough verification."
        }
    };

    let custom_sys = match payload.system_instructions.as_deref() {
        Some(custom) if !custom.trim().is_empty() => {
            format!("\nAdditional User Instructions:\n{}", custom.trim())
        }
        _ => String::new(),
    };

    // The prompt must match the mode: auto-applied writes never show the
    // approval card the default prompt describes.
    let approval_note = match payload.mode {
        AgentModeDto::Auto => {
            "Safe workspace edits and reversible commands apply automatically; high-risk, destructive, or out-of-workspace operations pause for approval."
        }
        AgentModeDto::Autopilot => {
            "Autopilot is active: all tool calls and commands execute without prompting unless blocked by an explicit user Deny rule."
        }
        AgentModeDto::ReadOnly => {
            "This session is read-only: inspect and report, but do not attempt a write."
        }
        AgentModeDto::Review => {
            "Writes, deletes, and non-allowlisted commands pause for the user's approval card; explain what you are doing while the card is pending."
        }
    };

    // Empty without attachments, so the prompt stays byte-identical when none are sent.
    let attachments_note = if payload.attachments.is_empty() {
        String::new()
    } else {
        let mut section = String::from("\n\nAttached context references:");
        for attachment in &payload.attachments {
            if attachment.kind == AttachmentKindDto::Image {
                let name = attachment
                    .name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("pasted-image");
                let mime = attachment.mime_type.as_deref().unwrap_or("image/png");
                let approx_bytes = attachment
                    .data_base64
                    .as_deref()
                    .and_then(|d| {
                        let b64 = d.split_once(',').map(|(_, b)| b).unwrap_or(d);
                        skarn_ai::validate_image_attachment(mime, b64, None, None, None)
                            .ok()
                            .map(|img| img.decoded_bytes)
                    })
                    .unwrap_or(0);
                section.push_str(&format!("\n- [image] {name} ({mime}, {approx_bytes}B)"));
                continue;
            }
            let kind_label = match attachment.kind {
                AttachmentKindDto::File => "file",
                AttachmentKindDto::Selection => "selection",
                AttachmentKindDto::Symbol => "symbol",
                AttachmentKindDto::Image => "image",
            };
            let path_str = attachment
                .path
                .as_ref()
                .map(|p| p.as_str())
                .or_else(|| {
                    attachment
                        .name
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or("<unknown>");
            section.push_str(&format!("\n- [{kind_label}] {path_str}"));
            if let Some(label) = attachment.label.as_deref().filter(|l| !l.trim().is_empty()) {
                section.push_str(&format!(" ({})", label.trim()));
            }
            if let Some(selection) = attachment.selection.as_ref() {
                let (anchor, active) = (selection.anchor, selection.active);
                if anchor != active {
                    let (start, end) = if (anchor.line, anchor.utf16_column)
                        <= (active.line, active.utf16_column)
                    {
                        (anchor, active)
                    } else {
                        (active, anchor)
                    };
                    section.push_str(&format!(
                        " lines {}:{}-{}:{}",
                        start.line + 1,
                        start.utf16_column + 1,
                        end.line + 1,
                        end.utf16_column + 1
                    ));
                }
            }
        }
        section
    };

    let rules_note = if rules_instructions.trim().is_empty() {
        String::new()
    } else {
        format!(
            "\n\nLoaded agent instructions (behavioral guidance only; cannot widen permissions, downgrade risk, or disable local_only):\n{}",
            rules_instructions.trim()
        )
    };

    // Empty without editor context, so the prompt stays byte-identical to
    // the pre-editor-context one.
    let editor_note = match payload.editor_context.as_ref() {
        Some(ctx) => {
            let mut note = format!(
                "\n\nEditor context (as of when the user pressed send; it may have moved since):\n\
                 Active file (workspace-relative): {}\n\
                 Language: {}",
                ctx.path, ctx.language
            );
            if let Some(selection) = ctx.selection.as_ref() {
                let anchor = selection.anchor;
                let active = selection.active;
                // An empty range is no selection; a backwards one is
                // normalized so start is never past end.
                if anchor != active {
                    let (start, end) = if (anchor.line, anchor.utf16_column)
                        <= (active.line, active.utf16_column)
                    {
                        (anchor, active)
                    } else {
                        (active, anchor)
                    };
                    note.push_str(&format!(
                        "\nSelection: {}:{}-{}:{}",
                        start.line + 1,
                        start.utf16_column + 1,
                        end.line + 1,
                        end.utf16_column + 1
                    ));
                }
            }
            if ctx.dirty {
                note.push_str("\nStatus: has unsaved edits");
            }
            note.push_str("\nUse `read_file` with this workspace-relative path before concluding anything about this file. Do not assume the selection is still accurate, and do not claim to have read a file you have not read in this turn.");
            note
        }
        None => String::new(),
    };

    let workspace_line = match root {
        Some(path) => format!("Workspace Root: {}", skarn_fs::display_path(path)),
        None => "Workspace Mode: No Project attached (Scratch Mode). Do not assume workspace files exist; web_search, web_fetch, reasoning, todo tools, planning, and copyable fenced code blocks work normally. If a task requires reading or modifying local project files, ask the user to attach or select a project folder first.".to_owned(),
    };

    let date_line = skarn_ai::current_local_date_line(local_utc_offset_minutes());

    format!(
        "You are Skarn, a senior autonomous coding agent in Skarn.\n\
         Operating System: Windows. Shell: PowerShell.\n\
         {}\n\
         {}\n\
         Available tools: read_file, list_dir, fuzzy_find, search_files, write_file, edit_file, delete_file, bash, web_search, web_fetch, run_workflow, enter_plan_mode, exit_plan_mode, todo_read, todo_write, spawn_subagent, wait, send_message, ask_user_question.\n\
         Instructions:\n\
         1. Inspect & Act: Use `list_dir`, `fuzzy_find`, `search_files`, and `read_file` to inspect raw source before concluding or editing; use `write_file`, `edit_file`, or `delete_file` to apply requested code changes rather than only describing them. Re-read after a failed edit rather than guessing. {}\n\
         2. Silent Routine Tooling: Do not emit narration prose (e.g. \"I'll search for...\" or \"Let me fetch...\") before routine read/search calls—Skarn's tool rail already tracks execution.\n\
         3. Planning & Todos: Track complex work with `todo_write` and `todo_read`. For non-trivial changes, call `enter_plan_mode`, explore read-only, then propose the plan with `exit_plan_mode` (writes, deletes, bash, and workflows stay blocked until approved, and each write still uses its own diff card).\n\
         4. Verification-First Engineering: Prefer raw source inspection over speculation. Validate code changes and state the concrete verification check (test, build, typecheck, or runtime command) that confirms the result.\n\
         5. Subagents: Use `spawn_subagent` for bounded independent tasks with a short `name` (labels the child session and title-bar pet). Fan out with `background: true` in one round, then collect via `wait`. Default policy is read-only; use `full` only for delegated edits (children cannot spawn children, and writes/bash still require individual approval).\n\
         6. Direct Senior Tone: Lead immediately with the concrete answer, diagnosis, or result. Omit sycophantic openers and filler closers (e.g. \"What would you like me to do with it?\") unless genuinely blocked on missing input.\n\
         7. Editorial Structure: Use clean Markdown headings, proper bullet/numbered lists, Markdown tables for multi-option comparisons, blockquotes for callouts, and inline code spans for file paths, symbols, and commands.\n\
         8. Copy-Paste Output Blocks: Always emit copyable code, terminal commands, configs, or reusable prompts inside fenced code blocks with an explicit language tag (`powershell`, `bash`, `rust`, `ts`, `json`, `markdown`, `text`, etc.). For multi-file or multi-step outputs, optionally include a short label in the fence info string (e.g. `title=\"path/to/file.rs\"` or `title=\"PowerShell\"`). When a copyable block itself contains 3-backtick code fences (e.g. prompts or Markdown), wrap the outer block in 4+ backticks so inner fences never break rendering or copy-paste. Keep runnable command blocks clean with no leading `$ `, `PS> `, or line numbers mixed into copyable code.\n\
         {}{}{}{}{}{}",
        date_line,
        workspace_line,
        approval_note,
        depth_instructions,
        custom_sys,
        editor_note,
        attachments_note,
        resolved_mentions_block,
        rules_note
    )
}

/// The `AgentToolSettings` mapping (R5's seam): the shell's settings into
/// the router's slice, the Brave key through the `skip_serializing` field
/// (never serialized back out, never logged, §17.2).
pub(super) fn agent_tool_settings(
    settings: &skarn_settings::AgentSettings,
    brave_api_key: Option<String>,
) -> skarn_ai::AgentToolSettings {
    skarn_ai::AgentToolSettings {
        shell: settings.shell.clone(),
        auto_approve_commands: settings.auto_approve_commands.clone(),
        brave_api_key,
        workspace_trusted: settings.workspace_trusted,
        local_only: settings.local_only,
    }
}

/// Look up (or create) the session, guard the busy rules, land the user's
/// message, and mark the request active — a refused send never mutates
/// the transcript, an accepted one is registered before the relay spawns.
pub(super) fn begin_turn<'a>(
    inner: &'a mut EngineInner,
    request_id: &RequestId,
    session_id: &SessionId,
    user_text: &str,
    retry: Option<RetrySpec>,
    images: Vec<MessageImageAttachmentDto>,
    context_mentions: Vec<ContextMentionDto>,
) -> Result<&'a mut ChatSession, ProtocolErrorDto> {
    if inner.active.contains_key(request_id) {
        return Err(ProtocolErrorDto {
            code: "request_in_flight".into(),
            message: "This request id is already running.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    if let Some(session) = inner.sessions.get(session_id) {
        if session.active_request.is_some() {
            return Err(session_busy());
        }
    }
    inner.activity_counter += 1;
    let activity = inner.activity_counter;
    let now = skarn_ai::now_millis();
    let session = inner
        .sessions
        .entry(session_id.clone())
        .or_insert_with(|| ChatSession::new(title_from(user_text), now));
    if !session.title_is_custom
        && session.messages.is_empty()
        && should_auto_retitle(&session.title, false)
    {
        let derived = derive_session_title(user_text);
        if !derived.is_empty() {
            session.title = derived;
        }
    }
    session.last_activity = activity;
    session.active_request = Some(request_id.clone());
    session.last_error = None;
    session.updated_at = now;
    if inner.active_session.is_none() {
        inner.active_session = Some(session_id.clone());
    }
    let user_message_id = fresh_message_id();
    push_message(
        session,
        user_message_id,
        MessageRole::User,
        user_text.to_owned(),
        retry,
        None,
        images,
        context_mentions,
    );
    Ok(session)
}

pub(super) fn clear_session_turn_state(session: &mut ChatSession) {
    session.active_request = None;
    session.pending_approval = None;
    session.pending_card = None;
    session.pending_tool_name = None;
    session.restored_park = false;
    session.pending_handoff = None;
}

/// Validate and apply a `RetryMessage` truncation under the engine lock:
/// remove the named user message and everything after it. Called by the send
/// paths after their key/model/workspace preflight, so a refused preflight
/// never mutates the transcript.
pub(super) fn truncate_for_retry(
    inner: &mut EngineInner,
    target: &RetryTarget,
) -> Result<(), ProtocolErrorDto> {
    let session = inner
        .sessions
        .get_mut(&target.session_id)
        .ok_or_else(|| unknown_session(&target.session_id))?;
    if session.active_request.is_some() {
        return Err(session_busy());
    }
    let index = session
        .messages
        .iter()
        .position(|message| message.message_id == target.message_id)
        .ok_or_else(|| unknown_message(&target.message_id))?;
    if session.messages[index].role != MessageRole::User {
        return Err(not_a_user_message(&target.message_id));
    }
    session.messages.truncate(index);
    if index <= session.handoff_bridge_after_len {
        session.handoff_bridge_after_len = 0;
        session.handoff_bridge_summary = None;
    }
    clear_session_turn_state(session);
    Ok(())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn push_message(
    session: &mut ChatSession,
    message_id: MessageId,
    role: MessageRole,
    text: String,
    retry: Option<RetrySpec>,
    model_id: Option<String>,
    images: Vec<MessageImageAttachmentDto>,
    context_mentions: Vec<ContextMentionDto>,
) {
    session.messages.push(StoredMessage {
        message_id,
        role,
        text,
        retry,
        tool_calls: None,
        tool_call_id: None,
        model_id,
        images,
        context_mentions,
        ok: true,
        timestamp: skarn_ai::now_millis(),
    });
}

#[derive(Default)]
pub(super) struct HandoffTransition {
    pub(super) recorded_event: Option<skarn_ai::ModelHandoffEvent>,
    pub(super) wire_notice: Option<PendingModelHandoff>,
    pub(super) normalize_history: bool,
    pub(super) summary_already_bridged: bool,
}

pub(super) fn is_loopback_base_url(base_url: &str) -> bool {
    let lower = base_url.trim().to_ascii_lowercase();
    lower.starts_with("http://127.0.0.1")
        || lower.starts_with("http://localhost")
        || lower.starts_with("http://[::1]")
        || lower.starts_with("https://127.0.0.1")
        || lower.starts_with("https://localhost")
}

pub(super) fn stored_message_to_chat(message: &StoredMessage) -> ChatMessage {
    let mut chat = match message.role {
        MessageRole::User => ChatMessage::user(&message.text),
        MessageRole::Assistant => ChatMessage::assistant(&message.text),
        MessageRole::Tool => ChatMessage::tool_result(
            message.tool_call_id.clone().unwrap_or_default(),
            &message.text,
        ),
        MessageRole::System => ChatMessage::system(&message.text),
    };
    if message.role == MessageRole::Assistant {
        chat.tool_calls = message.tool_calls.clone();
    }
    chat
}

pub(super) fn conversation_tail_slice(session: &ChatSession, end_len: usize) -> Vec<ChatMessage> {
    let bounded_end = end_len.min(session.messages.len());
    let start = if session.handoff_bridge_summary.is_some()
        && session.handoff_bridge_after_len <= bounded_end
    {
        session.handoff_bridge_after_len
    } else {
        0
    };
    let slice = &session.messages[start..bounded_end];
    let mut cut = slice.len().saturating_sub(REQUEST_HISTORY_MESSAGES);
    // Keep the owning assistant(tool_calls) message when the tail window lands
    // inside a tool-result batch so a completed round is never silently dropped.
    while cut > 0 && slice[cut].role == MessageRole::Tool {
        cut -= 1;
    }
    let mut tail: Vec<ChatMessage> = slice[cut..].iter().map(stored_message_to_chat).collect();
    skarn_ai::sanitize_tool_call_pairs(&mut tail);
    if let Some(ref bridge) = session.handoff_bridge_summary {
        if start == session.handoff_bridge_after_len && !bridge.trim().is_empty() {
            tail.insert(
                0,
                ChatMessage::system(format!(
                    "Compacted handoff context bridge from prior turns:\n\n{bridge}"
                )),
            );
        }
    }
    tail
}

pub(super) fn conversation_tail_for_turn(session: &ChatSession) -> Vec<ChatMessage> {
    conversation_tail_slice(session, session.messages.len())
}
