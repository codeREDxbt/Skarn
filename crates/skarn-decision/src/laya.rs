use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::providers::{DecisionCancelToken, DecisionProvider};
use crate::scrub_secrets;
use crate::snapshot::sha256_bytes;
use crate::types::{
    DecisionRequest, DecisionResult, DecisionType, PermissionMode, ProviderError, ProviderLocality,
    ProviderUsage, RiskLevel, TrustedFrame, WorkspaceSnapshot,
};

pub const LAYA_DIR_ENV: &str = "SKARN_LAYA_DIR";
pub const DEV_MOCK_LAYA_VERSION: &str = "0.1.0-dev-mock";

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
pub struct LayaHardwareProbe {
    pub os: String,
    pub arch: String,
    pub logical_cpu_cores: usize,
    pub total_ram_bytes: u64,
    pub available_ram_bytes: u64,
    pub gpu_present: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gpu_name: Option<String>,
    pub free_disk_bytes: u64,
    pub laya_dir: String,
    pub recommended_profile: LayaInstallProfile,
}

impl LayaHardwareProbe {
    /// Recommend one of the 5 Laya setup profiles from measured hardware stats.
    pub fn recommend_profile(
        logical_cpu_cores: usize,
        total_ram_bytes: u64,
        available_ram_bytes: u64,
        gpu_present: bool,
        free_disk_bytes: u64,
    ) -> LayaInstallProfile {
        const MIN_DISK: u64 = 512 * 1024 * 1024;
        const MIN_RAM: u64 = 2 * 1024 * 1024 * 1024;
        const GPU_MIN_AVAIL_RAM: u64 = 4 * 1024 * 1024 * 1024;
        const REC_MIN_RAM: u64 = 8 * 1024 * 1024 * 1024;

        if (free_disk_bytes > 0 && free_disk_bytes < MIN_DISK)
            || (total_ram_bytes > 0 && total_ram_bytes < MIN_RAM)
        {
            return LayaInstallProfile::NotNow;
        }
        if gpu_present && (available_ram_bytes == 0 || available_ram_bytes >= GPU_MIN_AVAIL_RAM) {
            return LayaInstallProfile::GpuAccelerated;
        }
        if logical_cpu_cores >= 4 && (total_ram_bytes == 0 || total_ram_bytes >= REC_MIN_RAM) {
            return LayaInstallProfile::Recommended;
        }
        LayaInstallProfile::CpuOnly
    }

    /// Construct a hardware probe from explicit measurements (used by desktop host
    /// or deterministic tests without spawning shell strings).
    pub fn from_measurements(
        laya_dir: &Path,
        logical_cpu_cores: usize,
        total_ram_bytes: u64,
        available_ram_bytes: u64,
        gpu_name: Option<String>,
        free_disk_bytes: u64,
    ) -> Self {
        let gpu_present = gpu_name.as_deref().is_some_and(|n| !n.trim().is_empty());
        let recommended_profile = Self::recommend_profile(
            logical_cpu_cores,
            total_ram_bytes,
            available_ram_bytes,
            gpu_present,
            free_disk_bytes,
        );
        Self {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            logical_cpu_cores: logical_cpu_cores.max(1),
            total_ram_bytes,
            available_ram_bytes,
            gpu_present,
            gpu_name,
            free_disk_bytes,
            laya_dir: laya_dir.to_string_lossy().to_string(),
            recommended_profile,
        }
    }

    /// Baseline safe probe without spawning shell commands.
    pub fn probe_in(laya_dir: &Path) -> Self {
        let cores = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1);
        let (total_ram, avail_ram) =
            read_proc_meminfo().unwrap_or((8 * 1024 * 1024 * 1024, 4 * 1024 * 1024 * 1024));
        Self::from_measurements(
            laya_dir,
            cores,
            total_ram,
            avail_ram,
            None,
            16 * 1024 * 1024 * 1024,
        )
    }

    pub fn probe() -> Result<Self, LayaError> {
        let root = resolve_laya_root()?;
        Ok(Self::probe_in(&root))
    }
}

fn read_proc_meminfo() -> Option<(u64, u64)> {
    let raw = std::fs::read_to_string("/proc/meminfo").ok()?;
    let mut total_kb = None;
    let mut avail_kb = None;
    for line in raw.lines() {
        if let Some(rest) = line.strip_prefix("MemTotal:") {
            total_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            avail_kb = rest
                .split_whitespace()
                .next()
                .and_then(|s| s.parse::<u64>().ok());
        }
    }
    Some((total_kb.unwrap_or(0) * 1024, avail_kb.unwrap_or(0) * 1024))
}

/// Resolve the isolated Laya data directory:
/// `SKARN_LAYA_DIR` when set, else `%LOCALAPPDATA%\Skarn\laya` on Windows
/// (or `$XDG_DATA_HOME/skarn/laya` / `$HOME/.local/share/skarn/laya` elsewhere).
pub fn resolve_laya_root() -> Result<PathBuf, LayaError> {
    if let Ok(override_dir) = std::env::var(LAYA_DIR_ENV) {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    #[cfg(windows)]
    {
        let local = std::env::var_os("LOCALAPPDATA").ok_or_else(|| {
            LayaError::Io("LOCALAPPDATA is not set; cannot resolve Laya directory".to_owned())
        })?;
        Ok(PathBuf::from(local).join("Skarn").join("laya"))
    }
    #[cfg(not(windows))]
    {
        if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                return Ok(PathBuf::from(trimmed).join("skarn").join("laya"));
            }
        }
        let home = std::env::var_os("HOME").ok_or_else(|| {
            LayaError::Io("HOME is not set; cannot resolve Laya directory".to_owned())
        })?;
        Ok(PathBuf::from(home)
            .join(".local")
            .join("share")
            .join("skarn")
            .join("laya"))
    }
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

/// Deterministic in-process Laya adapter for Stage 4 end-to-end flows,
/// self-tests, and offline A/B evaluation until official signed binaries ship.
/// Never reads or uploads workspace source code.
pub struct DevMockLayaRuntimeAdapter {
    id: String,
    model: String,
    profile: LayaInstallProfile,
    warmed_up: Arc<std::sync::atomic::AtomicBool>,
    killed: Arc<std::sync::atomic::AtomicBool>,
}

impl Default for DevMockLayaRuntimeAdapter {
    fn default() -> Self {
        Self::new(LayaInstallProfile::Recommended)
    }
}

impl DevMockLayaRuntimeAdapter {
    pub fn new(profile: LayaInstallProfile) -> Self {
        let model = match profile {
            LayaInstallProfile::GpuAccelerated => "laya-decision-1b-gpu".to_owned(),
            LayaInstallProfile::CpuOnly => "laya-decision-1b-cpu-q4".to_owned(),
            LayaInstallProfile::CustomModel => "laya-decision-custom".to_owned(),
            LayaInstallProfile::Recommended | LayaInstallProfile::NotNow => {
                "laya-decision-1b-dev".to_owned()
            }
        };
        Self {
            id: "laya".to_owned(),
            model,
            profile,
            warmed_up: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    pub fn profile(&self) -> LayaInstallProfile {
        self.profile
    }
}

#[async_trait::async_trait]
impl DecisionProvider for DevMockLayaRuntimeAdapter {
    fn id(&self) -> &str {
        &self.id
    }

    fn locality(&self) -> ProviderLocality {
        ProviderLocality::Local
    }

    async fn decide(
        &self,
        request: &DecisionRequest,
        cancel: &DecisionCancelToken,
    ) -> Result<DecisionResult, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::Cancelled);
        }
        if self.killed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ProviderError::unavailable("laya runtime was terminated"));
        }

        let usage = Some(ProviderUsage {
            input_tokens: 0,
            output_tokens: 0,
            estimated_cost_usd: 0.0,
        });

        // Deterministic closed-ended selection strictly bound to `trusted_frame`.
        if let Some(action) = request.trusted_frame.allowed_actions.first() {
            let mut args = serde_json::Map::new();
            if let Some(ref target) = action.target_path {
                args.insert("path".to_owned(), serde_json::json!(target));
            }
            match action.action_id.as_str() {
                "write_file" => {
                    args.entry("path".to_owned())
                        .or_insert_with(|| serde_json::json!("src/lib.rs"));
                    args.insert(
                        "content".to_owned(),
                        serde_json::json!("// laya local proposal\n"),
                    );
                }
                "bash_allowlisted" => {
                    args.insert("command".to_owned(), serde_json::json!("git status"));
                }
                "bash_gated" => {
                    args.insert("command".to_owned(), serde_json::json!("cargo check"));
                }
                "run_workflow" => {
                    args.insert("workflow_id".to_owned(), serde_json::json!("default_check"));
                }
                _ => {}
            }
            let conf = if request.task_type.contains("uncertain") || action.risk >= RiskLevel::High
            {
                0.92
            } else {
                0.91
            };
            let mut probs = BTreeMap::new();
            probs.insert(action.action_id.clone(), conf);
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Action,
                value: serde_json::json!({
                    "action_id": action.action_id,
                    "args": args,
                }),
                probabilities: probs,
                raw_confidence: conf,
                evidence_refs: request
                    .untrusted_evidence
                    .iter()
                    .take(2)
                    .map(|e| e.id.clone())
                    .collect(),
                risk: action.risk,
                latency_ms: 18,
                reasoning_summary: Some("local laya deterministic decision".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        if !request.trusted_frame.options.is_empty() {
            let mut probs = BTreeMap::new();
            let n = request.trusted_frame.options.len();
            let top_prob = if n == 1 { 1.0 } else { 0.86 };
            let tail_prob = if n > 1 {
                (1.0 - top_prob) / ((n - 1) as f64)
            } else {
                0.0
            };
            for (idx, opt) in request.trusted_frame.options.iter().enumerate() {
                probs.insert(opt.id.clone(), if idx == 0 { top_prob } else { tail_prob });
            }
            let best = &request.trusted_frame.options[0];
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Choice,
                value: serde_json::json!(best.id),
                probabilities: probs,
                raw_confidence: top_prob,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms: 16,
                reasoning_summary: Some("local laya choice evaluation".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        if request.task_type.contains("score") {
            let mut probs = BTreeMap::new();
            probs.insert("1".to_owned(), 0.15);
            probs.insert("2".to_owned(), 0.85);
            return Ok(DecisionResult {
                provider: self.id.clone(),
                model: self.model.clone(),
                decision_type: DecisionType::Score,
                value: serde_json::json!(0.85),
                probabilities: probs,
                raw_confidence: 0.85,
                evidence_refs: Vec::new(),
                risk: RiskLevel::Low,
                latency_ms: 15,
                reasoning_summary: Some("local laya score evaluation".to_owned()),
                validation_errors: Vec::new(),
                usage,
            });
        }

        let mut probs = BTreeMap::new();
        probs.insert("true".to_owned(), 0.90);
        probs.insert("false".to_owned(), 0.10);
        Ok(DecisionResult {
            provider: self.id.clone(),
            model: self.model.clone(),
            decision_type: DecisionType::Binary,
            value: serde_json::json!(true),
            probabilities: probs,
            raw_confidence: 0.90,
            evidence_refs: Vec::new(),
            risk: RiskLevel::Low,
            latency_ms: 14,
            reasoning_summary: Some("local laya binary evaluation".to_owned()),
            validation_errors: Vec::new(),
            usage,
        })
    }
}

#[async_trait::async_trait]
impl LayaRuntimeAdapter for DevMockLayaRuntimeAdapter {
    async fn warm_up(&self, cancel: &DecisionCancelToken) -> Result<(), LayaError> {
        if cancel.is_cancelled() {
            return Err(LayaError::Cancelled);
        }
        self.killed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.warmed_up
            .store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    async fn self_test(
        &self,
        cancel: &DecisionCancelToken,
    ) -> Result<LayaSelfTestReport, LayaError> {
        let started = std::time::Instant::now();
        self.warm_up(cancel).await?;

        let base_snapshot = WorkspaceSnapshot {
            snapshot_id: "laya-selftest".to_owned(),
            workspace_root: ".".to_owned(),
            git_head: None,
            document_versions: BTreeMap::new(),
            workspace_trusted: true,
            trust_epoch: 1,
            local_only: true,
            captured_at_ms: 0,
        };

        // 1. Binary sanity probe
        let bin_req = DecisionRequest {
            request_id: "selftest-binary".to_owned(),
            task_type: "selftest.binary".to_owned(),
            snapshot: base_snapshot.clone(),
            trusted_frame: TrustedFrame {
                question: "Is local self-test active?".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let bin_res = self
            .decide(&bin_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if bin_res.decision_type != DecisionType::Binary || !bin_res.raw_confidence.is_finite() {
            return Err(LayaError::runtime(
                "binary self-test probe returned invalid result",
            ));
        }

        // 2. Choice sanity probe
        let choice_req = DecisionRequest {
            request_id: "selftest-choice".to_owned(),
            task_type: "selftest.choice".to_owned(),
            snapshot: base_snapshot.clone(),
            trusted_frame: TrustedFrame {
                question: "Pick safe probe".to_owned(),
                options: vec![
                    crate::types::DecisionOption {
                        id: "opt_a".to_owned(),
                        label: "Safe inspect".to_owned(),
                        action_id: None,
                    },
                    crate::types::DecisionOption {
                        id: "opt_b".to_owned(),
                        label: "Defer".to_owned(),
                        action_id: None,
                    },
                ],
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let choice_res = self
            .decide(&choice_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if choice_res.decision_type != DecisionType::Choice {
            return Err(LayaError::runtime(
                "choice self-test probe returned wrong type",
            ));
        }

        // 3. Score sanity probe
        let score_req = DecisionRequest {
            request_id: "selftest-score".to_owned(),
            task_type: "selftest.score".to_owned(),
            snapshot: base_snapshot,
            trusted_frame: TrustedFrame {
                question: "Score readiness".to_owned(),
                options: Vec::new(),
                allowed_actions: Vec::new(),
                permission_mode: PermissionMode::ReadOnly,
                rules_digest: None,
            },
            untrusted_evidence: Vec::new(),
            deadline_ms: 500,
        };
        let score_res = self
            .decide(&score_req, cancel)
            .await
            .map_err(|e| LayaError::runtime(e.to_string()))?;
        if score_res.decision_type != DecisionType::Score {
            return Err(LayaError::runtime(
                "score self-test probe returned wrong type",
            ));
        }

        Ok(LayaSelfTestReport {
            passed: true,
            checks_run: 3,
            latency_ms: started.elapsed().as_millis() as u64,
            detail: format!(
                "DevMockLayaRuntimeAdapter ({}) passed 3/3 probes",
                self.model
            ),
        })
    }

    async fn health_check(&self) -> Result<LayaHealthStatus, LayaError> {
        let ready = !self.killed.load(std::sync::atomic::Ordering::SeqCst);
        Ok(LayaHealthStatus {
            ready,
            version: DEV_MOCK_LAYA_VERSION.to_owned(),
            detail: if self.warmed_up.load(std::sync::atomic::Ordering::SeqCst) {
                "warmed up".to_owned()
            } else {
                "idle".to_owned()
            },
        })
    }

    fn hard_kill(&self) -> Result<(), LayaError> {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.warmed_up
            .store(false, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }
}

/// Verify both SHA-256 digest and Ed25519 signature over `bytes` BEFORE atomic promotion.
pub fn verify_laya_artifact(
    bytes: &[u8],
    expected_sha256_hex: &str,
    signature_hex: &str,
    public_key_hex: &str,
) -> Result<String, LayaError> {
    let expected_norm = expected_sha256_hex.trim().to_ascii_lowercase();
    if expected_norm.len() != 64 || !expected_norm.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(LayaError::verification(
            "expected SHA-256 must be 64 hex chars",
        ));
    }

    let pk_bytes = decode_hex_fixed::<32>(public_key_hex)
        .map_err(|e| LayaError::verification(format!("invalid Ed25519 public key: {e}")))?;
    let sig_bytes = decode_hex_fixed::<64>(signature_hex)
        .map_err(|e| LayaError::verification(format!("invalid Ed25519 signature: {e}")))?;

    let verifying_key = VerifyingKey::from_bytes(&pk_bytes)
        .map_err(|e| LayaError::verification(format!("invalid Ed25519 verifying key: {e}")))?;
    let signature = Signature::from_bytes(&sig_bytes);

    let actual_sha256 = sha256_bytes(bytes);
    if actual_sha256 != expected_norm {
        return Err(LayaError::verification(format!(
            "SHA-256 digest mismatch (expected {expected_norm}, got {actual_sha256})"
        )));
    }

    verifying_key
        .verify_strict(bytes, &signature)
        .map_err(|e| LayaError::verification(format!("Ed25519 signature mismatch: {e}")))?;

    Ok(actual_sha256)
}

fn decode_hex_fixed<const N: usize>(hex_str: &str) -> Result<[u8; N], String> {
    let trimmed = hex_str.trim();
    if trimmed.len() != N * 2 {
        return Err(format!(
            "expected {} hex chars, got {}",
            N * 2,
            trimmed.len()
        ));
    }
    let mut out = [0u8; N];
    for (i, slot) in out.iter_mut().enumerate() {
        let pair = &trimmed[i * 2..i * 2 + 2];
        *slot = u8::from_str_radix(pair, 16).map_err(|e| format!("invalid hex byte: {e}"))?;
    }
    Ok(out)
}

fn validate_version_segment(version: &str) -> Result<&str, LayaError> {
    let trimmed = version.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(LayaError::InvalidVersion(format!(
            "unsafe version identifier: {version}"
        )));
    }
    Ok(trimmed)
}

/// Manages staged download, cryptographic verification, atomic activation,
/// rollback, and clean uninstall under an isolated Laya root directory.
pub struct LayaLifecycleManager {
    root: PathBuf,
    state: Mutex<LayaLifecycleState>,
}

impl LayaLifecycleManager {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let initial = match read_active_metadata(&root) {
            Some(meta) if root.join("versions").join(&meta.active_version).exists() => {
                LayaLifecycleState::Ready {
                    version: meta.active_version,
                    profile: meta.profile,
                    digest: meta.digest,
                }
            }
            _ => LayaLifecycleState::NotInstalled,
        };
        Self {
            root,
            state: Mutex::new(initial),
        }
    }

    pub fn from_env() -> Result<Self, LayaError> {
        Ok(Self::new(resolve_laya_root()?))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn state(&self) -> LayaLifecycleState {
        self.state.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn active_metadata(&self) -> Option<LayaActiveMetadata> {
        read_active_metadata(&self.root)
    }

    fn set_state(&self, next: LayaLifecycleState) {
        let sanitized = match next {
            LayaLifecycleState::Installing {
                progress_pct,
                stage,
            } => LayaLifecycleState::Installing {
                progress_pct: progress_pct.min(100),
                stage: scrub_secrets(&stage),
            },
            LayaLifecycleState::Failed { reason } => LayaLifecycleState::Failed {
                reason: scrub_secrets(&reason),
            },
            other => other,
        };
        *self.state.lock().unwrap_or_else(|p| p.into_inner()) = sanitized;
    }

    /// Stage, verify SHA-256 + Ed25519 signature, and atomically activate a Laya runtime payload.
    /// Any digest or signature error aborts BEFORE modifying `versions/` or `active.json`,
    /// purges staging, and preserves any previously active version.
    pub fn install_verified_bytes(
        &self,
        version: &str,
        profile: LayaInstallProfile,
        bytes: &[u8],
        expected_sha256_hex: &str,
        signature_hex: &str,
        public_key_hex: &str,
    ) -> Result<LayaActiveMetadata, LayaError> {
        let version = validate_version_segment(version)?;
        let staging_dir = self.root.join("staging");
        std::fs::create_dir_all(&staging_dir)
            .map_err(|e| LayaError::io(format!("create staging dir: {e}")))?;
        let part_path = staging_dir.join(format!("{version}.part"));
        std::fs::write(&part_path, bytes)
            .map_err(|e| LayaError::io(format!("write staging part: {e}")))?;

        self.set_state(LayaLifecycleState::Installing {
            progress_pct: 75,
            stage: "verifying sha256 and ed25519 signature".to_owned(),
        });

        let digest =
            match verify_laya_artifact(bytes, expected_sha256_hex, signature_hex, public_key_hex) {
                Ok(d) => d,
                Err(err) => {
                    let _ = std::fs::remove_file(&part_path);
                    self.restore_or_fail_state(&err.to_string());
                    return Err(err);
                }
            };

        self.activate_verified_part(version, profile, &part_path, digest)
    }

    pub async fn install_with_downloader(
        &self,
        artifact: &LayaReleaseArtifact,
        downloader: &dyn LayaDownloader,
        cancel: &DecisionCancelToken,
    ) -> Result<LayaActiveMetadata, LayaError> {
        let version = validate_version_segment(&artifact.version)?.to_owned();
        let staging_dir = self.root.join("staging");
        std::fs::create_dir_all(&staging_dir)
            .map_err(|e| LayaError::io(format!("create staging dir: {e}")))?;
        let part_path = staging_dir.join(format!("{version}.part"));

        self.set_state(LayaLifecycleState::Installing {
            progress_pct: 10,
            stage: "downloading artifact".to_owned(),
        });

        let downloaded = match downloader
            .download_to_staging(&artifact.download_url, &part_path, cancel)
            .await
        {
            Ok(path) => path,
            Err(err) => {
                self.restore_or_fail_state(&err.to_string());
                return Err(err);
            }
        };

        let bytes = std::fs::read(&downloaded)
            .map_err(|e| LayaError::io(format!("read staged artifact: {e}")))?;
        self.set_state(LayaLifecycleState::Installing {
            progress_pct: 80,
            stage: "verifying sha256 and ed25519 signature".to_owned(),
        });

        let digest = match verify_laya_artifact(
            &bytes,
            &artifact.sha256_hex,
            &artifact.ed25519_signature_hex,
            &artifact.public_key_hex,
        ) {
            Ok(d) => d,
            Err(err) => {
                let _ = std::fs::remove_file(&downloaded);
                self.restore_or_fail_state(&err.to_string());
                return Err(err);
            }
        };

        self.activate_verified_part(&version, artifact.profile, &downloaded, digest)
    }

    /// Install the deterministic dev/mock runtime manifest locally without any network call.
    pub fn install_dev_mock(
        &self,
        profile: LayaInstallProfile,
    ) -> Result<LayaActiveMetadata, LayaError> {
        self.install_dev_mock_version(DEV_MOCK_LAYA_VERSION, profile)
    }

    /// Install a named deterministic dev/mock runtime version (useful for testing rollback).
    pub fn install_dev_mock_version(
        &self,
        version: &str,
        profile: LayaInstallProfile,
    ) -> Result<LayaActiveMetadata, LayaError> {
        let payload = format!(
            "{{\"runtime\":\"dev-mock\",\"version\":\"{}\",\"profile\":\"{:?}\"}}",
            version, profile
        );
        let bytes = payload.as_bytes();
        // Deterministic dev-only Ed25519 keypair for local mock bundle verification.
        let signing_key = ed25519_dalek::SigningKey::from_bytes(&[0x4Cu8; 32]);
        use ed25519_dalek::Signer as _;
        let sig = signing_key.sign(bytes);
        let pk_hex = encode_hex(&signing_key.verifying_key().to_bytes());
        let sig_hex = encode_hex(&sig.to_bytes());
        let sha_hex = sha256_bytes(bytes);

        self.install_verified_bytes(version, profile, bytes, &sha_hex, &sig_hex, &pk_hex)
    }

    fn activate_verified_part(
        &self,
        version: &str,
        profile: LayaInstallProfile,
        part_path: &Path,
        digest: String,
    ) -> Result<LayaActiveMetadata, LayaError> {
        let versions_dir = self.root.join("versions");
        let target_dir = versions_dir.join(version);
        let staging_dir = self.root.join("staging");
        let staged_dir = staging_dir.join(format!("{version}.unpacked"));
        if staged_dir.exists() {
            let _ = std::fs::remove_dir_all(&staged_dir);
        }
        std::fs::create_dir_all(&staged_dir)
            .map_err(|e| LayaError::io(format!("create staged version dir: {e}")))?;
        let staged_bin = staged_dir.join("laya-runtime.bin");
        std::fs::copy(part_path, &staged_bin)
            .map_err(|e| LayaError::io(format!("copy verified payload: {e}")))?;
        let _ = std::fs::remove_file(part_path);

        std::fs::create_dir_all(&versions_dir)
            .map_err(|e| LayaError::io(format!("create versions dir: {e}")))?;
        if target_dir.exists() {
            let _ = std::fs::remove_dir_all(&target_dir);
        }
        std::fs::rename(&staged_dir, &target_dir)
            .map_err(|e| LayaError::io(format!("promote version dir: {e}")))?;

        let prior = read_active_metadata(&self.root);
        let (previous_version, previous_profile, previous_digest) = match prior {
            Some(prev) if prev.active_version != version => (
                Some(prev.active_version),
                Some(prev.profile),
                Some(prev.digest),
            ),
            Some(prev) => (
                prev.previous_version,
                prev.previous_profile,
                prev.previous_digest,
            ),
            None => (None, None, None),
        };

        let meta = LayaActiveMetadata {
            active_version: version.to_owned(),
            profile,
            digest: digest.clone(),
            previous_version,
            previous_profile,
            previous_digest,
            installed_at_ms: now_millis(),
        };
        write_active_metadata(&self.root, &meta)?;
        self.set_state(LayaLifecycleState::Ready {
            version: version.to_owned(),
            profile,
            digest,
        });
        Ok(meta)
    }

    fn restore_or_fail_state(&self, reason: &str) {
        if let Some(prev) = read_active_metadata(&self.root) {
            if self
                .root
                .join("versions")
                .join(&prev.active_version)
                .exists()
            {
                self.set_state(LayaLifecycleState::Ready {
                    version: prev.active_version,
                    profile: prev.profile,
                    digest: prev.digest,
                });
                return;
            }
        }
        self.set_state(LayaLifecycleState::Failed {
            reason: scrub_secrets(reason),
        });
    }

    pub fn rollback(&self) -> Result<LayaActiveMetadata, LayaError> {
        let current = read_active_metadata(&self.root).ok_or_else(|| {
            LayaError::RollbackUnavailable("no active Laya installation exists".to_owned())
        })?;
        let prev_ver = current.previous_version.clone().ok_or_else(|| {
            LayaError::RollbackUnavailable("no previous Laya version recorded".to_owned())
        })?;
        let prev_dir = self.root.join("versions").join(&prev_ver);
        if !prev_dir.exists() {
            return Err(LayaError::RollbackUnavailable(format!(
                "previous version `{prev_ver}` is missing from disk"
            )));
        }
        let next = LayaActiveMetadata {
            active_version: prev_ver.clone(),
            profile: current.previous_profile.unwrap_or(current.profile),
            digest: current
                .previous_digest
                .unwrap_or_else(|| current.digest.clone()),
            previous_version: Some(current.active_version),
            previous_profile: Some(current.profile),
            previous_digest: Some(current.digest),
            installed_at_ms: now_millis(),
        };
        write_active_metadata(&self.root, &next)?;
        self.set_state(LayaLifecycleState::Ready {
            version: next.active_version.clone(),
            profile: next.profile,
            digest: next.digest.clone(),
        });
        Ok(next)
    }

    pub fn uninstall(&self) -> Result<(), LayaError> {
        for dir_name in ["versions", "staging"] {
            let dir = self.root.join(dir_name);
            if dir.exists() {
                std::fs::remove_dir_all(&dir)
                    .map_err(|e| LayaError::io(format!("remove {dir_name}: {e}")))?;
            }
        }
        let active_path = self.root.join("active.json");
        if active_path.exists() {
            std::fs::remove_file(&active_path)
                .map_err(|e| LayaError::io(format!("remove active.json: {e}")))?;
        }
        self.set_state(LayaLifecycleState::NotInstalled);
        Ok(())
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn read_active_metadata(root: &Path) -> Option<LayaActiveMetadata> {
    let raw = std::fs::read_to_string(root.join("active.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

fn write_active_metadata(root: &Path, meta: &LayaActiveMetadata) -> Result<(), LayaError> {
    std::fs::create_dir_all(root).map_err(|e| LayaError::io(format!("create laya root: {e}")))?;
    let json = serde_json::to_string_pretty(meta)
        .map_err(|e| LayaError::io(format!("serialize active.json: {e}")))?;
    let tmp = root.join("active.json.tmp");
    std::fs::write(&tmp, json.as_bytes())
        .map_err(|e| LayaError::io(format!("write active.json.tmp: {e}")))?;
    let target = root.join("active.json");
    if target.exists() {
        let _ = std::fs::remove_file(&target);
    }
    std::fs::rename(&tmp, &target)
        .map_err(|e| LayaError::io(format!("commit active.json: {e}")))?;
    Ok(())
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn signed_bundle(payload: &[u8], seed: u8) -> (String, String, String) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let sig = sk.sign(payload);
        (
            sha256_bytes(payload),
            encode_hex(&sig.to_bytes()),
            encode_hex(&sk.verifying_key().to_bytes()),
        )
    }

    #[test]
    fn hardware_probe_recommends_all_profiles_cleanly() {
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                true,
                50 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::GpuAccelerated
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                false,
                50 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::Recommended
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                2,
                4 * 1024 * 1024 * 1024,
                2 * 1024 * 1024 * 1024,
                false,
                20 * 1024 * 1024 * 1024
            ),
            LayaInstallProfile::CpuOnly
        );
        assert_eq!(
            LayaHardwareProbe::recommend_profile(
                8,
                16 * 1024 * 1024 * 1024,
                8 * 1024 * 1024 * 1024,
                false,
                100 * 1024 * 1024
            ),
            LayaInstallProfile::NotNow
        );
    }

    #[test]
    fn bad_sha256_or_bad_signature_aborts_before_activation_and_preserves_prior_version() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = LayaLifecycleManager::new(dir.path());

        let v1 = b"laya-binary-v1";
        let (sha1, sig1, pk1) = signed_bundle(v1, 1);
        let meta1 = mgr
            .install_verified_bytes(
                "1.0.0",
                LayaInstallProfile::Recommended,
                v1,
                &sha1,
                &sig1,
                &pk1,
            )
            .expect("v1 install succeeds");
        assert_eq!(meta1.active_version, "1.0.0");

        // Corrupt SHA-256 on v2
        let v2 = b"laya-binary-v2";
        let (_, sig2, pk2) = signed_bundle(v2, 2);
        let bad_sha = "0".repeat(64);
        let err = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::CpuOnly,
                v2,
                &bad_sha,
                &sig2,
                &pk2,
            )
            .expect_err("corrupt sha256 must fail");
        assert!(matches!(err, LayaError::VerificationFailed(_)));
        assert!(
            !dir.path().join("versions/2.0.0").exists(),
            "bad version must not activate"
        );
        assert!(
            !dir.path().join("staging/2.0.0.part").exists(),
            "staging must be purged"
        );
        assert_eq!(mgr.active_metadata().unwrap().active_version, "1.0.0");

        // Invalid Ed25519 signature on v2
        let sha2 = sha256_bytes(v2);
        let bad_sig = "ff".repeat(64);
        let err_sig = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::CpuOnly,
                v2,
                &sha2,
                &bad_sig,
                &pk2,
            )
            .expect_err("invalid ed25519 signature must fail");
        assert!(matches!(err_sig, LayaError::VerificationFailed(_)));
        assert!(!dir.path().join("versions/2.0.0").exists());
        assert_eq!(mgr.active_metadata().unwrap().active_version, "1.0.0");
        assert!(matches!(
            mgr.state(),
            LayaLifecycleState::Ready { version, .. } if version == "1.0.0"
        ));
    }

    #[tokio::test]
    async fn laya_update_rollback_uninstall_and_self_test() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mgr = LayaLifecycleManager::new(dir.path());

        let v1 = b"laya-v1";
        let (sha1, sig1, pk1) = signed_bundle(v1, 3);
        mgr.install_verified_bytes(
            "1.0.0",
            LayaInstallProfile::Recommended,
            v1,
            &sha1,
            &sig1,
            &pk1,
        )
        .expect("install v1");

        let v2 = b"laya-v2";
        let (sha2, sig2, pk2) = signed_bundle(v2, 3);
        let meta2 = mgr
            .install_verified_bytes(
                "2.0.0",
                LayaInstallProfile::GpuAccelerated,
                v2,
                &sha2,
                &sig2,
                &pk2,
            )
            .expect("install v2");
        assert_eq!(meta2.active_version, "2.0.0");
        assert_eq!(meta2.previous_version.as_deref(), Some("1.0.0"));

        let rolled = mgr.rollback().expect("rollback to v1");
        assert_eq!(rolled.active_version, "1.0.0");
        assert_eq!(rolled.previous_version.as_deref(), Some("2.0.0"));

        let adapter = DevMockLayaRuntimeAdapter::new(LayaInstallProfile::Recommended);
        let cancel = DecisionCancelToken::new();
        let report = adapter.self_test(&cancel).await.expect("self test");
        assert!(report.passed);
        assert_eq!(report.checks_run, 3);

        mgr.uninstall().expect("uninstall");
        assert_eq!(mgr.state(), LayaLifecycleState::NotInstalled);
        assert!(!dir.path().join("versions").exists());
        assert!(!dir.path().join("staging").exists());
        assert!(!dir.path().join("active.json").exists());
    }
}
