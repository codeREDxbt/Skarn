use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use skarn_protocol::SkillSourceDto;

use super::fs_guard::{is_link, read_bounded_utf8_file, truncate_utf8};

const MAX_SKILL_HEADER_BYTES: usize = 8 * 1024;

fn strip_yaml_quotes(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        return trimmed[1..trimmed.len() - 1].trim().to_owned();
    }
    trimmed.to_owned()
}

/// Parse `name` and `description` from a `SKILL.md` file's YAML frontmatter,
/// falling back to the first Markdown heading / directory name cleanly.
pub(crate) fn parse_skill_frontmatter(
    content: &str,
    fallback_name: &str,
) -> (String, Option<String>) {
    let mut name: Option<String> = None;
    let mut description: Option<String> = None;

    let normalized = content.replace("\r\n", "\n");
    let lines: Vec<&str> = normalized.lines().collect();
    let mut body_start = 0usize;

    if lines.first().map(|l| l.trim()) == Some("---") {
        if let Some(end_rel) = lines[1..].iter().position(|l| l.trim() == "---") {
            let fm_lines = &lines[1..1 + end_rel];
            body_start = 2 + end_rel;
            let mut idx = 0usize;
            while idx < fm_lines.len() {
                let line = fm_lines[idx];
                let trimmed = line.trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    idx += 1;
                    continue;
                }
                if let Some((k, v)) = trimmed.split_once(':') {
                    let key = k.trim();
                    let val = v.trim();
                    if key == "name" && !val.is_empty() {
                        name = Some(strip_yaml_quotes(val));
                    } else if key == "description" {
                        if val == "|" || val == ">" || val == "|-" || val == ">-" {
                            let mut parts = Vec::new();
                            idx += 1;
                            while idx < fm_lines.len() {
                                let next_line = fm_lines[idx];
                                if !next_line.starts_with([' ', '\t'])
                                    && !next_line.trim().is_empty()
                                {
                                    break;
                                }
                                let piece = next_line.trim();
                                if !piece.is_empty() {
                                    parts.push(piece);
                                }
                                idx += 1;
                            }
                            if !parts.is_empty() {
                                description = Some(parts.join(" "));
                            }
                            continue;
                        } else if !val.is_empty() {
                            description = Some(strip_yaml_quotes(val));
                        }
                    }
                }
                idx += 1;
            }
        }
    }

    if name.as_deref().is_none_or(str::is_empty) {
        for line in &lines[body_start..] {
            let trimmed = line.trim();
            if let Some(heading) = trimmed.strip_prefix("# ") {
                let cleaned = heading.trim();
                if !cleaned.is_empty() {
                    name = Some(cleaned.to_owned());
                    break;
                }
            }
        }
    }

    let final_name = name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_name.to_owned());

    if description.as_deref().is_none_or(str::is_empty) {
        for line in &lines[body_start..] {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("```") {
                continue;
            }
            let (snippet, _) = truncate_utf8(trimmed, 160);
            description = Some(snippet);
            break;
        }
    }

    (final_name, description.filter(|s| !s.is_empty()))
}

fn scan_skills_dir(
    skills_dir: &Path,
    workspace_root: Option<&Path>,
    scope: &str,
    out: &mut Vec<SkillSourceDto>,
    seen: &mut BTreeSet<(String, String)>,
) {
    let Ok(entries) = fs::read_dir(skills_dir) else {
        return;
    };
    let canonical_ws = workspace_root.and_then(|root| fs::canonicalize(root).ok());
    let mut subdirs: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            fs::symlink_metadata(p)
                .map(|m| !is_link(&m) && m.is_dir())
                .unwrap_or(false)
        })
        .collect();
    subdirs.sort();

    for subdir in subdirs {
        let skill_file = subdir.join("SKILL.md");
        let Ok(meta) = fs::symlink_metadata(&skill_file) else {
            continue;
        };
        if is_link(&meta) || !meta.is_file() {
            continue;
        }
        let Ok(canonical_skill) = fs::canonicalize(&skill_file) else {
            continue;
        };
        let display_path = if let Some(ref ws_root) = canonical_ws {
            if !canonical_skill.starts_with(ws_root) {
                continue;
            }
            canonical_skill
                .strip_prefix(ws_root)
                .map(skarn_fs::fuzzy::display_path)
                .unwrap_or_else(|_| skarn_fs::fuzzy::display_path(&skill_file))
        } else {
            skarn_fs::fuzzy::display_path(&skill_file)
        };

        let fallback_name = subdir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("skill");
        let header = match read_bounded_utf8_file(&canonical_skill, MAX_SKILL_HEADER_BYTES) {
            Ok((text, _)) => text,
            Err(_) => continue,
        };
        let (name, description) = parse_skill_frontmatter(&header, fallback_name);
        let dedup_key = (scope.to_owned(), display_path.clone());
        if seen.insert(dedup_key) {
            out.push(SkillSourceDto {
                name,
                description,
                path: display_path,
                scope: scope.to_owned(),
            });
        }
    }
}

pub(crate) fn configured_global_skill_dirs(app_data_dir: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(raw) = std::env::var("SKARN_SKILLS_DIR") {
        for part in std::env::split_paths(&raw) {
            if !part.as_os_str().is_empty() {
                dirs.push(part);
            }
        }
    }
    if let Some(app_data) = app_data_dir {
        dirs.push(app_data.join("skills"));
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        dirs.push(home.join(".agents").join("skills"));
        dirs.push(home.join(".skarn").join("skills"));
    }
    dirs
}

pub(crate) fn discover_skills(
    workspace_root: Option<&Path>,
    app_data_dir: Option<&Path>,
) -> Vec<SkillSourceDto> {
    let globals = configured_global_skill_dirs(app_data_dir);
    discover_skills_with_global_dirs(workspace_root, &globals)
}

pub(crate) fn discover_skills_with_global_dirs(
    workspace_root: Option<&Path>,
    global_dirs: &[PathBuf],
) -> Vec<SkillSourceDto> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    if let Some(root) = workspace_root {
        for candidate in [
            root.join(".agents").join("skills"),
            root.join(".skarn").join("skills"),
        ] {
            scan_skills_dir(&candidate, Some(root), "workspace", &mut out, &mut seen);
        }
    }

    for dir in global_dirs {
        scan_skills_dir(dir, None, "global", &mut out, &mut seen);
    }

    out.sort_by(|a, b| {
        a.scope
            .cmp(&b.scope)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.path.cmp(&b.path))
    });
    out
}
