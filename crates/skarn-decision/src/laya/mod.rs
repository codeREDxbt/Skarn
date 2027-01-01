mod hardware;
mod lifecycle;
mod mock_runtime;
mod types;

#[cfg(test)]
mod tests;

pub const LAYA_DIR_ENV: &str = "SKARN_LAYA_DIR";
pub const DEV_MOCK_LAYA_VERSION: &str = "0.1.0-dev-mock";

pub use hardware::{resolve_laya_root, LayaHardwareProbe};
pub use lifecycle::{verify_laya_artifact, LayaLifecycleManager};
pub use mock_runtime::DevMockLayaRuntimeAdapter;
pub use types::{
    LayaActiveMetadata, LayaDownloader, LayaError, LayaHealthStatus, LayaInstallProfile,
    LayaLifecycleState, LayaReleaseArtifact, LayaRuntimeAdapter, LayaSelfTestReport,
};
