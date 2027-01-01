//! Multimodal image attachment validation, redaction, and Debug formatting.

use std::fmt;

use serde::{Deserialize, Serialize};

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
