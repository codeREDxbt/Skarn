//! External Tier 2 Decision Provider HTTP adapters (`reqwest` rustls-tls)
//! and resumable Laya HTTP downloader.
//!
//! Kept outside `crates/skarn-decision` so the decision kernel stays free of
//! `reqwest` and HTTP dependencies.

mod common;
mod custom;
mod downloader;
mod gemini;
mod jev;

#[cfg(test)]
mod tests;

pub use common::{validate_decision_endpoint_url, CustomAuthHeaderMode, GeminiTierMode};
pub use custom::{CustomDecisionConfig, CustomDecisionProvider};
pub use downloader::ReqwestLayaDownloader;
pub use gemini::{
    GeminiDecisionsConfig, GeminiDecisionsProvider, DEFAULT_GEMINI_DECISIONS_ENDPOINT,
    DEFAULT_GEMINI_DECISIONS_MODEL, GEMINI_DECISIONS_PAID_INPUT_USD_PER_M,
};
pub use jev::{JevConfig, JevDecisionProvider, DEFAULT_JEV_ENDPOINT, DEFAULT_JEV_MODEL};
