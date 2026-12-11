//! Skarn gateway data model (ARCHITECTURE.md §11).

use std::fmt;

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use skarn_core::SkarnError;

use crate::chat_types::{ToolCall, ToolSpec};
use crate::reasoning::{
    extract_explicit_reasoning_capability, extract_explicit_vision_support,
    infer_reasoning_capability, infer_vision_support, normalize_reasoning_effort,
    ReasoningCapability,
};

/// Identifier of a model on the gateway (e.g. `"claude-opus-5-5"`).
pub type ModelId = String;

/// Authoritative tri-state tool-calling capability for a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCapability {
    Supported,
    Unsupported,
    #[default]
    Unknown,
}

impl ToolCapability {
    /// Convert an explicit boolean capability flag into [`ToolCapability`].
    pub fn from_bool(supported: bool) -> Self {
        if supported {
            Self::Supported
        } else {
            Self::Unsupported
        }
    }

    pub fn is_supported(self) -> bool {
        matches!(self, Self::Supported)
    }

    pub fn is_unsupported(self) -> bool {
        matches!(self, Self::Unsupported)
    }

    pub fn is_unknown(self) -> bool {
        matches!(self, Self::Unknown)
    }
}

/// 3-tier tool support resolution status (Card M1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolSupportStatus {
    Verified,
    Unsupported,
    #[default]
    Unverified,
}

impl ToolSupportStatus {
    pub fn from_tool_capability(cap: ToolCapability) -> Self {
        match cap {
            ToolCapability::Supported => Self::Verified,
            ToolCapability::Unsupported => Self::Unsupported,
            ToolCapability::Unknown => Self::Unverified,
        }
    }
}

/// Coarse model category/modality for filtering non-chat models out of agent/chat pickers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelCategory {
    #[default]
    Chat,
    Embedding,
    Safety,
    Translation,
    Media,
    Other,
}

fn deserialize_lenient_opt_u32<'de, D>(deserializer: D) -> Result<Option<u32>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    let parsed = match opt {
        Some(serde_json::Value::Number(n)) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Some(serde_json::Value::String(s)) => s.trim().parse::<u32>().ok(),
        _ => None,
    };
    Ok(parsed.filter(|&v| v > 0))
}

fn deserialize_lenient_f64<'de, D>(deserializer: D) -> Result<f64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let opt = Option::<serde_json::Value>::deserialize(deserializer)?;
    match opt {
        Some(serde_json::Value::Number(n)) => Ok(n.as_f64().unwrap_or(0.0)),
        Some(serde_json::Value::String(s)) => Ok(s.parse::<f64>().unwrap_or(0.0)),
        _ => Ok(0.0),
    }
}

/// A model offered by the gateway (`GET /v1/models`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Model {
    pub id: ModelId,
    /// Human-facing name. Falls back to `id` when the gateway omits it.
    pub display_name: String,
    /// Maximum context length in tokens, if reported by the provider or catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u32>,
    /// USD per 1k input tokens.
    pub price_per_1k_input: f64,
    /// USD per 1k output tokens.
    pub price_per_1k_output: f64,
    pub supports_streaming: bool,
    /// Authoritative tri-state tool-calling capability (`Unknown` when absent).
    pub tool_capability: ToolCapability,
    /// 3-tier tool support status (`Verified`, `Unsupported`, `Unverified`).
    #[serde(default)]
    pub tool_support_status: ToolSupportStatus,
    /// Coarse model modality/category (`Chat`, `Embedding`, `Safety`, `Translation`, `Media`, `Other`).
    #[serde(default)]
    pub model_category: ModelCategory,
    /// Structured native thinking/reasoning capability.
    #[serde(default)]
    pub reasoning_capability: ReasoningCapability,
    /// Whether the model accepts multimodal image inputs.
    #[serde(default)]
    pub supports_vision: bool,
    /// Whether the model is active and available for selection (`false` for retired/410 models).
    #[serde(default = "default_true")]
    pub available: bool,
    /// Model family: "claude" / "gpt" / "kimi" / "glm" / ...
    pub family: String,
}

impl Model {
    /// Read-only helper: true only when tool calling is confirmed supported.
    pub fn supports_tools(&self) -> bool {
        self.tool_capability.is_supported()
    }

    /// Read-only helper: true only when native thinking/reasoning is supported.
    pub fn supports_reasoning(&self) -> bool {
        self.reasoning_capability.is_native()
    }

    /// Read-only helper: true when the model is active and supports streaming.
    pub fn is_available(&self) -> bool {
        self.available && self.supports_streaming
    }
}

#[derive(Deserialize)]
struct RawModel {
    #[serde(default, alias = "model")]
    id: ModelId,
    #[serde(default, alias = "name", alias = "displayName")]
    display_name: String,
    #[serde(
        default,
        alias = "context_length",
        alias = "contextWindow",
        alias = "max_context_length",
        deserialize_with = "deserialize_lenient_opt_u32"
    )]
    context_window: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_lenient_f64")]
    price_per_1k_input: f64,
    #[serde(default, deserialize_with = "deserialize_lenient_f64")]
    price_per_1k_output: f64,
    #[serde(default = "default_true")]
    supports_streaming: bool,
    #[serde(default)]
    tool_capability: Option<ToolCapability>,
    #[serde(default)]
    tool_support_status: Option<ToolSupportStatus>,
    #[serde(default)]
    model_category: Option<ModelCategory>,
    #[serde(default)]
    supports_tools: Option<bool>,
    #[serde(default)]
    tool_calling: Option<bool>,
    #[serde(default)]
    function_calling: Option<bool>,
    #[serde(default)]
    supports_vision: Option<bool>,
    #[serde(default = "default_true")]
    available: bool,
    #[serde(default)]
    family: String,
    #[serde(flatten)]
    extra: serde_json::Map<String, serde_json::Value>,
}

pub(crate) fn extract_explicit_tool_capability(
    value: &serde_json::Value,
) -> Option<ToolCapability> {
    if let Some(cap) = value
        .get("tool_capability")
        .and_then(|v| serde_json::from_value::<ToolCapability>(v.clone()).ok())
    {
        return Some(cap);
    }
    for key in ["supports_tools", "tool_calling", "function_calling"] {
        if let Some(flag) = value.get(key).and_then(serde_json::Value::as_bool) {
            return Some(ToolCapability::from_bool(flag));
        }
    }
    if let Some(caps) = value
        .get("capabilities")
        .and_then(serde_json::Value::as_object)
    {
        for key in [
            "tools",
            "tool_calling",
            "function_calling",
            "supports_tools",
        ] {
            if let Some(flag) = caps.get(key).and_then(serde_json::Value::as_bool) {
                return Some(ToolCapability::from_bool(flag));
            }
        }
    }
    if let Some(caps) = value
        .get("capabilities")
        .and_then(serde_json::Value::as_array)
    {
        if caps
            .iter()
            .filter_map(serde_json::Value::as_str)
            .any(|c| c.eq_ignore_ascii_case("tools"))
        {
            return Some(ToolCapability::Supported);
        }
    }
    if let Some(params) = value
        .get("supported_parameters")
        .and_then(serde_json::Value::as_array)
    {
        let strings: Vec<&str> = params
            .iter()
            .filter_map(serde_json::Value::as_str)
            .collect();
        if !strings.is_empty() {
            let has_tools = strings
                .iter()
                .any(|p| *p == "tools" || *p == "tool_choice" || *p == "functions");
            return Some(ToolCapability::from_bool(has_tools));
        }
    }
    None
}

impl<'de> Deserialize<'de> for Model {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let raw = RawModel::deserialize(deserializer)?;
        let mut full_map = raw.extra;
        full_map.insert("id".to_owned(), serde_json::Value::String(raw.id.clone()));
        let full_value = serde_json::Value::Object(full_map);

        let mut tool_capability = raw.tool_capability;
        if tool_capability.is_none() {
            tool_capability = raw
                .supports_tools
                .or(raw.tool_calling)
                .or(raw.function_calling)
                .map(ToolCapability::from_bool);
        }
        if tool_capability.is_none() {
            tool_capability = extract_explicit_tool_capability(&full_value);
        }

        let resolved_category = raw.model_category.unwrap_or_else(|| {
            crate::model_catalog::classify_model_category(&raw.id, Some(&full_value))
        });

        let mut resolved_tool_cap = tool_capability.unwrap_or(ToolCapability::Unknown);
        let mut resolved_status = raw
            .tool_support_status
            .unwrap_or_else(|| ToolSupportStatus::from_tool_capability(resolved_tool_cap));
        if resolved_category != ModelCategory::Chat {
            resolved_tool_cap = ToolCapability::Unsupported;
            resolved_status = ToolSupportStatus::Unsupported;
        }

        let resolved_reasoning = extract_explicit_reasoning_capability(&full_value)
            .unwrap_or_else(|| infer_reasoning_capability(&raw.id));
        let resolved_vision = raw
            .supports_vision
            .or_else(|| extract_explicit_vision_support(&full_value))
            .unwrap_or_else(|| infer_vision_support(&raw.id));

        Ok(Model {
            id: raw.id,
            display_name: raw.display_name,
            context_window: raw.context_window,
            price_per_1k_input: raw.price_per_1k_input,
            price_per_1k_output: raw.price_per_1k_output,
            supports_streaming: raw.supports_streaming,
            tool_capability: resolved_tool_cap,
            tool_support_status: resolved_status,
            model_category: resolved_category,
            reasoning_capability: resolved_reasoning,
            supports_vision: resolved_vision,
            available: raw.available,
            family: raw.family,
        })
    }
}

fn default_true() -> bool {
    true
}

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

/// Strict allowlist of multimodal image MIME types.
pub const ALLOWED_IMAGE_MIMES: [&str; 4] = ["image/png", "image/jpeg", "image/webp", "image/gif"];
/// Maximum decoded size per image attachment (5 MB).
pub const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
/// Maximum number of image attachments allowed per user message.
pub const MAX_IMAGES_PER_MESSAGE: usize = 4;

/// A validated multimodal image attachment.
///
/// Custom [`fmt::Debug`] emits `[image: <mime>, <bytes>B]` instead of raw base64.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageAttachment {
    pub mime_type: String,
    pub data_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(default)]
    pub decoded_bytes: usize,
}

impl ImageAttachment {
    /// Safe log/trace summary without any raw base64 bytes.
    pub fn redaction_summary(&self) -> String {
        format!("[image: {}, {}B]", self.mime_type, self.decoded_bytes)
    }

    pub fn to_data_url(&self) -> String {
        format!("data:{};base64,{}", self.mime_type, self.data_base64)
    }
}

impl fmt::Debug for ImageAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageAttachment")
            .field("summary", &self.redaction_summary())
            .field("name", &self.name)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

/// Compute decoded byte count for a base64 string, returning `Err` if invalid.
pub fn decoded_base64_len(raw: &str) -> Result<usize, String> {
    let cleaned: String = raw.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if cleaned.is_empty() || !cleaned.len().is_multiple_of(4) {
        return Err("image base64 payload has invalid length".to_owned());
    }
    let bytes = cleaned.as_bytes();
    let pad = bytes.iter().rev().take(2).filter(|&&b| b == b'=').count();
    let body_len = bytes.len() - pad;
    if !bytes[..body_len]
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || *b == b'+' || *b == b'/')
    {
        return Err("image base64 payload contains invalid characters".to_owned());
    }
    let decoded = (bytes.len() / 4) * 3 - pad;
    if decoded == 0 {
        return Err("image attachment cannot be empty".to_owned());
    }
    Ok(decoded)
}

/// Validate MIME allowlist, base64 structure, and the 5 MB decoded size cap.
pub fn validate_image_attachment(
    mime_type: &str,
    raw_base64_or_data_url: &str,
    name: Option<String>,
    width: Option<u32>,
    height: Option<u32>,
) -> Result<ImageAttachment, String> {
    let normalized_mime = mime_type.trim().to_ascii_lowercase();
    if !ALLOWED_IMAGE_MIMES.contains(&normalized_mime.as_str()) {
        return Err(format!(
            "unsupported image MIME type '{}'; allowed: image/png, image/jpeg, image/webp, image/gif",
            mime_type.trim()
        ));
    }
    let trimmed = raw_base64_or_data_url.trim();
    let base64_part = if let Some(rest) = trimmed.strip_prefix("data:") {
        let Some((header, data)) = rest.split_once(',') else {
            return Err("malformed image data URL".to_owned());
        };
        let header_mime = header
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if header_mime != normalized_mime || !header.to_ascii_lowercase().contains(";base64") {
            return Err(
                "image data URL header does not match declared base64 MIME type".to_owned(),
            );
        }
        data
    } else {
        trimmed
    };
    let cleaned: String = base64_part
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    let decoded_bytes = decoded_base64_len(&cleaned)?;
    if decoded_bytes > MAX_IMAGE_BYTES {
        return Err(format!(
            "image attachment exceeds 5 MB limit ({decoded_bytes} bytes > {MAX_IMAGE_BYTES} bytes)"
        ));
    }
    Ok(ImageAttachment {
        mime_type: normalized_mime,
        data_base64: cleaned,
        name: name.map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()),
        width,
        height,
        decoded_bytes,
    })
}

/// Scrub `data:image/<mime>;base64,<payload>` strings from logs, traces, and errors.
pub fn scrub_image_data_urls(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(idx) = rest.find("data:image/") {
        out.push_str(&rest[..idx]);
        let after_prefix = &rest[idx + "data:".len()..];
        if let Some(semi_idx) = after_prefix.find(";base64,") {
            let mime = &after_prefix[..semi_idx];
            if mime.len() <= 32 && !mime.chars().any(char::is_whitespace) {
                let b64_start = semi_idx + ";base64,".len();
                let b64_tail = &after_prefix[b64_start..];
                let b64_len = b64_tail
                    .bytes()
                    .take_while(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'='))
                    .count();
                let approx_bytes = (b64_len * 3) / 4;
                out.push_str(&format!("[image: {mime}, {approx_bytes}B]"));
                rest = &b64_tail[b64_len..];
                continue;
            }
        }
        out.push_str("data:image/");
        rest = &rest[idx + "data:image/".len()..];
    }
    out.push_str(rest);
    out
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

/// USD cost of one completion, from a model's price table
/// (ARCHITECTURE.md §6.6). The cost meter sums these over a session.
pub fn compute_cost_usd(model: &Model, prompt_tokens: u32, completion_tokens: u32) -> f64 {
    (f64::from(prompt_tokens) * model.price_per_1k_input
        + f64::from(completion_tokens) * model.price_per_1k_output)
        / 1000.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_request_serializes_stream_flag_and_omits_max_tokens() {
        let req = ChatRequest::new("m", vec![ChatMessage::user("hi")]).with_stream(true);
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["model"], "m");
        assert_eq!(json["stream"], true);
        assert_eq!(json["messages"][0]["role"], "user");
        assert!(json.get("max_tokens").is_none());

        let req = req.with_stream(false);
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["stream"], false);
    }

    #[test]
    fn agent_fields_round_trip_and_stay_absent_on_plain_messages() {
        // A plain pre-agent request carries no tool fields on the wire.
        let plain = ChatRequest::new("m", vec![ChatMessage::user("hi")]);
        let json = serde_json::to_value(&plain).unwrap();
        assert!(json.get("tools").is_none());
        let first_message = &json["messages"][0];
        assert!(first_message.get("tool_calls").is_none());
        assert!(first_message.get("tool_call_id").is_none());
        // And deserializes back (old transcripts keep working).
        let back: ChatRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, plain);

        // An agent request: manifest armed, an assistant tool_call
        // message, and a tool-result message.
        let manifest = vec![ToolSpec::new(
            "read_file",
            "Read a workspace file",
            serde_json::json!({"type": "object"}),
        )];
        let call = ToolCall {
            id: "call_1".into(),
            name: "read_file".into(),
            arguments: r#"{"path":"src/main.rs"}"#.into(),
        };
        let mut message = ChatMessage::assistant("I'll read it.");
        message.tool_calls = Some(vec![call]);
        let request = ChatRequest::new(
            "m",
            vec![message, ChatMessage::tool_result("call_1", "fn main() {}")],
        )
        .with_tools(manifest);
        let json = serde_json::to_value(&request).unwrap();
        assert!(json["tools"].is_array());
        assert!(json["messages"][0]["tool_calls"].is_array());
        assert_eq!(json["messages"][1]["role"], "tool");
        assert_eq!(json["messages"][1]["tool_call_id"], "call_1");

        let back: ChatRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back, request);
    }

    #[test]
    fn model_deserializes_minimal_and_aliased_fields() {
        let json = serde_json::json!({ "id": "glm-5.3" });
        let model: Model = serde_json::from_value(json).unwrap();
        assert_eq!(model.id, "glm-5.3");
        assert!(model.supports_streaming, "streaming defaults to true");
        assert_eq!(model.tool_capability, ToolCapability::Unknown);
        assert!(model.available);
        assert_eq!(model.price_per_1k_input, 0.0);

        let json = serde_json::json!({
            "id": "m2", "name": "Model Two", "context_length": 128000
        });
        let model: Model = serde_json::from_value(json).unwrap();
        assert_eq!(model.display_name, "Model Two");
        assert_eq!(model.context_window, Some(128000));
        assert_eq!(model.tool_capability, ToolCapability::Unknown);
    }

    #[test]
    fn model_honors_explicit_tool_capability_and_keeps_missing_unknown() {
        let supported: Model =
            serde_json::from_value(serde_json::json!({ "id": "m1", "supports_tools": true }))
                .unwrap();
        assert_eq!(supported.tool_capability, ToolCapability::Supported);
        assert!(supported.supports_tools());

        let unsupported: Model =
            serde_json::from_value(serde_json::json!({ "id": "m2", "supports_tools": false }))
                .unwrap();
        assert_eq!(unsupported.tool_capability, ToolCapability::Unsupported);
        assert!(!unsupported.supports_tools());

        let tri_state: Model = serde_json::from_value(
            serde_json::json!({ "id": "m3", "tool_capability": "unsupported" }),
        )
        .unwrap();
        assert_eq!(tri_state.tool_capability, ToolCapability::Unsupported);

        let missing: Model = serde_json::from_value(
            serde_json::json!({ "id": "m4", "object": "model", "owned_by": "nvidia" }),
        )
        .unwrap();
        assert_eq!(missing.tool_capability, ToolCapability::Unknown);
        assert!(!missing.supports_tools());

        let openrouter_thinking: Model = serde_json::from_value(serde_json::json!({
            "id": "openrouter/custom-reasoner",
            "supported_parameters": ["tools", "reasoning", "include_reasoning"],
            "supported_efforts": ["low", "medium", "high", "xhigh"],
            "default_effort": "medium",
            "mandatory": false,
            "architecture": { "input_modalities": ["text", "image"] }
        }))
        .unwrap();
        assert_eq!(
            openrouter_thinking.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::Levels
        );
        assert_eq!(
            openrouter_thinking.reasoning_capability.supported_levels,
            vec!["low", "medium", "high", "xhigh"]
        );
        assert_eq!(
            openrouter_thinking
                .reasoning_capability
                .default_level
                .as_deref(),
            Some("medium")
        );
        assert!(!openrouter_thinking.reasoning_capability.mandatory);
        assert!(openrouter_thinking.supports_vision);

        let openrouter_plain: Model = serde_json::from_value(serde_json::json!({
            "id": "openrouter/plain-chat",
            "supported_parameters": ["tools", "temperature"]
        }))
        .unwrap();
        assert_eq!(
            openrouter_plain.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::None
        );
        assert!(openrouter_plain
            .reasoning_capability
            .supported_levels
            .is_empty());
        assert!(!openrouter_plain.supports_vision);

        let deepseek_r1: Model = serde_json::from_value(serde_json::json!({
            "id": "deepseek-reasoner"
        }))
        .unwrap();
        assert_eq!(
            deepseek_r1.reasoning_capability.kind,
            crate::reasoning::ReasoningKind::Toggle
        );
        assert!(deepseek_r1.reasoning_capability.mandatory);
    }

    #[test]
    fn compute_cost_usd_uses_per_1k_prices() {
        let model = Model {
            id: "m".into(),
            display_name: "m".into(),
            context_window: None,
            price_per_1k_input: 0.5,
            price_per_1k_output: 1.5,
            supports_streaming: true,
            tool_capability: ToolCapability::Unsupported,
            tool_support_status: ToolSupportStatus::Unsupported,
            model_category: ModelCategory::Chat,
            reasoning_capability: ReasoningCapability::none(),
            supports_vision: false,
            available: true,
            family: String::new(),
        };
        assert!((compute_cost_usd(&model, 1000, 1000) - 2.0).abs() < 1e-12);
        assert!((compute_cost_usd(&model, 250, 0) - 0.125).abs() < 1e-12);
    }

    #[test]
    fn normalize_reasoning_effort_preserves_native_levels_and_maps_legacy() {
        assert_eq!(normalize_reasoning_effort("quick").as_deref(), Some("low"));
        assert_eq!(
            normalize_reasoning_effort("standard").as_deref(),
            Some("medium")
        );
        assert_eq!(normalize_reasoning_effort("max").as_deref(), Some("max"));
        assert_eq!(normalize_reasoning_effort("none").as_deref(), Some("none"));
        assert_eq!(
            normalize_reasoning_effort("xhigh").as_deref(),
            Some("xhigh")
        );
        assert_eq!(normalize_reasoning_effort("default").as_deref(), None);
        assert_eq!(normalize_reasoning_effort("  ").as_deref(), None);

        let req = ChatRequest::new("m", vec![]).with_reasoning_effort(Some("standard".into()));
        assert_eq!(req.reasoning_effort.as_deref(), Some("medium"));
    }

    #[test]
    fn image_validation_bounds_and_debug_redaction() {
        let valid_b64 = "iVBORw0KGgo="; // 8 decoded bytes
        let img = validate_image_attachment(
            "image/png",
            valid_b64,
            Some("clip.png".into()),
            Some(10),
            Some(10),
        )
        .expect("valid png");
        assert_eq!(img.decoded_bytes, 8);
        let debug = format!("{:?}", ChatMessage::user_with_images("look", vec![img]));
        assert!(!debug.contains(valid_b64));
        assert!(debug.contains("[image: image/png, 8B]"));

        assert!(validate_image_attachment("image/svg+xml", valid_b64, None, None, None).is_err());
        let oversized = "A".repeat(7_000_000); // > 5 MB decoded
        assert!(validate_image_attachment("image/png", &oversized, None, None, None).is_err());
    }
}
