use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ed25519_dalek::{Signature, VerifyingKey};

use crate::providers::DecisionCancelToken;
use crate::scrub_secrets;
use crate::snapshot::sha256_bytes;

use super::hardware::resolve_laya_root;
use super::types::{
    LayaActiveMetadata, LayaDownloader, LayaError, LayaInstallProfile, LayaLifecycleState,
    LayaReleaseArtifact,
};
use super::DEV_MOCK_LAYA_VERSION;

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

pub(super) fn encode_hex(bytes: &[u8]) -> String {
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
