//! Decision-provider and coding-plane settings sections.

use serde::{Deserialize, Serialize};

pub const DEFAULT_JEV_MODEL: &str = "jev-latest";
pub const DEFAULT_JEV_BASE_URL: &str = "https://api.typesafe.ai/v1/systemone";
pub const DEFAULT_GEMINI_DECISIONS_MODEL: &str = "gemini-decision-1";
pub const DEFAULT_GEMINI_DECISIONS_BASE_URL: &str =
    "https://generativelanguage.googleapis.com/v1beta/decisions";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GeminiTierMode {
    #[default]
    Free,
    Paid,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CustomAuthHeaderMode {
    #[default]
    Bearer,
    XApiKey,
}

fn default_true() -> bool {
    true
}

fn default_jev_model() -> String {
    DEFAULT_JEV_MODEL.to_owned()
}

fn default_jev_base_url() -> String {
    DEFAULT_JEV_BASE_URL.to_owned()
}

fn default_gemini_model() -> String {
    DEFAULT_GEMINI_DECISIONS_MODEL.to_owned()
}

fn default_gemini_base_url() -> String {
    DEFAULT_GEMINI_DECISIONS_BASE_URL.to_owned()
}

fn default_decision_provider_order() -> Vec<String> {
    vec![
        "laya".to_owned(),
        "jev".to_owned(),
        "gemini".to_owned(),
        "custom".to_owned(),
    ]
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecisionProviderSettings {
    #[serde(default)]
    pub laya_profile: skarn_decision::LayaInstallProfile,
    #[serde(default)]
    pub laya_active_version: Option<String>,
    #[serde(default = "default_true")]
    pub laya_enabled: bool,

    #[serde(default)]
    pub jev_enabled: bool,
    #[serde(default = "default_jev_model")]
    pub jev_model: String,
    #[serde(default = "default_jev_base_url")]
    pub jev_base_url: String,

    #[serde(default)]
    pub gemini_enabled: bool,
    #[serde(default = "default_gemini_model")]
    pub gemini_model: String,
    #[serde(default = "default_gemini_base_url")]
    pub gemini_base_url: String,
    #[serde(default)]
    pub gemini_tier_mode: GeminiTierMode,
    #[serde(default)]
    pub gemini_free_tier_acknowledged: bool,

    #[serde(default)]
    pub custom_enabled: bool,
    #[serde(default)]
    pub custom_endpoint_url: String,
    #[serde(default)]
    pub custom_model_id: String,
    #[serde(default)]
    pub custom_auth_header_mode: CustomAuthHeaderMode,

    #[serde(default = "default_decision_provider_order")]
    pub provider_order: Vec<String>,
}

impl Default for DecisionProviderSettings {
    fn default() -> Self {
        Self {
            laya_profile: skarn_decision::LayaInstallProfile::default(),
            laya_active_version: None,
            laya_enabled: true,
            jev_enabled: false,
            jev_model: default_jev_model(),
            jev_base_url: default_jev_base_url(),
            gemini_enabled: false,
            gemini_model: default_gemini_model(),
            gemini_base_url: default_gemini_base_url(),
            gemini_tier_mode: GeminiTierMode::Free,
            gemini_free_tier_acknowledged: false,
            custom_enabled: false,
            custom_endpoint_url: String::new(),
            custom_model_id: String::new(),
            custom_auth_header_mode: CustomAuthHeaderMode::Bearer,
            provider_order: default_decision_provider_order(),
        }
    }
}

/// Trim whitespace and convert empty strings into `None` for `plane_install_root`.
pub fn sanitize_plane_install_root(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Normalize a persisted execution plane id, converting blank or invalid ids to `None`.
pub fn sanitize_last_execution_plane(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty() && skarn_protocol::validate_stable_id(s).is_ok())
        .map(str::to_owned)
}

/// Optional per-plane CLI executable path overrides for external coding planes.
/// Empty or `None` falls back to auto-detection on `PATH` and user-local directories.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaneBinaryOverrides {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antigravity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claude_agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub codex: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gemini_cli: Option<String>,
}

impl PlaneBinaryOverrides {
    pub fn is_empty(&self) -> bool {
        self.antigravity.is_none()
            && self.claude_agent.is_none()
            && self.codex.is_none()
            && self.gemini_cli.is_none()
    }

    /// Trim whitespace and convert empty strings into `None`.
    pub fn sanitize(&mut self) {
        for slot in [
            &mut self.antigravity,
            &mut self.claude_agent,
            &mut self.codex,
            &mut self.gemini_cli,
        ] {
            if let Some(raw) = slot.take() {
                let trimmed = raw.trim();
                if !trimmed.is_empty() {
                    *slot = Some(trimmed.to_owned());
                }
            }
        }
    }
}
