//! Skarn gateway data model (ARCHITECTURE.md §11).

mod chat;
mod image;
mod model;

#[cfg(test)]
mod tests;

pub use chat::{
    ChatEvent, ChatMessage, ChatReceipt, ChatRequest, LatestRoundUsage, Role, SkarnStatus,
};
pub use image::{
    scrub_image_data_urls, validate_image_attachment, ImageAttachment, ALLOWED_IMAGE_MIMES,
    MAX_IMAGES_PER_MESSAGE, MAX_IMAGE_BYTES,
};
pub(crate) use model::extract_explicit_tool_capability;
pub use model::{
    compute_cost_usd, Model, ModelCategory, ModelId, ToolCapability, ToolSupportStatus,
};
