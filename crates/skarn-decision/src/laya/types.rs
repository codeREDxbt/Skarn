use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::providers::{DecisionCancelToken, DecisionProvider};
use crate::scrub_secrets;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayaInstallProfile {
    #[default]
    Recommended,
    CpuOnly,
    GpuAccelerated,
    CustomModel,
    NotNow,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LayaLifecycleState {
    NotInstalled,
    Installing {
        progress_pct: u8,
        stage: String,
    },
    Ready {
        version: String,
        profile: LayaInstallProfile,
        digest: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaActiveMetadata {
    pub active_version: String,
    pub profile: LayaInstallProfile,
    pub digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_profile: Option<LayaInstallProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_digest: Option<String>,
    pub installed_at_ms: u64,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaReleaseArtifact {
    pub version: String,
    pub profile: LayaInstallProfile,
    pub download_url: String,
    pub sha256_hex: String,
    pub ed25519_signature_hex: String,
    pub public_key_hex: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LayaHealthStatus {
    pub ready: bool,
    pub version: String,
    pub detail: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LayaSelfTestReport {
    pub passed: bool,
    pub checks_run: usize,
    pub latency_ms: u64,
    pub detail: String,
}

#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum LayaError {
    #[error("laya verification failed: {0}")]
    VerificationFailed(String),
    #[error("laya download error: {0}")]
    DownloadFailed(String),
    #[error("laya lifecycle io error: {0}")]
    Io(String),
    #[error("laya invalid version: {0}")]
    InvalidVersion(String),
    #[error("laya rollback unavailable: {0}")]
    RollbackUnavailable(String),
    #[error("laya runtime error: {0}")]
    Runtime(String),
    #[error("laya operation cancelled")]
    Cancelled,
}

impl LayaError {
    pub fn verification(msg: impl AsRef<str>) -> Self {
        Self::VerificationFailed(scrub_secrets(msg.as_ref()))
    }

    pub fn download(msg: impl AsRef<str>) -> Self {
        Self::DownloadFailed(scrub_secrets(msg.as_ref()))
    }

    pub fn io(msg: impl AsRef<str>) -> Self {
        Self::Io(scrub_secrets(msg.as_ref()))
    }

    pub fn runtime(msg: impl AsRef<str>) -> Self {
        Self::Runtime(scrub_secrets(msg.as_ref()))
    }
}

#[async_trait::async_trait]
pub trait LayaDownloader: Send + Sync {
    async fn download_to_staging(
        &self,
        url: &str,
        staging_part_path: &Path,
        cancel: &DecisionCancelToken,
    ) -> Result<PathBuf, LayaError>;
}

#[async_trait::async_trait]
pub trait LayaRuntimeAdapter: DecisionProvider {
    async fn warm_up(&self, cancel: &DecisionCancelToken) -> Result<(), LayaError>;
    async fn self_test(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<LayaSelfTestReport, LayaError>;
    async fn health_check(&self) -> Result<LayaHealthStatus, LayaError>;
    fn hard_kill(&self) -> Result<(), LayaError>;
}
