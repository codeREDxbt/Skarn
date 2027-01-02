//! Chat streaming (SSE), non-streaming completion, ghost text, and tool probing.

use std::time::Instant;

use futures_util::StreamExt;
use skarn_core::SkarnError;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::chat_types::ToolSpec;
use crate::reasoning::normalize_reasoning_effort;
use crate::types::{ChatEvent, ChatMessage, ChatReceipt, ChatRequest};

use super::adaptation::{build_chat_payload, PayloadAdaptation};
use super::errors::{
    classify_probe_error, duplicate_error, retry_delay, safe_provider_label, timeout_error,
    with_jitter, ToolProbeOutcome,
};
use super::handoff::split_leading_think_blocks;
use super::wire::{ChatChunk, ChunkDelta, CompletionResponse, Usage};
use super::{SkarnClient, READ_TIMEOUT};

/// The SSE sentinel that terminates a chat stream.
const DONE_SENTINEL: &str = "[DONE]";
/// The instruction that turns a chat model into a completion engine for
/// ghost text: continuation only, never prose.
const GHOST_SYSTEM_PROMPT: &str = "You are an inline code completion engine. You are given the code before the caret. Reply with ONLY the continuation that could be typed next at the caret — no prose, no explanation, no code fences, no repetition of the given code.";

impl SkarnClient {
    /// `POST {base_url}/v1/chat/completions` with `stream: true`.
    ///
    /// Consumes the SSE body: one [`ChatEvent::Delta`] per content delta,
    /// [`ChatEvent::Done`] on the `[DONE]` sentinel, and the receipt is both
    /// sent on the channel and returned. On any failure the same error is
    /// sent as [`ChatEvent::Error`] before being returned.
    ///
    /// A broken stream may be retried before any content or tool-call fragment
    /// is emitted. Once output is visible, replay would duplicate it and is
    /// never attempted.
    pub async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::UnboundedSender<ChatEvent>,
    ) -> Result<ChatReceipt, SkarnError> {
        let request_id = Uuid::new_v4();
        let started = Instant::now();
        let url = self.chat_completions_url();
        let mut body = req.clone().with_stream(true);
        body.reasoning_effort = body
            .reasoning_effort
            .as_deref()
            .and_then(normalize_reasoning_effort);
        let mut adapt = PayloadAdaptation::for_request(&self.base_url, &body);

        let mut stream_retries = 0;
        let mut param_retries = 0;
        'attempt: loop {
            let payload = (!adapt.is_passthrough(&body)).then(|| build_chat_payload(&body, &adapt));
            let response = match self
                .send_with_retry(
                    "chat stream",
                    Some(req.model.as_str()),
                    self.stream_response_timeout,
                    || {
                        let req_builder = self.apply_provider_headers(self.http.post(&url));
                        if let Some(ref custom_payload) = payload {
                            req_builder.json(custom_payload)
                        } else {
                            req_builder.json(&body)
                        }
                    },
                )
                .await
            {
                Ok(response) => response,
                Err(err) => {
                    if param_retries < 4 && adapt.adapt_on_rejection(&err.to_string()) {
                        param_retries += 1;
                        continue 'attempt;
                    }
                    let _ = send_event(&tx, ChatEvent::Error(duplicate_error(&err)));
                    return Err(err);
                }
            };

            // Receipt inputs: the last `usage` the gateway sent, and the raw
            // character counts for the chars/4 fallback (RISKS.md §3).
            let prompt_chars: usize = req.messages.iter().map(|m| m.content.chars().count()).sum();
            let mut usage: Option<Usage> = None;
            let mut completion_chars: usize = 0;
            let mut in_reasoning = false;
            let mut think_splitter = crate::sse::ThinkTagStreamSplitter::new();
            let mut emitted = false;
            let mut saw_finish_reason = false;

            let mut buffer: Vec<u8> = Vec::new();
            let mut stream = response.bytes_stream();

            while let Some(chunk_result) = stream.next().await {
                let chunk = match chunk_result {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        if !emitted && !tx.is_closed() && stream_retries < self.max_net_retries {
                            let delay =
                                with_jitter(retry_delay(self.net_retry_delay, stream_retries));
                            stream_retries += 1;
                            tokio::time::sleep(delay).await;
                            continue 'attempt;
                        }
                        let error = if err.is_timeout() {
                            timeout_error("chat stream read", READ_TIMEOUT)
                        } else {
                            SkarnError::Net("stream read failed: connection interrupted".into())
                        };
                        let _ = send_event(&tx, ChatEvent::Error(duplicate_error(&error)));
                        return Err(error);
                    }
                };
                buffer.extend_from_slice(&chunk);

                loop {
                    match crate::sse::parse_sse_event(&buffer) {
                        Err(err) => {
                            let _ = send_event(&tx, ChatEvent::Error(duplicate_error(&err)));
                            return Err(err);
                        }
                        Ok(None) => break, // incomplete event: wait for more bytes
                        Ok(Some((event, consumed))) => {
                            buffer.drain(..consumed);
                            let Some(data) = event.data else {
                                continue; // fieldless/comment-only event
                            };
                            if data.trim().is_empty() {
                                continue;
                            }
                            if data == DONE_SENTINEL {
                                let flushed = think_splitter.flush();
                                if !flushed.reasoning.is_empty() {
                                    if !in_reasoning {
                                        in_reasoning = true;
                                        let _ =
                                            send_event(&tx, ChatEvent::Delta("<think>".to_owned()));
                                    }
                                    let _ = send_event(&tx, ChatEvent::Delta(flushed.reasoning));
                                }
                                if in_reasoning {
                                    let _ = send_event(
                                        &tx,
                                        ChatEvent::Delta("</think>\n\n".to_owned()),
                                    );
                                }
                                if !flushed.visible.is_empty() {
                                    let _ = send_event(&tx, ChatEvent::Delta(flushed.visible));
                                }
                                let receipt = build_receipt(
                                    &req,
                                    request_id,
                                    started,
                                    usage,
                                    prompt_chars,
                                    completion_chars,
                                );
                                send_event(&tx, ChatEvent::Done(receipt.clone()))?;
                                return Ok(receipt);
                            }
                            let chunk: ChatChunk = match serde_json::from_str(&data) {
                                Ok(chunk) => chunk,
                                Err(err) => {
                                    if let Ok(val) =
                                        serde_json::from_str::<serde_json::Value>(&data)
                                    {
                                        if let Some(msg) = extract_stream_error_message(&val) {
                                            let truncated: String = msg
                                                .chars()
                                                .take(super::http::MAX_ERROR_BODY_CHARS)
                                                .collect();
                                            let error = SkarnError::Ai(format!(
                                                "gateway error: {}",
                                                self.redact(&truncated)
                                            ));
                                            let _ = send_event(
                                                &tx,
                                                ChatEvent::Error(duplicate_error(&error)),
                                            );
                                            return Err(error);
                                        }
                                    }
                                    let error = SkarnError::Ai(format!(
                                        "malformed stream chunk: {}",
                                        self.redact(&err.to_string())
                                    ));
                                    let _ =
                                        send_event(&tx, ChatEvent::Error(duplicate_error(&error)));
                                    return Err(error);
                                }
                            };
                            if let Some(chunk_usage) = chunk.usage {
                                usage = Some(chunk_usage);
                            }
                            let first_choice = chunk.choices.first();
                            if first_choice
                                .and_then(|choice| choice.finish_reason.as_deref())
                                .is_some_and(|reason| !reason.is_empty())
                            {
                                saw_finish_reason = true;
                            }
                            let delta = first_choice.and_then(|choice| choice.delta.as_ref());

                            let reasoning_owned = delta.and_then(ChunkDelta::reasoning_text);
                            let reasoning_opt =
                                reasoning_owned.as_deref().filter(|s| !s.is_empty());

                            let content_opt = delta
                                .and_then(|d| d.content.as_deref())
                                .or_else(|| delta.and_then(|d| d.text.as_deref()))
                                .or_else(|| first_choice.and_then(|c| c.text.as_deref()))
                                .or_else(|| {
                                    first_choice.and_then(|c| {
                                        c.message.as_ref().and_then(|m| m.content.as_deref())
                                    })
                                })
                                .filter(|s| !s.is_empty());

                            if let Some(reasoning) = reasoning_opt {
                                emitted = true;
                                if !in_reasoning {
                                    in_reasoning = true;
                                    send_event(&tx, ChatEvent::Delta("<think>".to_owned()))?;
                                }
                                completion_chars += reasoning.chars().count();
                                send_event(&tx, ChatEvent::Delta(reasoning.to_owned()))?;
                            }

                            if let Some(content) = content_opt {
                                emitted = true;
                                completion_chars += content.chars().count();
                                let split = think_splitter.push(content);
                                if !split.reasoning.is_empty() {
                                    if !in_reasoning {
                                        in_reasoning = true;
                                        send_event(&tx, ChatEvent::Delta("<think>".to_owned()))?;
                                    }
                                    send_event(&tx, ChatEvent::Delta(split.reasoning))?;
                                }
                                if !split.visible.is_empty() {
                                    if in_reasoning {
                                        in_reasoning = false;
                                        send_event(
                                            &tx,
                                            ChatEvent::Delta("</think>\n\n".to_owned()),
                                        )?;
                                    }
                                    send_event(&tx, ChatEvent::Delta(split.visible))?;
                                }
                            }

                            let delta_fragments = delta.and_then(|d| d.tool_calls.as_deref());
                            if let Some(fragments) = delta_fragments {
                                let mut emitted_call_in_chunk = false;
                                for fragment in fragments {
                                    let function = fragment.function.as_ref();
                                    let arguments = function
                                        .and_then(|function| function.arguments.as_deref())
                                        .unwrap_or_default();
                                    let name = function.and_then(|function| function.name.clone());
                                    let meaningful = fragment
                                        .id
                                        .as_deref()
                                        .is_some_and(|id| !id.trim().is_empty())
                                        || name
                                            .as_deref()
                                            .is_some_and(|name| !name.trim().is_empty())
                                        || !arguments.is_empty();
                                    if !meaningful {
                                        continue; // empty trailing fragment
                                    }
                                    if !emitted_call_in_chunk {
                                        emitted_call_in_chunk = true;
                                        let flushed = think_splitter.flush();
                                        if !flushed.reasoning.is_empty() {
                                            if !in_reasoning {
                                                in_reasoning = true;
                                                send_event(
                                                    &tx,
                                                    ChatEvent::Delta("<think>".to_owned()),
                                                )?;
                                            }
                                            send_event(&tx, ChatEvent::Delta(flushed.reasoning))?;
                                        }
                                        if in_reasoning {
                                            in_reasoning = false;
                                            send_event(
                                                &tx,
                                                ChatEvent::Delta("</think>\n\n".to_owned()),
                                            )?;
                                        }
                                        if !flushed.visible.is_empty() {
                                            send_event(&tx, ChatEvent::Delta(flushed.visible))?;
                                        }
                                    }
                                    emitted = true;
                                    send_event(
                                        &tx,
                                        ChatEvent::ToolCallDelta {
                                            // Gateways that omit `index` (single-call
                                            // responses) land in slot 0.
                                            index: fragment.index.unwrap_or(0),
                                            id: fragment.id.clone(),
                                            name,
                                            arguments: arguments.to_owned(),
                                        },
                                    )?;
                                }
                            } else if let Some(complete_calls) = first_choice
                                .and_then(|c| c.message.as_ref())
                                .and_then(|m| m.tool_calls.as_deref())
                            {
                                // Some gateways emit full `message.tool_calls` on the final SSE frame.
                                for (idx, call) in complete_calls.iter().enumerate() {
                                    if call.id.trim().is_empty()
                                        && call.name.trim().is_empty()
                                        && call.arguments.is_empty()
                                    {
                                        continue;
                                    }
                                    if in_reasoning {
                                        in_reasoning = false;
                                        send_event(
                                            &tx,
                                            ChatEvent::Delta("</think>\n\n".to_owned()),
                                        )?;
                                    }
                                    emitted = true;
                                    send_event(
                                        &tx,
                                        ChatEvent::ToolCallDelta {
                                            index: idx,
                                            id: (!call.id.trim().is_empty())
                                                .then(|| call.id.clone()),
                                            name: (!call.name.trim().is_empty())
                                                .then(|| call.name.clone()),
                                            arguments: call.arguments.clone(),
                                        },
                                    )?;
                                }
                            }
                        }
                    }
                }
            }

            if saw_finish_reason {
                let flushed = think_splitter.flush();
                if !flushed.reasoning.is_empty() {
                    if !in_reasoning {
                        in_reasoning = true;
                        let _ = send_event(&tx, ChatEvent::Delta("<think>".to_owned()));
                    }
                    let _ = send_event(&tx, ChatEvent::Delta(flushed.reasoning));
                }
                if in_reasoning {
                    let _ = send_event(&tx, ChatEvent::Delta("</think>\n\n".to_owned()));
                }
                if !flushed.visible.is_empty() {
                    completion_chars += flushed.visible.chars().count();
                    let _ = send_event(&tx, ChatEvent::Delta(flushed.visible));
                }
                let receipt = build_receipt(
                    &req,
                    request_id,
                    started,
                    usage,
                    prompt_chars,
                    completion_chars,
                );
                send_event(&tx, ChatEvent::Done(receipt.clone()))?;
                return Ok(receipt);
            }
            if !emitted && !tx.is_closed() && stream_retries < self.max_net_retries {
                let delay = with_jitter(retry_delay(self.net_retry_delay, stream_retries));
                stream_retries += 1;
                tokio::time::sleep(delay).await;
                continue 'attempt;
            }
            // The body ended without the `[DONE]` sentinel or a `finish_reason`:
            // the reply was truncated (RISKS.md §3). Never report a receipt we cannot trust.
            let error = SkarnError::Ai("stream closed before [DONE]".into());
            let _ = send_event(&tx, ChatEvent::Error(duplicate_error(&error)));
            return Err(error);
        }
    }

    /// `POST {base_url}/v1/chat/completions` with `stream: false` — one
    /// ghost-text completion (ARCHITECTURE.md §10.6, PLAN.md §6.4).
    ///
    /// `model` is the caller's choice (the shell passes the active model);
    /// `prompt` is the editor's up-to-caret prefix. The reply's first
    /// choice content is the suggestion, trimmed. Empty or whitespace-only
    /// content is `Ok(None)`: a suggestion of nothing is no suggestion.
    ///
    /// Non-streaming on purpose — a ghost completion is short and the
    /// editor needs the whole string in one piece to paint at the caret.
    /// Receipts for ghost completions are not returned: PLAN.md §6.4 keeps
    /// the cost meter fed by the `usage` of the *chat* stream; the shell
    /// can add ghost receipts to the total via the response length if the
    /// owner asks for it.
    pub async fn ghost_complete(
        &self,
        model: &str,
        prompt: &str,
    ) -> Result<Option<String>, SkarnError> {
        let url = self.chat_completions_url();
        let body = ChatRequest::new(
            model,
            vec![
                ChatMessage::system(GHOST_SYSTEM_PROMPT),
                ChatMessage::user(prompt),
            ],
        );

        let response = self
            .send_with_retry(
                "ghost completion",
                Some(model),
                self.request_timeout,
                || {
                    self.apply_provider_headers(self.http.post(&url))
                        .json(&body)
                },
            )
            .await?;
        let reply: CompletionResponse = self.read_json(response, "ghost completion").await?;

        Ok(reply
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message)
            .map(|message| message.content.unwrap_or_default())
            .map(|content| content.trim().to_owned())
            .filter(|content| !content.is_empty()))
    }

    /// `POST {base_url}/v1/chat/completions` with `stream: false` — the
    /// whole assistant reply in one piece: the content plus, when the
    /// model invoked tools, the complete `tool_calls` of the message
    /// (ARCHITECTURE.md §17.6 non-streaming shape). `Ok(None)` when the
    /// gateway returns no choices.
    ///
    /// The agent loop itself streams (§17.3 — it needs live deltas for
    /// the chat bubble); this is the non-streaming seam for callers that
    /// want a finished message in one shot. `req.stream` is forced off
    /// regardless of what the caller left in it. Tool arguments stay raw
    /// JSON strings — the router (Phase 5b) parses them against the
    /// schema, never this layer.
    pub async fn complete_chat(&self, req: ChatRequest) -> Result<Option<ChatMessage>, SkarnError> {
        let url = self.chat_completions_url();
        let mut body = req.with_stream(false);
        body.reasoning_effort = body
            .reasoning_effort
            .as_deref()
            .and_then(normalize_reasoning_effort);
        let mut adapt = PayloadAdaptation::for_request(&self.base_url, &body);
        let mut param_retries = 0;

        let response = loop {
            let payload = (!adapt.is_passthrough(&body)).then(|| build_chat_payload(&body, &adapt));
            match self
                .send_with_retry(
                    "chat completion",
                    Some(body.model.as_str()),
                    self.request_timeout,
                    || {
                        let req_builder = self.apply_provider_headers(self.http.post(&url));
                        if let Some(ref custom_payload) = payload {
                            req_builder.json(custom_payload)
                        } else {
                            req_builder.json(&body)
                        }
                    },
                )
                .await
            {
                Ok(response) => break response,
                Err(err) if param_retries < 4 && adapt.adapt_on_rejection(&err.to_string()) => {
                    param_retries += 1;
                }
                Err(err) => return Err(err),
            }
        };
        let reply: CompletionResponse = self.read_json(response, "chat completion").await?;

        Ok(reply
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message)
            .map(|message| {
                let mut reply = ChatMessage::assistant(message.content.unwrap_or_default());
                reply.tool_calls = message.tool_calls;
                reply
            }))
    }

    /// Run a non-streaming minimal benign tool-call probe via [`Self::complete_chat`]
    /// to verify whether `model` accepts a tool manifest and emits `tool_calls`.
    ///
    /// Uses a 160-token budget (32 tokens was insufficient for real endpoints
    /// such as NVIDIA Mistral). Treats 404/410/capability errors or missing
    /// `tool_calls` as failed validation, never as proof of support.
    pub async fn probe_tool_capability(&self, model: &str) -> Result<ToolProbeOutcome, SkarnError> {
        let probe_tool = ToolSpec::new(
            "skarn_probe_echo",
            "Return the provided text verbatim to verify tool calling support.",
            serde_json::json!({
                "type": "object",
                "properties": {
                    "text": {
                        "type": "string",
                        "description": "Short confirmation word."
                    }
                },
                "required": ["text"],
                "additionalProperties": false
            }),
        );
        let mut req = ChatRequest::new(
            model,
            vec![
                ChatMessage::system(
                    "You are verifying tool calling capability. Call the `skarn_probe_echo` tool once with {\"text\":\"ok\"}. Do not answer with plain text.",
                ),
                ChatMessage::user(
                    "Verify tool calling by invoking skarn_probe_echo with text \"ok\".",
                ),
            ],
        )
        .with_tools(vec![probe_tool])
        .with_temperature(0.0);
        req.max_tokens = Some(160);

        let first = self.complete_chat(req.clone()).await;
        let outcome = match first {
            Ok(Some(message)) => {
                if message
                    .tool_calls
                    .as_ref()
                    .is_some_and(|calls| !calls.is_empty())
                {
                    Ok(ToolProbeOutcome::Supported)
                } else {
                    // Reasoning models often burn a 160-token probe budget on internal
                    // reasoning tokens before emitting `tool_calls`. Retry once with 1024.
                    let (_, visible) = split_leading_think_blocks(&message.content);
                    if message.content.trim().is_empty()
                        || message.content.contains("<think")
                        || visible.chars().count() < 16
                    {
                        let mut expanded = req;
                        expanded.max_tokens = Some(1024);
                        match self.complete_chat(expanded).await {
                            Ok(Some(retry_msg))
                                if retry_msg
                                    .tool_calls
                                    .as_ref()
                                    .is_some_and(|calls| !calls.is_empty()) =>
                            {
                                return Ok(ToolProbeOutcome::Supported);
                            }
                            Ok(_) => {}
                            Err(err) => return classify_probe_error(err, &self.base_url, model),
                        }
                    }
                    Ok(ToolProbeOutcome::Inconclusive(format!(
                        "Model '{model}' at {} responded without emitting a tool call during capability verification.",
                        safe_provider_label(&self.base_url)
                    )))
                }
            }
            Ok(None) => Ok(ToolProbeOutcome::Inconclusive(format!(
                "Provider {} returned no choices when verifying tool capability for model '{model}'.",
                safe_provider_label(&self.base_url)
            ))),
            Err(err) => return classify_probe_error(err, &self.base_url, model),
        };
        outcome
    }
}

fn extract_stream_error_message(val: &serde_json::Value) -> Option<&str> {
    val.get("error")
        .and_then(|e| {
            e.get("message")
                .and_then(|m| m.as_str())
                .or_else(|| e.as_str())
        })
        .or_else(|| val.get("detail").and_then(|d| d.as_str()))
}

/// Send an event, failing loudly if the UI dropped the channel: continuing to
/// stream into a dead receiver would burn gateway tokens for nothing.
fn send_event(tx: &mpsc::UnboundedSender<ChatEvent>, event: ChatEvent) -> Result<(), SkarnError> {
    tx.send(event)
        .map_err(|_| SkarnError::Ai("chat event receiver dropped".into()))
}

/// Build the receipt from the gateway's `usage` (exact) or chars/4
/// (estimated) — RISKS.md §3.
fn build_receipt(
    req: &ChatRequest,
    request_id: Uuid,
    started: Instant,
    usage: Option<Usage>,
    prompt_chars: usize,
    completion_chars: usize,
) -> ChatReceipt {
    let estimated = match &usage {
        Some(usage) => usage.prompt_tokens.is_none() || usage.completion_tokens.is_none(),
        None => true,
    };
    let prompt_tokens = usage
        .as_ref()
        .and_then(|usage| usage.prompt_tokens)
        .unwrap_or((prompt_chars / 4) as u32);
    let cache_read_tokens = usage
        .as_ref()
        .and_then(|usage| {
            usage
                .cache_read_tokens
                .or_else(|| usage.prompt_tokens_details.as_ref()?.cached_tokens)
        })
        .unwrap_or(0);
    let completion_tokens = usage
        .as_ref()
        .and_then(|usage| usage.completion_tokens)
        .unwrap_or((completion_chars / 4) as u32);
    let cost_usd = usage.and_then(|usage| usage.cost_usd).unwrap_or(0.0);

    ChatReceipt {
        request_id,
        model: req.model.clone(),
        prompt_tokens,
        cache_read_tokens,
        completion_tokens,
        cost_usd,
        duration_ms: started.elapsed().as_millis() as u32,
        estimated,
    }
}
