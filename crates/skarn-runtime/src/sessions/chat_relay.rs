//! Plain-chat streaming relay onto the session event log.

use super::*;

// ---------------------------------------------------------------------------
// The chat relay
// ---------------------------------------------------------------------------

pub(super) struct ChatRelayCtx {
    pub(super) log: Arc<EventLog>,
    pub(super) engine: Arc<SessionEngine>,
    pub(super) request_id: RequestId,
    pub(super) session_id: SessionId,
    pub(super) turn_id: TurnId,
    pub(super) message_id: MessageId,
    pub(super) base_url: String,
    pub(super) api_key: String,
    pub(super) request: ChatRequest,
    pub(super) cancel_rx: watch::Receiver<bool>,
}

/// Relays `SkarnClient::stream_chat`'s events onto the protocol channel.
/// Mirrors the egui shell's `spawn_chat` (wiring.rs): the stream runs as
/// its own subtask gated on the cancel watch; the relay stops at the first
/// terminal event and always joins the subtask — an error that never
/// reached the channel is still surfaced (`ChatFailed`), a cancel is
/// silent, and the partial bubble is preserved either way.
pub(super) async fn chat_relay(ctx: ChatRelayCtx) {
    let ChatRelayCtx {
        log,
        engine,
        request_id,
        session_id,
        turn_id,
        message_id,
        base_url,
        api_key,
        request,
        mut cancel_rx,
    } = ctx;
    let client = skarn_ai::SkarnClient::new(&base_url, &api_key);
    let (events_tx, mut events_rx) = mpsc::unbounded_channel::<ChatEvent>();

    // The cancel watch: a user Stop flips it, the request future is dropped
    // (the SSE connection closes), and the subtask resolves `None` so the
    // relay stays silent about the cancel.
    let wire_model_id = request.model.clone();
    let stream = crate::async_rt::spawn(async move {
        tokio::select! {
            _ = cancel_rx.changed() => None,
            result = client.stream_chat(request, events_tx) => Some(result),
        }
    });

    let mut delta_seq: u64 = 0;
    let mut text = String::new();
    let mut delta_buffer = SubagentDeltaBuffer::default();
    let mut terminal: Option<Result<ChatReceipt, SkarnError>> = None;
    let mut key_failed = false;
    while let Some(event) = events_rx.recv().await {
        if engine.fetch_api_key().is_err() {
            key_failed = true;
            delta_buffer.pending.clear();
            stream.abort();
            break;
        }
        delta_buffer.keys = engine
            .subagent_redaction_keys
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match event {
            ChatEvent::Delta(delta) => {
                let delta = delta_buffer.push(&delta, &api_key, false);
                if delta.is_empty() {
                    continue;
                }
                text.push_str(&delta);
                delta_seq += 1;
                log.record_session(
                    FrontendEvent::ChatDelta(ChatDeltaDto {
                        request_id: request_id.clone(),
                        session_id: session_id.clone(),
                        turn_id: turn_id.clone(),
                        message_id: message_id.clone(),
                        sequence: delta_seq,
                        text: delta,
                    }),
                    Some(request_id.clone()),
                    session_id.clone(),
                );
            }
            // Plain chat never arms tools (`ChatRequest::tools` is `None`),
            // so a tool-call fragment cannot arrive here — defensive skip.
            ChatEvent::ToolCallDelta { .. } => continue,
            ChatEvent::Done(receipt) => {
                terminal = Some(Ok(receipt));
                break;
            }
            ChatEvent::Error(error) => {
                terminal = Some(Err(error));
                break;
            }
        }
    }

    let tail = delta_buffer.push("", &api_key, true);
    if !tail.is_empty() {
        text.push_str(&tail);
        delta_seq += 1;
        log.record_session(
            FrontendEvent::ChatDelta(ChatDeltaDto {
                request_id: request_id.clone(),
                session_id: session_id.clone(),
                turn_id: turn_id.clone(),
                message_id: message_id.clone(),
                sequence: delta_seq,
                text: tail,
            }),
            Some(request_id.clone()),
            session_id.clone(),
        );
    }

    // Always join the stream task: when it resolved normally its terminal
    // event was already relayed; a cancel resolved `None` (silent by
    // design); a panicking subtask is surfaced as a `ChatFailed` (never a
    // silent cancel, PLAN.md §8).
    let outcome = if key_failed {
        Some(Err(SkarnError::Other(
            "Credential store unavailable; stream stopped.".into(),
        )))
    } else {
        match stream.await {
            Ok(joined) => terminal.or(joined),
            Err(join_error) => Some(Err(SkarnError::Other(format!(
                "chat worker died: {join_error}"
            )))),
        }
    };
    match outcome {
        Some(Ok(receipt)) => {
            // Finalize the bubble first, then announce: a bootstrap taken
            // after the event is consistent with the transcript.
            engine.finish_chat(
                &request_id,
                &session_id,
                Some((
                    message_id.clone(),
                    text.clone(),
                    Some(wire_model_id.clone()),
                )),
                None,
            );
            log.record_session(
                FrontendEvent::ChatCompleted(ChatCompletedDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id: message_id.clone(),
                    text,
                    total_tokens: u64::from(receipt.prompt_tokens)
                        + u64::from(receipt.completion_tokens),
                    cost_usd: receipt.cost_usd,
                    model_id: Some(wire_model_id),
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
            crate::async_rt::spawn_blocking(move || engine.kick_queue(log, &session_id));
        }
        Some(Err(error)) => {
            // Keep the partial bubble (the frontend's Retry drops it; the
            // transcript keeps the user turn either way).
            let assistant = if text.is_empty() {
                None
            } else {
                Some((message_id, text.clone(), Some(wire_model_id)))
            };
            let keys = engine
                .subagent_redaction_keys
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone();
            let mut error = to_protocol_error(&error, "");
            error.message = redact_with_keys(&error.message, &keys);
            engine.finish_chat(&request_id, &session_id, assistant, Some(error.clone()));
            engine.pause_queue(&session_id);
            log.record_session(
                FrontendEvent::ChatFailed(ChatFailedDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id,
                    error,
                }),
                Some(request_id),
                session_id.clone(),
            );
        }
        // `None`: cancelled — the partial bubble is preserved (an empty
        // partial adds no transcript entry) and the stop is silent (Phase
        // R1: a user stop is never a ChatError).
        None => {
            let assistant = if text.is_empty() {
                None
            } else {
                Some((
                    message_id.clone(),
                    text.clone(),
                    Some(wire_model_id.clone()),
                ))
            };
            engine.finish_chat(&request_id, &session_id, assistant, None);
            engine.pause_queue(&session_id);
            log.record_session(
                FrontendEvent::ChatCompleted(ChatCompletedDto {
                    request_id: request_id.clone(),
                    session_id: session_id.clone(),
                    turn_id: turn_id.clone(),
                    message_id: message_id.clone(),
                    text,
                    total_tokens: 0,
                    cost_usd: 0.0,
                    model_id: Some(wire_model_id),
                }),
                Some(request_id.clone()),
                session_id.clone(),
            );
        }
    }
}
