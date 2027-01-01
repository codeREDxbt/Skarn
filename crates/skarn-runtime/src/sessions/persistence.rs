//! Session persistence, transcript conversion, and durable state mapping helpers.

use super::*;

/// Persisted mode: `Autopilot` is session trust, not a durable mode.
pub(super) fn persist_mode(mode: AgentModeDto) -> AgentModeDto {
    match mode {
        AgentModeDto::Autopilot => AgentModeDto::Review,
        other => other,
    }
}

fn durable_mode(mode: AgentModeDto) -> AgentSessionMode {
    match persist_mode(mode) {
        AgentModeDto::ReadOnly => AgentSessionMode::Explore,
        AgentModeDto::Auto => AgentSessionMode::AutoEdit,
        AgentModeDto::Review | AgentModeDto::Autopilot => AgentSessionMode::Execute,
    }
}

pub(super) fn mode_from_disk(mode: AgentSessionMode) -> AgentModeDto {
    match mode {
        AgentSessionMode::Explore => AgentModeDto::ReadOnly,
        AgentSessionMode::AutoEdit => AgentModeDto::Auto,
        AgentSessionMode::Execute | AgentSessionMode::Plan => AgentModeDto::Review,
    }
}

fn mention_kind_str(kind: skarn_protocol::ContextMentionKindDto) -> &'static str {
    match kind {
        skarn_protocol::ContextMentionKindDto::File => "file",
        skarn_protocol::ContextMentionKindDto::Folder => "folder",
        skarn_protocol::ContextMentionKindDto::Skill => "skill",
        skarn_protocol::ContextMentionKindDto::Rule => "rule",
        skarn_protocol::ContextMentionKindDto::Browser => "browser",
        skarn_protocol::ContextMentionKindDto::Console => "console",
        skarn_protocol::ContextMentionKindDto::Diff => "diff",
        skarn_protocol::ContextMentionKindDto::Selection => "selection",
    }
}

fn mention_kind_from_str(raw: &str) -> skarn_protocol::ContextMentionKindDto {
    match raw {
        "folder" => skarn_protocol::ContextMentionKindDto::Folder,
        "skill" => skarn_protocol::ContextMentionKindDto::Skill,
        "rule" => skarn_protocol::ContextMentionKindDto::Rule,
        "browser" => skarn_protocol::ContextMentionKindDto::Browser,
        "console" => skarn_protocol::ContextMentionKindDto::Console,
        "diff" => skarn_protocol::ContextMentionKindDto::Diff,
        "selection" => skarn_protocol::ContextMentionKindDto::Selection,
        _ => skarn_protocol::ContextMentionKindDto::File,
    }
}

/// One in-memory message as a durable transcript record.
pub(super) fn message_entry(message: &StoredMessage) -> TranscriptEntry {
    let id = message.message_id.as_str().to_owned();
    match message.role {
        MessageRole::User => TranscriptEntry::User {
            id,
            timestamp: message.timestamp,
            content: message.text.clone(),
            images: message
                .images
                .iter()
                .map(|img| TranscriptImageAttachment {
                    id: img.id.clone(),
                    name: img.name.clone(),
                    mime_type: img.mime_type.clone(),
                    width: img.width,
                    height: img.height,
                    size_bytes: img.size_bytes,
                })
                .collect(),
            context_mentions: message
                .context_mentions
                .iter()
                .map(|m| skarn_ai::TranscriptContextMention {
                    kind: mention_kind_str(m.kind).to_owned(),
                    label: m.label.clone(),
                    path: m.path.clone(),
                    metadata: m.metadata.clone(),
                })
                .collect(),
        },
        MessageRole::Assistant | MessageRole::System => TranscriptEntry::Assistant {
            id,
            timestamp: message.timestamp,
            content: message.text.clone(),
            tool_calls: message.tool_calls.clone(),
            model_id: message.model_id.clone(),
        },
        MessageRole::Tool => TranscriptEntry::Tool {
            id,
            timestamp: message.timestamp,
            call_id: message.tool_call_id.clone().unwrap_or_default(),
            ok: message.ok,
            content: message.text.clone(),
        },
    }
}

/// A restored transcript message in the in-memory shape.
pub(super) fn stored_message(message: &ChatMessage, timestamp: u64) -> StoredMessage {
    StoredMessage {
        retry: None,
        message_id: fresh_message_id(),
        role: match message.role {
            skarn_ai::Role::User => MessageRole::User,
            skarn_ai::Role::Assistant => MessageRole::Assistant,
            skarn_ai::Role::Tool => MessageRole::Tool,
            skarn_ai::Role::System => MessageRole::System,
        },
        text: message.content.clone(),
        tool_calls: message.tool_calls.clone(),
        tool_call_id: message.tool_call_id.clone(),
        model_id: None,
        images: Vec::new(),
        context_mentions: Vec::new(),
        ok: true,
        timestamp,
    }
}

/// Restore every durable record, including call batches, result pairing, and persisted user images.
pub(super) fn stored_transcript_with_store(
    store: Option<&AgentSessionStore>,
    session_id: Option<&str>,
    entries: &[TranscriptEntry],
) -> Vec<StoredMessage> {
    entries
        .iter()
        .filter_map(|entry| {
            let (message, ok, model_id, images, context_mentions) = match entry {
                TranscriptEntry::User {
                    content,
                    images,
                    context_mentions,
                    ..
                } => {
                    let restored_images = match (store, session_id) {
                        (Some(store), Some(sid)) => images
                            .iter()
                            .filter_map(|meta| {
                                store
                                    .load_image_attachment(sid, meta)
                                    .map(|preview_data_url| MessageImageAttachmentDto {
                                        id: meta.id.clone(),
                                        name: meta.name.clone(),
                                        mime_type: meta.mime_type.clone(),
                                        width: meta.width,
                                        height: meta.height,
                                        size_bytes: meta.size_bytes,
                                        preview_data_url,
                                    })
                            })
                            .collect(),
                        _ => Vec::new(),
                    };
                    let restored_mentions: Vec<ContextMentionDto> = context_mentions
                        .iter()
                        .map(|m| ContextMentionDto {
                            kind: mention_kind_from_str(&m.kind),
                            label: m.label.clone(),
                            path: m.path.clone(),
                            content: None,
                            metadata: m.metadata.clone(),
                        })
                        .collect();
                    (
                        ChatMessage::user(content),
                        true,
                        None,
                        restored_images,
                        restored_mentions,
                    )
                }
                TranscriptEntry::Assistant {
                    content,
                    tool_calls,
                    model_id,
                    ..
                } => {
                    let mut message = ChatMessage::assistant(content);
                    message.tool_calls = tool_calls.clone();
                    (message, true, model_id.clone(), Vec::new(), Vec::new())
                }
                TranscriptEntry::ToolCalls { calls, .. } => {
                    let mut message = ChatMessage::assistant("");
                    message.tool_calls = Some(calls.clone());
                    (message, true, None, Vec::new(), Vec::new())
                }
                TranscriptEntry::Tool {
                    call_id,
                    content,
                    ok,
                    ..
                } => (
                    ChatMessage::tool_result(call_id, content),
                    *ok,
                    None,
                    Vec::new(),
                    Vec::new(),
                ),
                TranscriptEntry::ModelHandoff { .. } => return None,
            };
            let mut stored = stored_message(&message, entry.timestamp());
            stored.message_id = MessageId::new(entry.id()).unwrap_or_else(|_| fresh_message_id());
            stored.ok = ok;
            stored.model_id = model_id;
            stored.images = images;
            stored.context_mentions = context_mentions;
            Some(stored)
        })
        .collect()
}

#[allow(dead_code)]
fn stored_transcript(entries: &[TranscriptEntry]) -> Vec<StoredMessage> {
    stored_transcript_with_store(None, None, entries)
}

pub(super) fn handoff_event_dto(event: &skarn_ai::ModelHandoffEvent) -> ModelHandoffEventDto {
    ModelHandoffEventDto {
        from_model_id: event.from_model_id.clone(),
        to_model_id: event.to_model_id.clone(),
        mode: match event.mode {
            skarn_ai::ModelHandoffMode::Carried => ModelHandoffModeDto::Carried,
            skarn_ai::ModelHandoffMode::Compacted => ModelHandoffModeDto::Compacted,
        },
        estimated_tokens: event.estimated_tokens,
        timestamp: event.timestamp,
        summary: event.summary.clone(),
    }
}

fn session_error_info_from_protocol(err: &ProtocolErrorDto) -> skarn_ai::SessionErrorInfo {
    skarn_ai::SessionErrorInfo {
        code: err.code.clone(),
        message: err.message.clone(),
        is_auth_error: err.is_auth_error,
        http_status: err.http_status,
    }
}

pub(super) fn protocol_error_from_session_info(
    info: &skarn_ai::SessionErrorInfo,
) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: info.code.clone(),
        message: info.message.clone(),
        retryable: !info.is_auth_error,
        is_auth_error: info.is_auth_error,
        http_status: info.http_status,
    }
}

/// The metadata half of a session write. The auto-approve flag is absent by
/// construction.
pub(super) fn session_state(session_id: &SessionId, session: &ChatSession) -> AgentSessionState {
    let parks = match (&session.pending_approval, &session.pending_card) {
        (Some(approval), Some(card)) => vec![ParkedCard::Approval {
            approval_id: approval.approval_id.as_str().to_owned(),
            tool_name: session
                .pending_tool_name
                .clone()
                .unwrap_or_else(|| fallback_tool_name(card)),
            card: card.clone(),
            request_id: Some(approval.request_id.as_str().to_owned()),
            turn_id: Some(approval.turn_id.as_str().to_owned()),
            created_at: skarn_ai::now_millis(),
        }],
        _ => Vec::new(),
    };
    AgentSessionState {
        schema: skarn_ai::SESSION_SCHEMA,
        session_id: session_id.as_str().to_owned(),
        title: session.title.clone(),
        created_at: session.created_at,
        updated_at: session.updated_at,
        model: session.model.clone(),
        mode: durable_mode(session.mode),
        plan: plan_state_from_live(&skarn_ai::plan::snapshot(&session.plan_store)),
        parks,
        compaction: session.compaction,
        reasoning_effort: session.reasoning_effort.clone(),
        pinned: session.pinned,
        branch_name: session.branch_name.clone(),
        last_error: session
            .last_error
            .as_ref()
            .map(session_error_info_from_protocol),
        project_path: session.project_path.clone(),
        project_name: session.project_name.clone(),
        handoff_events: session.handoff_events.clone(),
        latest_usage: session.latest_usage,
        title_is_custom: session.title_is_custom,
        plane_id: session.plane_id.as_str().to_owned(),
        workspace_isolation: workspace_isolation_to_disk(session.workspace_isolation),
        worktree_path: session.worktree_path.as_deref().map(skarn_fs::display_path),
        worktree_branch: session.worktree_branch.clone(),
        base_repo_root: session
            .base_repo_root
            .as_deref()
            .map(skarn_fs::display_path),
    }
}

pub(super) fn workspace_isolation_to_dto(
    isolation: skarn_ai::WorkspaceIsolation,
) -> skarn_protocol::WorkspaceIsolation {
    match isolation {
        skarn_ai::WorkspaceIsolation::Direct => skarn_protocol::WorkspaceIsolation::Direct,
        skarn_ai::WorkspaceIsolation::Worktree => skarn_protocol::WorkspaceIsolation::Worktree,
    }
}

fn workspace_isolation_to_disk(
    isolation: skarn_protocol::WorkspaceIsolation,
) -> skarn_ai::WorkspaceIsolation {
    match isolation {
        skarn_protocol::WorkspaceIsolation::Direct => skarn_ai::WorkspaceIsolation::Direct,
        skarn_protocol::WorkspaceIsolation::Worktree => skarn_ai::WorkspaceIsolation::Worktree,
    }
}

/// Parse a durable plan body back into a draft. Phase 9b writes the draft
/// as JSON; a record written by an earlier build holds free-form text and
/// loads as a single step rather than being dropped.
pub(super) fn plan_draft_from_disk(raw: &str) -> Option<skarn_ai::PlanDraft> {
    if raw.trim().is_empty() {
        return None;
    }
    match serde_json::from_str::<skarn_ai::PlanDraft>(raw) {
        Ok(draft) if !draft.steps.is_empty() => Some(draft),
        _ => Some(skarn_ai::PlanDraft {
            summary: None,
            steps: vec![raw.to_owned()],
        }),
    }
}

/// The durable half of the live plan store: status, draft (as JSON, so the
/// steps survive a round trip) and timestamp.
fn plan_state_from_live(snapshot: &skarn_ai::PlanSnapshot) -> skarn_ai::PlanState {
    let plan = snapshot
        .plan
        .as_ref()
        .map(|draft| serde_json::to_string(draft).unwrap_or_else(|_| draft.steps.join("\n")));
    let status = match (&snapshot.plan, snapshot.phase) {
        (_, skarn_ai::PlanPhase::Planning) => skarn_ai::PlanStatus::Proposed,
        (None, skarn_ai::PlanPhase::Executing) => skarn_ai::PlanStatus::None,
        (Some(_), skarn_ai::PlanPhase::Executing) => skarn_ai::PlanStatus::Approved,
    };
    skarn_ai::PlanState {
        status,
        plan,
        updated_at: skarn_ai::now_millis(),
    }
}

pub(super) fn session_persistence_error(error: &SkarnError) -> ProtocolErrorDto {
    ProtocolErrorDto {
        code: "session_persistence_failed".into(),
        message: format!("Could not read or write the agent session: {error}"),
        retryable: true,
        ..Default::default()
    }
}

pub(super) fn fresh_turn_id() -> TurnId {
    TurnId::new(Uuid::new_v4().to_string()).expect("uuid is valid")
}

pub(super) fn fresh_message_id() -> MessageId {
    MessageId::new(Uuid::new_v4().to_string()).expect("uuid is valid")
}
