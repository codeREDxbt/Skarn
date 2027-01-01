//! Chat messages, requests, streaming events, receipts, and connection status.

use std::fmt;

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use skarn_core::SkarnError;

use crate::chat_types::{ToolCall, ToolSpec};
use crate::reasoning::normalize_reasoning_effort;

use super::image::{scrub_image_data_urls, validate_image_attachment, ImageAttachment};
use super::model::ModelId;

/// A chat role (wire names are lowercase, OpenAI-compatible).
///
/// `Tool` is the tool-result role (ARCHITECTURE.md §17.6): a message with
/// this role carries `tool_call_id` and the tool's output content.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

/// One message in a chat conversation.
///
/// The agent loop grows this additively (ARCHITECTURE.md §17.6): an
/// assistant message may carry `tool_calls` (the model's tool invocations),
/// and a tool-result message carries `tool_call_id`. Both are `None` for
/// every pre-agent message, so old transcripts deserialize unchanged.
/// Multimodal image attachments serialize as OpenAI-compatible content blocks
/// when present, while keeping plain string `content` for text-only messages.
#[derive(Clone, PartialEq)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    /// Assistant-side tool invocations (`None` on plain messages).
    pub tool_calls: Option<Vec<ToolCall>>,
    /// The call this tool-result message answers (tool role only).
    pub tool_call_id: Option<String>,
    /// Multimodal image attachments for this message (empty on text-only messages).
    pub images: Vec<ImageAttachment>,
}

impl fmt::Debug for ChatMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let image_summaries: Vec<String> = self
            .images
            .iter()
            .map(ImageAttachment::redaction_summary)
            .collect();
        f.debug_struct("ChatMessage")
            .field("role", &self.role)
            .field("content", &scrub_image_data_urls(&self.content))
            .field("tool_calls", &self.tool_calls)
            .field("tool_call_id", &self.tool_call_id)
            .field("images", &image_summaries)
            .finish()
    }
}

impl Serialize for ChatMessage {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        let mut fields = 2;
        if self.tool_calls.is_some() {
            fields += 1;
        }
        if self.tool_call_id.is_some() {
            fields += 1;
        }
        let mut map = serializer.serialize_map(Some(fields))?;
        map.serialize_entry("role", &self.role)?;
        if self.images.is_empty() {
            map.serialize_entry("content", &self.content)?;
        } else {
            let mut parts: Vec<serde_json::Value> = Vec::with_capacity(self.images.len() + 1);
            if !self.content.is_empty() {
                parts.push(serde_json::json!({
                    "type": "text",
                    "text": self.content,
                }));
            }
            for img in &self.images {
                parts.push(serde_json::json!({
                    "type": "image_url",
                    "image_url": { "url": img.to_data_url() },
                }));
            }
            map.serialize_entry("content", &parts)?;
        }
        if let Some(ref tool_calls) = self.tool_calls {
            map.serialize_entry("tool_calls", tool_calls)?;
        }
        if let Some(ref tool_call_id) = self.tool_call_id {
            map.serialize_entry("tool_call_id", tool_call_id)?;
        }
        map.end()
    }
}

#[derive(Deserialize)]
struct RawChatMessage {
    role: Role,
    #[serde(default)]
    content: serde_json::Value,
    #[serde(default)]
    tool_calls: Option<Vec<ToolCall>>,
    #[serde(default)]
    tool_call_id: Option<String>,
    #[serde(default)]
    images: Vec<ImageAttachment>,
}

impl<'de> Deserialize<'de> for ChatMessage {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawChatMessage::deserialize(deserializer)?;
        let mut content = String::new();
        let mut images = raw.images;

        match raw.content {
            serde_json::Value::String(s) => {
                content = s;
            }
            serde_json::Value::Array(parts) => {
                for part in parts {
                    let kind = part.get("type").and_then(serde_json::Value::as_str);
                    if kind == Some("text") {
                        if let Some(text) = part.get("text").and_then(serde_json::Value::as_str) {
                            if !content.is_empty() {
                                content.push('\n');
                            }
                            content.push_str(text);
                        }
                    } else if kind == Some("image_url") {
                        if let Some(url) = part
                            .get("image_url")
                            .and_then(|u| u.get("url"))
                            .and_then(serde_json::Value::as_str)
                        {
                            if let Some(rest) = url.strip_prefix("data:") {
                                if let Some((header, _)) = rest.split_once(',') {
                                    let mime = header.split(';').next().unwrap_or("");
                                    if let Ok(img) =
                                        validate_image_attachment(mime, url, None, None, None)
                                    {
                                        images.push(img);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            _ => {}
        }

        Ok(ChatMessage {
            role: raw.role,
            content,
            tool_calls: raw.tool_calls,
            tool_call_id: raw.tool_call_id,
            images,
        })
    }
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    pub fn user_with_images(content: impl Into<String>, images: Vec<ImageAttachment>) -> Self {
        Self {
            role: Role::User,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            images,
        }
    }

    pub fn with_images(mut self, images: Vec<ImageAttachment>) -> Self {
        self.images = images;
        self
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            images: Vec::new(),
        }
    }

    /// A tool-result message (ARCHITECTURE.md §17.3: results are appended
    /// as `{ role: "tool", tool_call_id, content }` and fed back into the
    /// next request).
    pub fn tool_result(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            role: Role::Tool,
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            images: Vec::new(),
        }
    }
}

/// A chat completion request (`POST /v1/chat/completions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    pub model: ModelId,
    pub messages: Vec<ChatMessage>,
    pub temperature: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    pub stream: bool,
    /// The tool manifest (ARCHITECTURE.md §17.3: every agent request arms
    /// the full fixed manifest; plain chat sends `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<ToolSpec>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
}

impl ChatRequest {
    /// New request with a default temperature of 0.7 and streaming off.
    /// `stream_chat` always sets `stream: true` on the wire regardless.
    pub fn new(model: impl Into<ModelId>, messages: Vec<ChatMessage>) -> Self {
        Self {
            model: model.into(),
            messages,
            temperature: 0.7,
            max_tokens: None,
            stream: false,
            tools: None,
            reasoning_effort: None,
        }
    }

    /// Builder-style override of temperature.
    pub fn with_temperature(mut self, temperature: f32) -> Self {
        self.temperature = temperature;
        self
    }

    /// Builder-style override of reasoning effort, normalizing Skarn UI labels
    /// (`quick`, `standard`, `max`) to OpenAI-compatible wire values.
    pub fn with_reasoning_effort(mut self, reasoning_effort: Option<String>) -> Self {
        self.reasoning_effort = reasoning_effort
            .as_deref()
            .and_then(normalize_reasoning_effort);
        self
    }

    /// Builder-style override of the `stream` flag.
    pub fn with_stream(mut self, stream: bool) -> Self {
        self.stream = stream;
        self
    }

    /// Builder-style override of the tool manifest (agent mode).
    pub fn with_tools(mut self, tools: Vec<ToolSpec>) -> Self {
        self.tools = Some(tools);
        self
    }
}

/// An event emitted on the chat channel while a completion streams.
#[derive(Debug)]
pub enum ChatEvent {
    /// One content delta from the model.
    Delta(String),
    /// A streaming fragment of a tool call (ARCHITECTURE.md §17.6: the
    /// same accumulate-then-parse pattern as content deltas — the
    /// arguments arrive as partial JSON across many deltas). `index`
    /// identifies which call of the response is growing.
    ToolCallDelta {
        /// The call's position in the response's `tool_calls` array.
        index: usize,
        /// The call id, present only on the first fragment of a call.
        id: Option<String>,
        /// The tool name, present only on the first fragment of a call.
        name: Option<String>,
        /// The partial `arguments` JSON fragment.
        arguments: String,
    },
    /// The stream completed; carries the receipt for the cost meter.
    Done(ChatReceipt),
    /// The stream failed; the same error is returned by `stream_chat`.
    Error(SkarnError),
}

/// The receipt for one completed chat request — the source of truth for the
/// cost meter (RISKS.md §3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatReceipt {
    pub request_id: Uuid,
    pub model: ModelId,
    pub prompt_tokens: u32,
    #[serde(default)]
    pub cache_read_tokens: u32,
    pub completion_tokens: u32,
    pub cost_usd: f64,
    pub duration_ms: u32,
    /// `true` when the gateway did not return usage and the token counts are
    /// the chars/4 estimate (RISKS.md §3).
    pub estimated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LatestRoundUsage {
    #[serde(default)]
    pub input_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub output_tokens: u64,
    #[serde(default)]
    pub is_estimated: bool,
}

/// Gateway connection state for the status bar.
#[derive(Debug, Clone, PartialEq, Default)]
pub enum SkarnStatus {
    #[default]
    Disconnected,
    Connecting,
    Connected {
        model: Option<ModelId>,
        latency_ms: u32,
    },
    Error(String),
}
