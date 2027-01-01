use std::path::{Path, PathBuf};

use skarn_fs::{fuzzy::fuzzy_find, tree::build_tree};
use skarn_protocol::{
    validate_workspace_relative_path, MentionCandidateDto, MentionEntryKindDto,
    MentionSearchResultDto, RuleSourceDto, SkillSourceDto,
};

use super::{DEFAULT_MENTION_LIMIT, MAX_MENTION_LIMIT};

fn collect_tree_entries(
    node: &skarn_fs::tree::FileTreeNode,
    root: &Path,
    out: &mut Vec<(PathBuf, MentionEntryKindDto)>,
    is_root: bool,
) {
    if !is_root {
        let rel = node
            .path
            .strip_prefix(root)
            .unwrap_or(&node.path)
            .to_string_lossy()
            .replace('\\', "/");
        if !rel.is_empty() && validate_workspace_relative_path(&rel).is_ok() {
            let kind = if node.is_dir {
                MentionEntryKindDto::Folder
            } else {
                MentionEntryKindDto::File
            };
            out.push((PathBuf::from(rel), kind));
        }
    }
    for child in &node.children {
        collect_tree_entries(child, root, out, false);
    }
}

pub(crate) fn search_mentions(
    workspace_root: Option<&Path>,
    query: &str,
    limit: Option<u32>,
    skills: &[SkillSourceDto],
    rules: &[RuleSourceDto],
) -> MentionSearchResultDto {
    let capped_limit = limit
        .map(|n| n as usize)
        .unwrap_or(DEFAULT_MENTION_LIMIT)
        .clamp(1, MAX_MENTION_LIMIT);
    let trimmed_query = query.trim();
    let q_lower = trimmed_query.to_ascii_lowercase();

    let mut items = Vec::new();

    // Matching skills
    for skill in skills {
        let matches = q_lower.is_empty()
            || skill.name.to_ascii_lowercase().contains(&q_lower)
            || skill.path.to_ascii_lowercase().contains(&q_lower)
            || skill
                .description
                .as_deref()
                .is_some_and(|d| d.to_ascii_lowercase().contains(&q_lower));
        if matches {
            items.push(MentionCandidateDto {
                kind: MentionEntryKindDto::Skill,
                label: skill.name.clone(),
                path: skill.path.clone(),
                description: skill.description.clone(),
                active: Some(true),
            });
        }
    }

    // Matching rules
    for rule in rules {
        let matches = q_lower.is_empty() || rule.path.to_ascii_lowercase().contains(&q_lower);
        if matches {
            let label = Path::new(&rule.path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or(&rule.path)
                .to_owned();
            items.push(MentionCandidateDto {
                kind: MentionEntryKindDto::Rule,
                label,
                path: rule.path.clone(),
                description: Some(format!("{:?} rule", rule.scope).to_ascii_lowercase()),
                active: Some(rule.active),
            });
        }
    }

    let has_workspace = workspace_root.is_some();
    if let Some(root) = workspace_root {
        let tree = build_tree(root);
        let mut raw_entries = Vec::new();
        collect_tree_entries(&tree, root, &mut raw_entries, true);

        if trimmed_query.is_empty() {
            raw_entries.sort_by(|a, b| {
                let depth_a = a.0.components().count();
                let depth_b = b.0.components().count();
                depth_a.cmp(&depth_b).then_with(|| a.0.cmp(&b.0))
            });
            for (path, kind) in raw_entries.into_iter().take(capped_limit) {
                let path_str = path.to_string_lossy().replace('\\', "/");
                let label = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&path_str)
                    .to_owned();
                items.push(MentionCandidateDto {
                    kind,
                    label,
                    path: path_str,
                    description: None,
                    active: None,
                });
            }
        } else {
            let tagged: Vec<(PathBuf, String)> = raw_entries
                .into_iter()
                .map(|(path, kind)| {
                    let tag = match kind {
                        MentionEntryKindDto::Folder => "folder".to_owned(),
                        _ => "file".to_owned(),
                    };
                    (path, tag)
                })
                .collect();
            for matched in fuzzy_find(trimmed_query, &tagged)
                .into_iter()
                .take(capped_limit)
            {
                let path_str = matched.path.to_string_lossy().replace('\\', "/");
                let label = matched
                    .path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(&path_str)
                    .to_owned();
                let kind = if matched.tag == "folder" {
                    MentionEntryKindDto::Folder
                } else {
                    MentionEntryKindDto::File
                };
                items.push(MentionCandidateDto {
                    kind,
                    label,
                    path: path_str,
                    description: None,
                    active: None,
                });
            }
        }
    }

    MentionSearchResultDto {
        has_workspace,
        items,
        skills: skills.to_vec(),
        rules: rules.to_vec(),
    }
}
