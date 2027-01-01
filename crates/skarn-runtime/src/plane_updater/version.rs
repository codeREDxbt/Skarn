use std::cmp::Ordering;

use serde_json::Value;
use skarn_protocol::PlaneId;

use crate::cli_process::sanitize_diagnostic_text;

#[derive(Clone, Debug, Eq, PartialEq)]
struct Semver {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: Option<String>,
}

impl Semver {
    fn display_normalized(&self) -> String {
        match self.prerelease.as_deref() {
            Some(pre) => format!("{}.{}.{}-{pre}", self.major, self.minor, self.patch),
            None => format!("{}.{}.{}", self.major, self.minor, self.patch),
        }
    }
}

impl Ord for Semver {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.major, self.minor, self.patch).cmp(&(other.major, other.minor, other.patch)) {
            Ordering::Equal => {
                compare_prerelease(self.prerelease.as_deref(), other.prerelease.as_deref())
            }
            ord => ord,
        }
    }
}

impl PartialOrd for Semver {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn compare_prerelease(a: Option<&str>, b: Option<&str>) -> Ordering {
    match (a, b) {
        (None, None) => Ordering::Equal,
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (Some(left), Some(right)) => {
            let mut li = left.split('.');
            let mut ri = right.split('.');
            loop {
                match (li.next(), ri.next()) {
                    (None, None) => return Ordering::Equal,
                    (None, Some(_)) => return Ordering::Less,
                    (Some(_), None) => return Ordering::Greater,
                    (Some(la), Some(rb)) => {
                        if la == rb {
                            continue;
                        }
                        let la_num = la
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            .then(|| la.parse::<u64>().ok())
                            .flatten();
                        let rb_num = rb
                            .bytes()
                            .all(|b| b.is_ascii_digit())
                            .then(|| rb.parse::<u64>().ok())
                            .flatten();
                        return match (la_num, rb_num) {
                            (Some(ln), Some(rn)) => ln.cmp(&rn),
                            // SemVer 2.0.0 §11.4.4.3: numeric identifiers have lower precedence than non-numeric.
                            (Some(_), None) => Ordering::Less,
                            (None, Some(_)) => Ordering::Greater,
                            (None, None) => la.cmp(rb),
                        };
                    }
                }
            }
        }
    }
}

fn parse_semver_token(raw_token: &str) -> Option<Semver> {
    let trimmed = raw_token
        .trim_matches(|c: char| matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | '"' | '\''));
    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);
    // Strip SemVer build metadata (`+...`) before validating core/prerelease.
    let without_build = without_v
        .split_once('+')
        .map_or(without_v, |(head, _)| head);
    let (core, prerelease) = match without_build.split_once('-') {
        Some((head, pre)) => {
            if pre.is_empty()
                || pre.split('.').any(|part| {
                    part.is_empty() || !part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return None;
            }
            (head, Some(pre.to_owned()))
        }
        None => (without_build, None),
    };
    let mut parts = core.split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next()?;
    // Reject 4-part strings like `1.2.3.4` or IP addresses like `127.0.0.1`.
    if parts.next().is_some() {
        return None;
    }
    if major_s.is_empty()
        || minor_s.is_empty()
        || patch_s.is_empty()
        || !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
        || !patch_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major_s.parse::<u64>().ok()?;
    let minor = minor_s.parse::<u64>().ok()?;
    let patch = patch_s.parse::<u64>().ok()?;
    Some(Semver {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn parse_semver(raw: &str) -> Option<Semver> {
    raw.split_whitespace().find_map(parse_semver_token)
}

/// Extract a `(major, minor, patch)` triple from CLI version output such as
/// `"2.1.358 (Claude Code)"`, `"codex-cli 0.172.0"`, `"v1.6.4"`, or `"0.74.0"`.
pub fn parse_semver_triple(raw: &str) -> Option<(u64, u64, u64)> {
    let parsed = parse_semver(raw)?;
    Some((parsed.major, parsed.minor, parsed.patch))
}

/// Extract a normalized semver display string (without leading `v`), preserving
/// any valid SemVer pre-release suffix.
pub fn extract_semver_string(raw: &str) -> Option<String> {
    parse_semver(raw).map(|s| s.display_normalized())
}

/// Return `true` strictly when both inputs contain valid semver versions and
/// `latest` has higher SemVer 2.0.0 precedence than `installed`.
pub fn is_newer_version(installed: &str, latest: &str) -> bool {
    match (parse_semver(installed), parse_semver(latest)) {
        (Some(cur), Some(lat)) => lat > cur,
        _ => false,
    }
}

/// Parse GitHub Releases API `releases/latest` JSON (`tag_name`).
pub fn parse_github_release_version(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let tag = val.get("tag_name")?.as_str()?.trim();
    extract_semver_string(tag)
}

/// Parse npm registry `latest` JSON (`version`).
pub fn parse_npm_registry_version(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let version = val.get("version")?.as_str()?.trim();
    extract_semver_string(version)
}

/// Parse a trimmed single-line plain-text semver payload (Claude `latest` endpoint).
/// Rejects multi-line HTML/error responses cleanly.
pub fn parse_plain_text_version(body: &str) -> Option<String> {
    let trimmed = body.trim();
    if trimmed.is_empty() || trimmed.lines().count() != 1 {
        return None;
    }
    extract_semver_string(trimmed)
}

pub(super) fn parse_metadata_response(plane_id: &PlaneId, body: &str) -> Option<String> {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => parse_github_release_version(body),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID | skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => {
            parse_npm_registry_version(body)
        }
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => parse_plain_text_version(body),
        _ => None,
    }
}

pub(super) fn sanitize_branding(text: &str) -> String {
    text.replace("Claude Code", "Claude Agent")
        .replace("claude code", "Claude Agent")
}

pub(super) fn concise_error_line(
    display_name: &str,
    exit_code: Option<i32>,
    output: &str,
) -> String {
    let clean = sanitize_branding(&sanitize_diagnostic_text(output));
    let first_line = clean
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let summary = if !first_line.is_empty() {
        let mut s = first_line.to_owned();
        if s.chars().count() > 140 {
            s = s.chars().take(139).collect();
            s.push('…');
        }
        s
    } else if let Some(code) = exit_code {
        format!("{display_name} update failed (exit {code}).")
    } else {
        format!("{display_name} update failed.")
    };
    summary
}

pub(super) fn looks_like_codex_self_update_unsupported(output: &str) -> bool {
    let lower = output.to_ascii_lowercase();
    [
        "not supported",
        "unsupported",
        "managed by",
        "homebrew",
        "brew upgrade",
        "npm install",
        "reinstall",
        "manual",
        "unknown command",
        "unrecognized subcommand",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
