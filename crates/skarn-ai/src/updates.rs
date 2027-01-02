//! The "Check for updates" client (Phase 6b, UI_SPEC.md §11, RELEASE.md §4).
//!
//! One GET against the GitHub Releases API for the repo's latest release,
//! followed by Ed25519 Minisign verification of `SHA256SUMS.txt` against the
//! pinned release public key before any artifact digest is trusted or any
//! binary is downloaded. This is the only non-gateway HTTP in the app; it
//! lives in skarn-ai so the workspace keeps a single HTTP stack (rustls
//! reqwest — PLAN.md §4.7).
//!
//! Version comparison is a numeric triple compare (`v0.6.0` > `0.1.0`): a
//! tag that does not parse as a semver-ish triple is reported as *not*
//! newer (never a false "update available" for a malformed tag).

use futures_util::StreamExt;
use minisign_verify::{PublicKey, Signature};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;

use skarn_core::SkarnError;

/// In-app updater kill-switch. Enabled for v0.2.0 with mandatory fail-closed
/// Ed25519 Minisign verification of `SHA256SUMS.txt`.
pub const UPDATES_ENABLED: bool = true;

/// Pinned Ed25519 Minisign public key for official `codeREDxbt/Skarn` releases.
/// Paired with the protected `release-signing` GitHub Environment.
pub const SKARN_RELEASE_MINISIGN_PUBKEY: &str =
    "RWSPUSkEXyMLHsSHQDxachHHzZ45tlakVEOV0eW9WK/N79UVFRqw4ZlI";

/// Upper bound on text metadata downloads (`SHA256SUMS.txt` and `.minisig`).
const MAX_METADATA_BYTES: usize = 256 * 1024;

/// The repository's public home, from the workspace manifest
/// (`[workspace.package] repository`). Shared by the About dialog and the
/// update check, so a rename is a one-line Cargo.toml change.
pub const REPOSITORY_URL: &str = env!("CARGO_PKG_REPOSITORY");

/// The `owner/repo` part of [`REPOSITORY_URL`] (no scheme, no `.git`).
pub fn release_slug() -> &'static str {
    let url = REPOSITORY_URL.trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    url.strip_prefix("https://github.com/")
        .or_else(|| url.strip_prefix("http://github.com/"))
        .unwrap_or(url)
}

/// The repo's "latest release" endpoint, derived from the workspace manifest
/// so a repository rename cannot leave the update check on a stale slug.
pub fn latest_release_url() -> String {
    format!(
        "https://api.github.com/repos/{}/releases/latest",
        release_slug()
    )
}

/// What the update check learned about the latest published release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    /// The release's tag as published (e.g. `v0.6.0`).
    pub tag: String,
    /// The release page's URL (the toast's "download" link).
    pub html_url: String,
    /// Whether the tag is a semver-ish triple strictly newer than the
    /// running build.
    pub newer: bool,
    /// The release's `Skarn-Setup-<ver>.exe` asset, when published.
    pub installer: Option<ReleaseAsset>,
    /// The matching `.exe.sha256` sidecar asset, when published.
    pub checksum: Option<ReleaseAsset>,
    /// The release's unified `SHA256SUMS.txt` asset, when published.
    pub checksums_manifest: Option<ReleaseAsset>,
    /// The detached Ed25519 Minisign signature `SHA256SUMS.txt.minisig`.
    pub checksums_signature: Option<ReleaseAsset>,
    /// The Linux x86_64 tarball (`skarn-<ver>-x86_64-linux.tar.gz`).
    pub linux_tarball: Option<ReleaseAsset>,
    /// The Linux x86_64 Debian package (`skarn_<ver>_amd64.deb`).
    pub linux_deb: Option<ReleaseAsset>,
    /// Optional release notes markdown body from the GitHub Releases API.
    pub body: Option<String>,
}

/// One file attached to a GitHub release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseAsset {
    pub name: String,
    pub download_url: String,
    /// GitHub-reported size in bytes (0 when the payload omitted it).
    pub size: u64,
}

#[derive(Deserialize)]
struct ReleaseJson {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<AssetJson>,
}

#[derive(Clone, Deserialize)]
struct AssetJson {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
}

impl AssetJson {
    fn into_asset(self) -> ReleaseAsset {
        ReleaseAsset {
            name: self.name,
            download_url: self.browser_download_url,
            size: self.size,
        }
    }
}

/// Parse a `v0.6.0` / `0.6.0` triple. `None` for anything else (suffixes
/// like `-rc1` are not produced by the release pipeline and never compare
/// newer).
fn version_triple(tag: &str) -> Option<(u64, u64, u64)> {
    let tag = tag.strip_prefix('v').unwrap_or(tag);
    let mut parts = tag.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

fn updates_disabled_error() -> SkarnError {
    SkarnError::Net(
        "in-app updates are disabled in this build (release channel not configured)".into(),
    )
}

/// The update check (UI_SPEC.md §11): fetch the latest release and compare
/// it against `current` (the running build's `CARGO_PKG_VERSION`).
pub async fn check_latest_release(current: &str) -> Result<ReleaseInfo, SkarnError> {
    if !UPDATES_ENABLED {
        return Err(updates_disabled_error());
    }
    check_latest_release_at(&latest_release_url(), current).await
}

/// The same check against an explicit endpoint (the wiremock seam).
pub async fn check_latest_release_at(url: &str, current: &str) -> Result<ReleaseInfo, SkarnError> {
    let response = update_client()?
        .get(url)
        .send()
        .await
        .map_err(|error| SkarnError::Net(error.to_string()))?;
    if !response.status().is_success() {
        return Err(SkarnError::Net(format!(
            "releases endpoint answered {}",
            response.status()
        )));
    }
    let release: ReleaseJson = response
        .json()
        .await
        .map_err(|error| SkarnError::Net(format!("unreadable release payload: {error}")))?;
    let newer = match (version_triple(&release.tag_name), version_triple(current)) {
        (Some(latest), Some(current)) => latest > current,
        _ => false,
    };
    let version = release
        .tag_name
        .strip_prefix('v')
        .unwrap_or(&release.tag_name);
    let installer_name = format!("Skarn-Setup-{version}.exe");
    let checksum_name = format!("{installer_name}.sha256");
    let linux_tar_name = format!("skarn-{version}-x86_64-linux.tar.gz");
    let linux_deb_name = format!("skarn_{version}_amd64.deb");
    let asset = |name: &str| {
        release
            .assets
            .iter()
            .find(|candidate| candidate.name == name)
            .map(|candidate| candidate.clone().into_asset())
    };
    Ok(ReleaseInfo {
        tag: release.tag_name,
        html_url: release.html_url,
        newer,
        installer: asset(&installer_name),
        checksum: asset(&checksum_name),
        checksums_manifest: asset("SHA256SUMS.txt"),
        checksums_signature: asset("SHA256SUMS.txt.minisig"),
        linux_tarball: asset(&linux_tar_name),
        linux_deb: asset(&linux_deb_name),
        body: release.body,
    })
}

/// Verify `SHA256SUMS.txt` bytes against a detached Minisign signature and
/// enforce exact `tag:<expected_tag>` and `repo:<expected_repo>` tokens inside
/// the cryptographically signed trusted comment.
///
/// Legacy (non-prehashed) Ed25519 signatures are always rejected
/// (`allow_legacy = false`). Duplicate or conflicting `tag:` / `repo:` tokens
/// are rejected to prevent ambiguity attacks.
pub fn verify_sha256sums_signature(
    sums_bytes: &[u8],
    minisig_text: &str,
    pubkey_b64: &str,
    expected_tag: &str,
    expected_repo: &str,
) -> Result<String, SkarnError> {
    let expected_tag = expected_tag.trim();
    let expected_repo = expected_repo.trim();
    if expected_tag.is_empty() || expected_repo.is_empty() {
        return Err(SkarnError::Net(
            "cannot verify release signature without target tag and repository".into(),
        ));
    }
    if sums_bytes.is_empty() {
        return Err(SkarnError::Net("SHA256SUMS.txt is empty".into()));
    }
    if minisig_text.trim().is_empty() {
        return Err(SkarnError::Net("SHA256SUMS.txt.minisig is empty".into()));
    }

    let public_key = PublicKey::from_base64(pubkey_b64.trim())
        .map_err(|error| SkarnError::Net(format!("invalid pinned Minisign public key: {error}")))?;
    let signature = Signature::decode(minisig_text).map_err(|error| {
        SkarnError::Net(format!("invalid SHA256SUMS.txt.minisig signature: {error}"))
    })?;

    public_key
        .verify(sums_bytes, &signature, false)
        .map_err(|error| {
            SkarnError::Net(format!(
                "SHA256SUMS.txt failed Minisign verification: {error}"
            ))
        })?;

    let trusted_comment = signature.trusted_comment();
    let mut tag_matches = 0usize;
    let mut repo_matches = 0usize;
    for token in trusted_comment.split_whitespace() {
        if let Some(tag_value) = token.strip_prefix("tag:") {
            if tag_value != expected_tag {
                return Err(SkarnError::Net(format!(
                    "signature trusted comment tag '{tag_value}' does not match target '{expected_tag}'"
                )));
            }
            tag_matches += 1;
        } else if let Some(repo_value) = token.strip_prefix("repo:") {
            if !repo_value.eq_ignore_ascii_case(expected_repo) {
                return Err(SkarnError::Net(format!(
                    "signature trusted comment repo '{repo_value}' does not match expected '{expected_repo}'"
                )));
            }
            repo_matches += 1;
        }
    }

    if tag_matches != 1 {
        return Err(SkarnError::Net(format!(
            "signature trusted comment must contain exactly one matching tag:{expected_tag} token (found {tag_matches})"
        )));
    }
    if repo_matches != 1 {
        return Err(SkarnError::Net(format!(
            "signature trusted comment must contain exactly one matching repo:{expected_repo} token (found {repo_matches})"
        )));
    }

    Ok(trusted_comment.to_string())
}

/// Extract the SHA-256 hex digest for an exact leaf `target_filename` from a
/// verified `SHA256SUMS.txt` manifest.
///
/// Supports both text (`<hash>  <name>`) and binary (`<hash> *<name>`) GNU
/// `sha256sum` lines. Rejects path separators, malformed lines, and duplicate
/// entries with conflicting digests.
pub fn parse_sha256sums_entry(sums_text: &str, target_filename: &str) -> Option<String> {
    let target = target_filename.trim();
    if target.is_empty() || target.contains('/') || target.contains('\\') || target.contains("..") {
        return None;
    }

    let mut matched_digest: Option<String> = None;
    for raw_line in sums_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let mut parts = line.splitn(2, [' ', '\t']);
        let digest = parts.next()?.trim().to_ascii_lowercase();
        let rest = parts.next()?.trim_start();
        let name = rest.strip_prefix('*').unwrap_or(rest).trim_start();
        if digest.len() != 64 || !digest.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        if name == target {
            if let Some(existing) = &matched_digest {
                if existing != &digest {
                    return None;
                }
            } else {
                matched_digest = Some(digest);
            }
        }
    }
    matched_digest
}

/// Parse a published `.sha256` file: one lowercase-or-uppercase hex digest,
/// optionally followed by the file name. `None` for anything else, so a
/// truncated or HTML error page can never compare equal to a download.
pub fn parse_checksum(text: &str) -> Option<String> {
    let digest = text.split_whitespace().next()?.to_ascii_lowercase();
    if digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(digest)
    } else {
        None
    }
}

fn update_client() -> Result<reqwest::Client, SkarnError> {
    reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .read_timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::limited(5))
        // GitHub's API rejects requests without a User-Agent.
        .user_agent(concat!("skarn/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|error| SkarnError::Net(error.to_string()))
}

/// Fetch a bounded raw metadata asset (`SHA256SUMS.txt` or `.minisig`).
pub async fn fetch_bytes_asset(url: &str, label: &str) -> Result<Vec<u8>, SkarnError> {
    if !UPDATES_ENABLED {
        return Err(updates_disabled_error());
    }
    fetch_bytes_asset_raw(url, label).await
}

/// Fetch a bounded raw metadata asset without checking `UPDATES_ENABLED`
/// (internal helper reused by loopback test seams).
pub async fn fetch_bytes_asset_raw(url: &str, label: &str) -> Result<Vec<u8>, SkarnError> {
    let response = update_client()?
        .get(url)
        .send()
        .await
        .map_err(|error| SkarnError::Net(format!("{label} download failed: {error}")))?;
    if !response.status().is_success() {
        return Err(SkarnError::Net(format!(
            "{label} endpoint answered {}",
            response.status()
        )));
    }
    let mut out = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk =
            chunk.map_err(|error| SkarnError::Net(format!("{label} download aborted: {error}")))?;
        if out.len().saturating_add(chunk.len()) > MAX_METADATA_BYTES {
            return Err(SkarnError::Net(format!(
                "{label} exceeded maximum allowed size ({MAX_METADATA_BYTES} bytes)"
            )));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// Fetch and parse the release's `.sha256` sidecar asset.
pub async fn fetch_checksum(url: &str) -> Result<String, SkarnError> {
    let bytes = fetch_bytes_asset(url, "checksum").await?;
    let body = String::from_utf8(bytes)
        .map_err(|error| SkarnError::Net(format!("unreadable checksum: {error}")))?;
    parse_checksum(&body)
        .ok_or_else(|| SkarnError::Net("checksum file is not one SHA256 digest".into()))
}

/// Download `asset` into `dest_dir`, hashing while it streams, and return the
/// final path. `progress` receives `(bytes_written, total_bytes)`; a total of
/// `0` means the server did not report a length.
///
/// The file is written as `<name>.part` and only renamed after the size (when
/// known) and the verified SHA-256 both match, so a failed or tampered download
/// can never be launched as an installer.
pub async fn download_installer(
    asset: &ReleaseAsset,
    expected_sha256: &str,
    dest_dir: &Path,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf, SkarnError> {
    if !UPDATES_ENABLED {
        return Err(updates_disabled_error());
    }
    download_installer_raw(asset, expected_sha256, dest_dir, progress).await
}

/// Internal download helper reused by loopback test seams.
pub async fn download_installer_raw(
    asset: &ReleaseAsset,
    expected_sha256: &str,
    dest_dir: &Path,
    progress: &(dyn Fn(u64, u64) + Send + Sync),
) -> Result<PathBuf, SkarnError> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_PART: AtomicU64 = AtomicU64::new(0);

    // `asset.name` comes from the release payload: keep only the leaf.
    let file_name = Path::new(&asset.name)
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| SkarnError::Net(format!("unusable asset name: {}", asset.name)))?;
    tokio::fs::create_dir_all(dest_dir).await?;
    let final_path = dest_dir.join(file_name);
    let seq = NEXT_PART.fetch_add(1, Ordering::Relaxed);
    let part_path = dest_dir.join(format!("{file_name}.{}-{seq}.part", std::process::id()));

    let response = update_client()?
        .get(&asset.download_url)
        .send()
        .await
        .map_err(|error| SkarnError::Net(error.to_string()))?;
    if !response.status().is_success() {
        return Err(SkarnError::Net(format!(
            "installer download answered {}",
            response.status()
        )));
    }
    let total = if asset.size > 0 {
        asset.size
    } else {
        response.content_length().unwrap_or(0)
    };

    let mut file = tokio::fs::File::create(&part_path).await?;
    let mut hasher = Sha256::new();
    let mut written: u64 = 0;
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = match chunk {
            Ok(bytes) => bytes,
            Err(error) => {
                drop(file);
                let _ = tokio::fs::remove_file(&part_path).await;
                return Err(SkarnError::Net(format!("download aborted: {error}")));
            }
        };
        let next_written = written.saturating_add(chunk.len() as u64);
        if total > 0 && next_written > total {
            drop(file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(SkarnError::Net(format!(
                "installer exceeded declared size ({next_written} > {total} bytes)"
            )));
        }
        if let Err(error) = file.write_all(&chunk).await {
            drop(file);
            let _ = tokio::fs::remove_file(&part_path).await;
            return Err(error.into());
        }
        hasher.update(&chunk);
        written = next_written;
        progress(written, total);
    }
    if let Err(error) = file.flush().await {
        drop(file);
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(error.into());
    }
    drop(file);

    let digest = hasher.finalize();
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    let size_ok = total == 0 || written == total;
    let verified = size_ok && hex.eq_ignore_ascii_case(expected_sha256);
    if !verified {
        let _ = tokio::fs::remove_file(&part_path).await;
        return Err(SkarnError::Net(format!(
            "installer failed verification ({written} of {total} bytes, sha256 {hex})"
        )));
    }

    tokio::fs::rename(&part_path, &final_path).await?;
    Ok(final_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Throwaway test-only Ed25519 public key (private key never entered the repo).
    const TEST_MINISIGN_PUBKEY: &str = "RWSaa+s23oDkOUE8MKaUJW0wLP6kaHjY2VesChVslpPCEqA44BKgMvYi";
    const TEST_PAYLOAD: &[u8] = b"skarn-signed-artifact-payload";
    const TEST_PAYLOAD_SHA256: &str =
        "5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487";
    const TEST_SHA256SUMS: &str = "\
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  Skarn-Setup-0.2.1.exe
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn-0.2.1-x86_64-linux.tar.gz
5d418fc3822e1638a63f09ff067e2fe57a042ee4f5d7f9749d4dfc6dcb29e487  skarn_0.2.1_amd64.deb
";
    const TEST_SIG_VALID_V021: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOSfdtm03kynJ5QQmBa461fvxa7ie5v1lugAVDDXnrAXs0Gl0zu72DS55wuM9K0o5ZTJ2J/dkUSiqqUmxJszuVA0=
trusted comment: tag:v0.2.1 repo:codeREDxbt/Skarn
xmKEieQzDVCj3l+i16gKxi8xNYu4njzhR9uCTOZEws65YfeIA0S7xkxcZBcETRVel89V+ojPAl6wiIthpHrhDQ==";
    const TEST_SIG_WRONG_TAG: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkOeVmjPVB+6rOo9PkXvNg3BCu8bUt6cThWuP5gPe0Rm+xZxoIyL6R1IU9FBl6DxJpHTpusql0isIKuhZyNHdMpgA=
trusted comment: tag:v0.2.0 repo:codeREDxbt/Skarn
6o3rHbOZTfcEOs7bZZ0Sq81ZQhXnd+DfTspCNjtDCzW2U+/NYoqGJpaLivMxSYt7NdXSvmcST2F2Q009fbwxAg==";
    const TEST_SIG_WRONG_REPO: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkObr2G3MSNjriuU46tl+/kodpPxHIJFNR6F0lGASvLx3AtTACqqW1hmt0WBqC9mqyb95yIQvd5Sst32KuocoZywI=
trusted comment: tag:v0.2.1 repo:attacker/Skarn
0dMQSTUaCHasnMyIHuaUhFWvqjjUykLnSJlEEJyUkXtjv8xitiyq/RDmlvZCuVb5kv0EruHBvRigv8fbe+hrCA==";
    const TEST_SIG_PREFIX_TAG: &str = "\
untrusted comment: signature from minisign secret key
RUSaa+s23oDkORAW9lK5YTbYj3ggoqzMGgBOX6Aj53WKLv/xgxFbqpxdEc8jONR7ZTdXvabL2Sw1UbdbgSZLI70xbC7eaA0tZwg=
trusted comment: tag:v0.2.10 repo:codeREDxbt/Skarn
YWTF+10QXO+sDGblwStLRxsxqv6SEWZinBGYBi3hTJXNvpbzkvOsw4nTSTQqDpTvt3uMoj5fFWzax3gZNxxzDg==";
    const TEST_SIG_WRONG_KEY: &str = "\
untrusted comment: signature from minisign secret key
RUQ9kOulvoTsSev9OU7L8M2tFo7/LbsT2k3qUKN9GK6GYI1KUad8eaX3MaqJ28LXpq3cSmFdqM7ziFshPSeJH77YiS/k+3mfhAg=
trusted comment: tag:v0.2.1 repo:codeREDxbt/Skarn
/dGqRP6UGxLOrBm1oO4miMmVwUp/0Q1G5THDg1FJGRn9W9LKFOdDX85Jt09dx12pkkgSXkL0a80TIBHrAucFDQ==";
    const TEST_SIG_LEGACY: &str = "\
untrusted comment: signature from minisign secret key
RWSaa+s23oDkOaK6EtebW/loCR4lR6XJ9MSEgVSmsmYLKtWYjI1m5GaMU5LDWzw7bjUg2HlI5kt4Rv3g/e1o/fg1MfT9iKNQPw8=
trusted comment: tag:v0.2.1 repo:codeREDxbt/Skarn
0Rl5y6Os2kVpnzkSDYFfe37OBRS9L/SXbXCpgzmV/wevY/7Ygk8ZzBD5fygokIzHoWsD9HnHH3wUF+urSVktAw==";

    #[test]
    fn updates_enabled_and_pinned_pubkey_is_valid_ed25519() {
        const {
            assert!(UPDATES_ENABLED);
        }
        PublicKey::from_base64(SKARN_RELEASE_MINISIGN_PUBKEY)
            .expect("pinned Skarn release Minisign pubkey must decode");
    }

    #[test]
    fn minisign_verification_accepts_valid_and_rejects_every_tamper_class() {
        // Valid pre-hashed Ed25519 signature with matching tag + repo.
        let comment = verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_VALID_V021,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .expect("valid signed SHA256SUMS must verify");
        assert!(comment.contains("tag:v0.2.1"));
        assert!(comment.contains("repo:codeREDxbt/Skarn"));

        // Tampered manifest bytes.
        let tampered_sums = TEST_SHA256SUMS.replace('5', "6");
        assert!(verify_sha256sums_signature(
            tampered_sums.as_bytes(),
            TEST_SIG_VALID_V021,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Tampered trusted comment.
        let tampered_sig = TEST_SIG_VALID_V021.replace("tag:v0.2.1", "tag:v0.2.2");
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            &tampered_sig,
            TEST_MINISIGN_PUBKEY,
            "v0.2.2",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Wrong tag (rollback / replay of v0.2.0).
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_WRONG_TAG,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Prefix-spoof tag (v0.2.10 must never match v0.2.1).
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_PREFIX_TAG,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Repo comparison is ASCII case-insensitive against CARGO_PKG_REPOSITORY.
        let lower_repo_comment = verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_VALID_V021,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "coderedxbt/skarn",
        )
        .expect("lowercase repo slug must match mixed-case trusted comment");
        assert!(lower_repo_comment.contains("repo:codeREDxbt/Skarn"));

        // Wrong repository.
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_WRONG_REPO,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Wrong signing key.
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_WRONG_KEY,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Pinned production key must reject throwaway test signature.
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_VALID_V021,
            SKARN_RELEASE_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Legacy non-prehashed Ed25519 signature must be rejected.
        assert!(verify_sha256sums_signature(
            TEST_SHA256SUMS.as_bytes(),
            TEST_SIG_LEGACY,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());

        // Empty / malformed / HTML inputs fail closed.
        for bad in ["", "   ", "<html>404</html>", "not a signature"] {
            assert!(verify_sha256sums_signature(
                TEST_SHA256SUMS.as_bytes(),
                bad,
                TEST_MINISIGN_PUBKEY,
                "v0.2.1",
                "codeREDxbt/Skarn",
            )
            .is_err());
        }
        assert!(verify_sha256sums_signature(
            b"",
            TEST_SIG_VALID_V021,
            TEST_MINISIGN_PUBKEY,
            "v0.2.1",
            "codeREDxbt/Skarn",
        )
        .is_err());
    }

    #[test]
    fn parse_sha256sums_entry_matches_exact_leaf_and_rejects_ambiguity() {
        assert_eq!(
            parse_sha256sums_entry(TEST_SHA256SUMS, "Skarn-Setup-0.2.1.exe").as_deref(),
            Some(TEST_PAYLOAD_SHA256)
        );
        assert_eq!(
            parse_sha256sums_entry(TEST_SHA256SUMS, "skarn-0.2.1-x86_64-linux.tar.gz").as_deref(),
            Some(TEST_PAYLOAD_SHA256)
        );
        assert_eq!(
            parse_sha256sums_entry(TEST_SHA256SUMS, "skarn_0.2.1_amd64.deb").as_deref(),
            Some(TEST_PAYLOAD_SHA256)
        );

        // Binary '*' prefix supported.
        let binary_manifest = format!(
            "{} *Skarn-Setup-0.2.1.exe\r\n",
            TEST_PAYLOAD_SHA256.to_ascii_uppercase()
        );
        assert_eq!(
            parse_sha256sums_entry(&binary_manifest, "Skarn-Setup-0.2.1.exe").as_deref(),
            Some(TEST_PAYLOAD_SHA256)
        );

        // Prefix/missing/path-traversal rejected.
        assert_eq!(parse_sha256sums_entry(TEST_SHA256SUMS, "Skarn-Setup"), None);
        assert_eq!(
            parse_sha256sums_entry(TEST_SHA256SUMS, "../Skarn-Setup-0.2.1.exe"),
            None
        );
        assert_eq!(
            parse_sha256sums_entry(TEST_SHA256SUMS, "dir/Skarn-Setup-0.2.1.exe"),
            None
        );

        // Duplicate conflicting entries rejected.
        let other = "a".repeat(64);
        let conflicting = format!(
            "{TEST_PAYLOAD_SHA256}  Skarn-Setup-0.2.1.exe\n{other}  Skarn-Setup-0.2.1.exe\n"
        );
        assert_eq!(
            parse_sha256sums_entry(&conflicting, "Skarn-Setup-0.2.1.exe"),
            None
        );

        // Corrupted line rejects entire manifest.
        let corrupt = format!("not-a-hash  Skarn-Setup-0.2.1.exe\n{TEST_SHA256SUMS}");
        assert_eq!(
            parse_sha256sums_entry(&corrupt, "Skarn-Setup-0.2.1.exe"),
            None
        );
    }

    #[test]
    fn the_release_url_derives_from_the_manifest_repository() {
        assert!(REPOSITORY_URL.starts_with("https://github.com/"));
        let slug = release_slug();
        assert_eq!(slug.matches('/').count(), 1, "slug is owner/repo");
        assert!(!slug.contains("://"));
        assert_eq!(
            latest_release_url(),
            format!("https://api.github.com/repos/{slug}/releases/latest")
        );
    }

    #[test]
    fn triples_parse_with_and_without_the_v_prefix() {
        assert_eq!(version_triple("v0.6.0"), Some((0, 6, 0)));
        assert_eq!(version_triple("0.6.0"), Some((0, 6, 0)));
        assert_eq!(version_triple("1.2.34"), Some((1, 2, 34)));
    }

    #[test]
    fn non_triples_never_parse() {
        assert_eq!(version_triple("v0.6"), None);
        assert_eq!(version_triple("v0.6.0-rc1"), None);
        assert_eq!(version_triple("latest"), None);
        assert_eq!(version_triple("v0.6.0.1"), None);
        assert_eq!(version_triple(""), None);
    }

    #[tokio::test]
    async fn a_newer_release_reports_newer() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "tag_name": "v9.9.9",
                    "html_url": "https://github.com/codeREDxbt/Skarn/releases/tag/v9.9.9"
                })),
            )
            .mount(&server)
            .await;
        let info = check_latest_release_at(&server.uri(), "0.1.0")
            .await
            .expect("ok");
        assert!(info.newer);
        assert_eq!(info.tag, "v9.9.9");
        assert!(info.html_url.ends_with("/v9.9.9"));
    }

    #[tokio::test]
    async fn same_or_older_releases_are_not_newer() {
        for tag in ["v0.2.0", "v0.1.9", "0.2.0"] {
            let server = wiremock::MockServer::start().await;
            wiremock::Mock::given(wiremock::matchers::method("GET"))
                .respond_with(
                    wiremock::ResponseTemplate::new(200).set_body_json(
                        serde_json::json!({ "tag_name": tag, "html_url": "https://x" }),
                    ),
                )
                .mount(&server)
                .await;
            let info = check_latest_release_at(&server.uri(), "0.2.0")
                .await
                .expect("ok");
            assert!(!info.newer, "{tag} must not read newer than 0.2.0");
        }
    }

    #[tokio::test]
    async fn a_malformed_tag_is_not_newer_and_still_surfaces() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(
                serde_json::json!({ "tag_name": "nightly", "html_url": "https://x" }),
            ))
            .mount(&server)
            .await;
        let info = check_latest_release_at(&server.uri(), "0.2.0")
            .await
            .expect("ok");
        assert!(!info.newer);
        assert_eq!(info.tag, "nightly");
    }

    #[tokio::test]
    async fn http_errors_are_net_errors() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let error = check_latest_release_at(&server.uri(), "0.2.0")
            .await
            .expect_err("404 is an error");
        assert!(matches!(error, SkarnError::Net(_)));
        assert!(error.to_string().contains("404"));
    }

    #[tokio::test]
    async fn a_release_exposes_all_platform_assets_and_signed_manifest() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "tag_name": "v0.2.1",
                    "html_url": "https://github.com/codeREDxbt/Skarn/releases/tag/v0.2.1",
                    "assets": [
                        {
                            "name": "Skarn-Setup-0.2.1.exe",
                            "browser_download_url": "https://example.invalid/setup.exe",
                            "size": 1234
                        },
                        {
                            "name": "Skarn-Setup-0.2.1.exe.sha256",
                            "browser_download_url": "https://example.invalid/setup.exe.sha256",
                            "size": 90
                        },
                        {
                            "name": "SHA256SUMS.txt",
                            "browser_download_url": "https://example.invalid/SHA256SUMS.txt",
                            "size": 280
                        },
                        {
                            "name": "SHA256SUMS.txt.minisig",
                            "browser_download_url": "https://example.invalid/SHA256SUMS.txt.minisig",
                            "size": 310
                        },
                        {
                            "name": "skarn-0.2.1-x86_64-linux.tar.gz",
                            "browser_download_url": "https://example.invalid/skarn.tar.gz",
                            "size": 2222
                        },
                        {
                            "name": "skarn_0.2.1_amd64.deb",
                            "browser_download_url": "https://example.invalid/skarn.deb",
                            "size": 3333
                        }
                    ]
                })),
            )
            .mount(&server)
            .await;
        let info = check_latest_release_at(&server.uri(), "0.2.0")
            .await
            .expect("ok");
        assert!(info.newer);
        assert_eq!(info.installer.unwrap().name, "Skarn-Setup-0.2.1.exe");
        assert_eq!(info.checksum.unwrap().name, "Skarn-Setup-0.2.1.exe.sha256");
        assert_eq!(info.checksums_manifest.unwrap().name, "SHA256SUMS.txt");
        assert_eq!(
            info.checksums_signature.unwrap().name,
            "SHA256SUMS.txt.minisig"
        );
        assert_eq!(
            info.linux_tarball.unwrap().name,
            "skarn-0.2.1-x86_64-linux.tar.gz"
        );
        assert_eq!(info.linux_deb.unwrap().name, "skarn_0.2.1_amd64.deb");
    }

    #[tokio::test]
    async fn unrecognized_or_legacy_installer_assets_are_ignored() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "tag_name": "v1.0.0",
                "html_url": "https://github.com/x/y/releases/tag/v1.0.0",
                "assets": [
                    { "name": "selora-installer-v1.exe", "browser_download_url": "https://example.invalid/old1.exe", "size": 1234 }, // skarn-v1-migration-compat
                    { "name": "selora-installer-v1.exe.sha256", "browser_download_url": "https://example.invalid/old1.sha256", "size": 90 }, // skarn-v1-migration-compat
                    { "name": "Selora-IDE-Setup-1.0.0.exe", "browser_download_url": "https://example.invalid/old2.exe", "size": 1234 }, // skarn-v1-migration-compat
                    { "name": "Selora-IDE-Setup-1.0.0.exe.sha256", "browser_download_url": "https://example.invalid/old2.sha256", "size": 90 }, // skarn-v1-migration-compat
                    { "name": "skarn-installer-v1.exe", "browser_download_url": "https://example.invalid/old3.exe", "size": 1234 },
                    { "name": "skarn-installer-v1.exe.sha256", "browser_download_url": "https://example.invalid/old3.sha256", "size": 90 }
                ]
            })))
            .mount(&server)
            .await;
        let info = check_latest_release_at(&server.uri(), "0.2.0")
            .await
            .expect("ok");
        assert!(info.installer.is_none());
        assert!(info.checksum.is_none());
        assert!(info.linux_tarball.is_none());
        assert!(info.linux_deb.is_none());
    }

    #[test]
    fn a_checksum_file_is_one_hex_digest() {
        let digest = "a".repeat(64);
        assert_eq!(
            parse_checksum(&format!("{digest}  Skarn-Setup-1.0.0.exe\n")),
            Some(digest.clone())
        );
        assert_eq!(parse_checksum(&digest.to_ascii_uppercase()), Some(digest));
        assert_eq!(parse_checksum("<html>not found</html>"), None);
        assert_eq!(parse_checksum(""), None);
    }

    #[tokio::test]
    async fn download_installer_verifies_digest_and_deletes_tampered_part_file() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/ok"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(TEST_PAYLOAD))
            .mount(&server)
            .await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/bad"))
            .respond_with(wiremock::ResponseTemplate::new(200).set_body_bytes(b"tampered!"))
            .mount(&server)
            .await;

        let dir =
            std::env::temp_dir().join(format!("skarn-ai-updater-test-{}", uuid::Uuid::new_v4()));
        let ok_asset = ReleaseAsset {
            name: "Skarn-Setup-0.2.1.exe".into(),
            download_url: format!("{}/ok", server.uri()),
            size: TEST_PAYLOAD.len() as u64,
        };
        let path = download_installer_raw(&ok_asset, TEST_PAYLOAD_SHA256, &dir, &|_, _| {})
            .await
            .expect("valid download succeeds");
        assert!(path.exists());
        assert!(!dir.join("Skarn-Setup-0.2.1.exe.part").exists());

        let bad_asset = ReleaseAsset {
            name: "Skarn-Setup-0.2.1.exe".into(),
            download_url: format!("{}/bad", server.uri()),
            size: 9,
        };
        assert!(
            download_installer_raw(&bad_asset, TEST_PAYLOAD_SHA256, &dir, &|_, _| {})
                .await
                .is_err()
        );
        // Existing verified installer survives a failed subsequent download.
        assert_eq!(std::fs::read(&path).expect("read existing"), TEST_PAYLOAD);
        let leftover_parts: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().ends_with(".part"))
            .collect();
        assert!(leftover_parts.is_empty());

        let fresh_dir =
            std::env::temp_dir().join(format!("skarn-ai-updater-bad-{}", uuid::Uuid::new_v4()));
        assert!(
            download_installer_raw(&bad_asset, TEST_PAYLOAD_SHA256, &fresh_dir, &|_, _| {})
                .await
                .is_err()
        );
        assert!(!fresh_dir.join("Skarn-Setup-0.2.1.exe").exists());
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&fresh_dir);
    }

    #[tokio::test]
    async fn old_repo_9_9_9_release_produces_no_update_offer() {
        const LEGACY_REPO_SLUG: &str = "ToxicAngelX/Selora-IDE"; // skarn-allow-legacy-fixture
        assert_eq!(release_slug(), "codeREDxbt/Skarn");
        assert!(!latest_release_url().contains(LEGACY_REPO_SLUG));

        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/repos/{LEGACY_REPO_SLUG}/releases/latest"
            )))
            .respond_with(
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "tag_name": "v9.9.9",
                    "html_url": format!("https://github.com/{LEGACY_REPO_SLUG}/releases/tag/v9.9.9")
                })),
            )
            .expect(0)
            .mount(&server)
            .await;

        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path(format!(
                "/repos/{}/releases/latest",
                release_slug()
            )))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;

        let derived_url = format!("{}/repos/{}/releases/latest", server.uri(), release_slug());
        let derived = check_latest_release_at(&derived_url, "0.2.0").await;
        assert!(derived.is_err(), "unreleased target repo yields no update");

        server.verify().await;
    }
}
