#[cfg(test)]
mod cases {
    use std::fs;

    use skarn_protocol::{ContextMentionDto, ContextMentionKindDto, MentionEntryKindDto};

    use super::super::skills::{discover_skills_with_global_dirs, parse_skill_frontmatter};
    use super::super::*;

    #[test]
    fn parse_skill_frontmatter_reads_yaml_and_falls_back_cleanly() {
        let raw = "---\nname: skarn-craft\ndescription: \"Enforce Studio v3 craft tokens.\"\n---\n# Ignored\n";
        let (name, desc) = parse_skill_frontmatter(raw, "fallback");
        assert_eq!(name, "skarn-craft");
        assert_eq!(desc.as_deref(), Some("Enforce Studio v3 craft tokens."));

        let no_fm = "# My Skill\n\nHelpful description line.\n";
        let (name2, desc2) = parse_skill_frontmatter(no_fm, "fallback");
        assert_eq!(name2, "My Skill");
        assert_eq!(desc2.as_deref(), Some("Helpful description line."));
    }

    #[test]
    fn discovery_respects_workspace_boundaries_and_empty_scratch_mode() {
        let scratch = search_mentions(None, "", None, &[], &[]);
        assert!(!scratch.has_workspace);
        assert!(scratch.items.is_empty());

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
        fs::write(root.join(".gitignore"), "ignored_dir/\n").unwrap();
        fs::create_dir_all(root.join("ignored_dir")).unwrap();
        fs::write(root.join("ignored_dir/secret.txt"), "skip me").unwrap();
        fs::create_dir_all(root.join(".agents/skills/demo-skill")).unwrap();
        fs::write(
            root.join(".agents/skills/demo-skill/SKILL.md"),
            "---\nname: demo-skill\ndescription: Demo skill description\n---\nBody\n",
        )
        .unwrap();

        let skills = discover_skills_with_global_dirs(Some(root), &[]);
        assert_eq!(skills.len(), 1);
        assert_eq!(skills[0].name, "demo-skill");
        assert_eq!(
            skills[0].description.as_deref(),
            Some("Demo skill description")
        );
        assert_eq!(skills[0].path, ".agents/skills/demo-skill/SKILL.md");

        let found = search_mentions(Some(root), "main", None, &skills, &[]);
        assert!(found.has_workspace);
        assert!(found
            .items
            .iter()
            .any(|i| i.kind == MentionEntryKindDto::File && i.path == "src/main.rs"));
        assert!(!found.items.iter().any(|i| i.path.contains("ignored_dir")));
    }

    #[test]
    fn resolve_context_mentions_blocks_traversal_and_scrubs_secrets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(
            root.join("src/cfg.rs"),
            "const TOKEN: &str = \"sk-test-secret-1234567890abcdef\";\n",
        )
        .unwrap();
        fs::create_dir_all(root.join(".agents/skills/audit")).unwrap();
        fs::write(
            root.join(".agents/skills/audit/SKILL.md"),
            "---\nname: audit\ndescription: Audit skill\n---\nFollow audit checklist.\n",
        )
        .unwrap();
        let skills = discover_skills_with_global_dirs(Some(root), &[]);

        // Traversal attempt on file must fail closed.
        let err = resolve_context_mentions(
            Some(root),
            &[ContextMentionDto {
                kind: ContextMentionKindDto::File,
                label: "escape".into(),
                path: Some("../outside.txt".into()),
                content: None,
                metadata: None,
            }],
            &skills,
            &[],
            true,
            &[],
        )
        .expect_err("traversal must fail");
        assert_eq!(err.code, "invalid_attachment");

        // Traversal attempt on skill must fail closed.
        let skill_err = resolve_context_mentions(
            Some(root),
            &[ContextMentionDto {
                kind: ContextMentionKindDto::Skill,
                label: "bad".into(),
                path: Some("../../etc/passwd".into()),
                content: None,
                metadata: None,
            }],
            &skills,
            &[],
            true,
            &[],
        )
        .expect_err("skill traversal must fail");
        assert_eq!(skill_err.code, "invalid_attachment");

        // Valid file + skill resolves bounded content and scrubs API keys.
        let resolved = resolve_context_mentions(
            Some(root),
            &[
                ContextMentionDto {
                    kind: ContextMentionKindDto::File,
                    label: "cfg.rs".into(),
                    path: Some("src/cfg.rs".into()),
                    content: None,
                    metadata: None,
                },
                ContextMentionDto {
                    kind: ContextMentionKindDto::Skill,
                    label: "audit".into(),
                    path: Some(".agents/skills/audit/SKILL.md".into()),
                    content: None,
                    metadata: None,
                },
            ],
            &skills,
            &[],
            true,
            &["sk-test-secret-1234567890abcdef".to_owned()],
        )
        .expect("valid mentions resolve");
        assert!(!resolved
            .prompt_block
            .contains("sk-test-secret-1234567890abcdef"));
        assert!(resolved.prompt_block.contains("[REDACTED]"));
        assert!(resolved.prompt_block.contains("Follow audit checklist."));
        assert_eq!(resolved.badges.len(), 2);
        assert!(resolved.badges.iter().all(|b| b.content.is_none()));
    }
}
