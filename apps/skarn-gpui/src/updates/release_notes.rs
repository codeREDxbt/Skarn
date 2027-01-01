//! Release-note formatting, changelog extraction, semver filtering, and updater UI state.

use std::path::PathBuf;

use skarn_ai::updates::{ReleaseAsset, ReleaseInfo};

use super::platform::{current_linux_install_kind, select_artifact_for_platform};
use super::{
    CURRENT_VERSION, EMBEDDED_CHANGELOG, MAX_RELEASE_NOTES_CHARS, MAX_RELEASE_NOTES_LINES,
    REPOSITORY_URL,
};

fn strip_inline_markdown_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(open) = rest.find('[') {
        out.push_str(&rest[..open]);
        let after_open = &rest[open + 1..];
        let Some(close) = after_open.find(']') else {
            out.push('[');
            rest = after_open;
            continue;
        };
        let label = &after_open[..close];
        let after_close = &after_open[close + 1..];
        if let Some(after_paren) = after_close.strip_prefix('(') {
            if let Some(end_paren) = after_paren.find(')') {
                out.push_str(label);
                rest = &after_paren[end_paren + 1..];
                continue;
            }
        }
        out.push('[');
        out.push_str(label);
        out.push(']');
        rest = after_close;
    }
    out.push_str(rest);
    out
}

/// Normalize GitHub release notes or changelog markdown into compact, bounded
/// plaintext lines suitable for Settings -> Updates. Returns `None` when empty.
pub fn format_release_notes(raw: Option<&str>) -> Option<String> {
    let text = raw?;
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut lines: Vec<String> = Vec::new();
    let mut prev_blank = true;
    let mut total_chars = 0usize;
    let mut truncated = false;

    for raw_line in normalized.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            if !prev_blank && !lines.is_empty() {
                lines.push(String::new());
                prev_blank = true;
            }
            continue;
        }
        prev_blank = false;

        let cleaned = if let Some(rest) = trimmed.strip_prefix('#') {
            rest.trim_start_matches('#').trim().to_string()
        } else if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            format!("• {}", rest.trim())
        } else {
            trimmed.to_string()
        };

        let plain = strip_inline_markdown_links(&cleaned)
            .replace("**", "")
            .replace('`', "");
        let plain = plain.trim().to_string();
        if plain.is_empty() {
            continue;
        }
        if lines.len() >= MAX_RELEASE_NOTES_LINES
            || total_chars + plain.len() + 1 > MAX_RELEASE_NOTES_CHARS
        {
            truncated = true;
            break;
        }
        total_chars += plain.len() + 1;
        lines.push(plain);
    }

    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return None;
    }
    let mut result = lines.join("\n");
    if truncated {
        result.push_str("\n…");
    }
    Some(result)
}

/// Extract the `## [<version>]` section from Keep-a-Changelog formatted markdown.
pub fn extract_changelog_section(changelog_md: &str, version: &str) -> Option<String> {
    let ver = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let prefix_exact = format!("## [{ver}]");
    let mut collecting = false;
    let mut collected = Vec::new();
    for line in changelog_md.lines() {
        let trimmed = line.trim();
        if !collecting {
            if trimmed == prefix_exact
                || trimmed.starts_with(&format!("{prefix_exact} "))
                || trimmed.starts_with(&format!("{prefix_exact}-"))
            {
                collecting = true;
            }
            continue;
        }
        if trimmed.starts_with("## [") {
            break;
        }
        collected.push(line);
    }
    if !collecting {
        return None;
    }
    format_release_notes(Some(&collected.join("\n")))
}

/// Formatted highlights for the running version embedded at compile time.
pub fn current_version_highlights() -> String {
    extract_changelog_section(EMBEDDED_CHANGELOG, CURRENT_VERSION)
        .unwrap_or_else(|| "See GitHub Releases for the full changelog.".to_string())
}

/// Result of checking the release feed against [`CURRENT_VERSION`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateCheckResult {
    pub current_version: String,
    pub latest_tag: String,
    pub newer: bool,
    pub release_url: String,
    /// True only when the OS artifact, `SHA256SUMS.txt`, and `SHA256SUMS.txt.minisig` are all present.
    pub installer_available: bool,
    /// The platform-matched artifact (`Skarn-Setup-<ver>.exe`, `.tar.gz`, or `.deb`).
    pub installer: Option<ReleaseAsset>,
    /// Optional legacy `.exe.sha256` sidecar (informational only; never trusted alone).
    pub checksum: Option<ReleaseAsset>,
    /// Unified `SHA256SUMS.txt` manifest (mandatory for verification).
    pub checksums_manifest: Option<ReleaseAsset>,
    /// Detached Ed25519 Minisign signature `SHA256SUMS.txt.minisig` (mandatory).
    pub checksums_signature: Option<ReleaseAsset>,
    /// Bounded plaintext/bullet summary from GitHub release `body`, when present.
    pub release_notes: Option<String>,
}

/// UI state machine surfaced in Settings -> Updates.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum UpdateStatus {
    #[default]
    Idle,
    Checking,
    UpToDate {
        checked_version: String,
    },
    UpdateAvailable(UpdateCheckResult),
    Downloading {
        downloaded: u64,
        total: u64,
    },
    Installing,
    RestartRequired {
        tag: String,
    },
    ManualInstall {
        path: PathBuf,
        command: String,
        release_url: String,
    },
    BlockedLocalOnly,
    Disabled(String),
    Failed(String),
    FailedWithReleaseUrl {
        message: String,
        release_url: String,
    },
}

/// Parse a numeric semver triple (`v0.1.0` or `0.1.0`). Rejects pre-release/legacy suffixes.
pub fn parse_semver_triple(tag: &str) -> Option<(u64, u64, u64)> {
    let trimmed = tag.trim();
    let core = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// Normalize a repository URL for prefix comparison.
fn normalize_url_prefix(url: &str) -> String {
    url.trim()
        .trim_end_matches('/')
        .strip_suffix(".git")
        .unwrap_or(url.trim().trim_end_matches('/'))
        .to_ascii_lowercase()
}

fn is_canonical_asset_name_for_tag(tag_lower: &str, name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    let expected_ver = tag_lower.strip_prefix('v').unwrap_or(tag_lower);
    lower == format!("skarn-setup-{expected_ver}.exe")
        || lower == format!("skarn-{expected_ver}-x86_64-linux.tar.gz")
        || lower == format!("skarn_{expected_ver}_amd64.deb")
}

/// Returns `true` when a release is a legacy archived Tauri release or comes from
/// an untrusted / mismatched repository.
pub fn is_legacy_tauri_release(tag: &str, html_url: &str, installer_name: Option<&str>) -> bool {
    let repo_prefix = normalize_url_prefix(REPOSITORY_URL);
    let html_norm = html_url.trim().to_ascii_lowercase();
    if !html_norm.starts_with(&format!("{repo_prefix}/")) && html_norm != repo_prefix {
        return true;
    }

    let tag_lower = tag.trim().to_ascii_lowercase();
    if tag_lower.starts_with("tauri-")
        || tag_lower.starts_with("legacy-")
        || tag_lower.ends_with("-tauri")
        || tag_lower.ends_with("-legacy")
        || tag_lower.contains("tauri")
    {
        return true;
    }

    if let Some(name) = installer_name {
        if !is_canonical_asset_name_for_tag(&tag_lower, name) {
            return true;
        }
    }

    false
}

/// Evaluate whether `latest` is a strictly newer, non-legacy release.
pub fn is_newer_gpui_release(
    current: &str,
    tag: &str,
    html_url: &str,
    installer_name: Option<&str>,
) -> bool {
    if is_legacy_tauri_release(tag, html_url, installer_name) {
        return false;
    }
    match (parse_semver_triple(tag), parse_semver_triple(current)) {
        (Some(latest), Some(curr)) => latest > curr,
        _ => false,
    }
}

/// Convert a raw [`ReleaseInfo`] into a filtered [`UpdateCheckResult`].
pub fn evaluate_release_info(current: &str, info: ReleaseInfo) -> UpdateCheckResult {
    let linux_kind = current_linux_install_kind();
    let artifact = select_artifact_for_platform(&info, std::env::consts::OS, linux_kind);
    let artifact_name = artifact.as_ref().map(|a| a.name.as_str());
    let legacy = is_legacy_tauri_release(&info.tag, &info.html_url, artifact_name);
    let newer = !legacy && is_newer_gpui_release(current, &info.tag, &info.html_url, artifact_name);
    let installer = if legacy { None } else { artifact };
    let checksum = if legacy { None } else { info.checksum };
    let checksums_manifest = if legacy {
        None
    } else {
        info.checksums_manifest
    };
    let checksums_signature = if legacy {
        None
    } else {
        info.checksums_signature
    };
    let installer_available =
        installer.is_some() && checksums_manifest.is_some() && checksums_signature.is_some();

    UpdateCheckResult {
        current_version: current.to_string(),
        latest_tag: info.tag,
        newer,
        release_url: info.html_url,
        installer_available,
        installer,
        checksum,
        checksums_manifest,
        checksums_signature,
        release_notes: format_release_notes(info.body.as_deref()),
    }
}
