#[cfg(test)]
mod cases {
    // -----------------------------------------------------------------------------
    // Tests — every guard gets its own test, citing its §
    // -----------------------------------------------------------------------------

    use std::path::Path;

    use crate::chat_types::ToolResult;

    use super::super::super::testutil::{temp_root, touch};
    use super::super::super::MAX_OUTPUT_BYTES;
    use super::super::diff::{unified_diff, MAX_DIFF_LINES};
    use super::super::paths::{canonical_root, is_secret_path, is_within};
    use super::super::read::MAX_READ_BYTES;
    use super::super::write::{backup_sibling, temp_sibling, write_atomic};
    use super::super::*;

    fn read(root: &Path, path: &str) -> ToolResult {
        read_file(root, "call_1", path, None, None)
    }

    #[test]
    fn secret_paths_are_blocked_from_reads_and_diff_planning() {
        let root = temp_root("secret-guard");
        touch(&root, "Credentials/config.txt", "private-value\n");
        touch(&root, "public.txt", "public-value\n");
        assert!(is_secret_path("folder\\.ENV.production"));
        assert!(is_secret_path("Credentials/config.txt"));
        assert!(!read(&root, "Credentials/config.txt").ok);
        assert!(!list_dir(&root, "id", "Credentials").ok);
        assert!(plan_write(&root, "Credentials/config.txt", "new").is_err());
        assert!(plan_edit(&root, "Credentials/config.txt", "private", "new", false).is_err());
        assert!(read(&root, "public.txt").ok);
        assert!(!list_dir(&root, "id", ".").content.contains("Credentials"));
        assert!(!fuzzy_find(&root, "id", "config")
            .content
            .contains("Credentials"));
        assert!(!search_files(&root, "id", "private-value")
            .content
            .contains("private-value\n"));
    }

    // -- §17.2 path rooting ----------------------------------------------------

    #[test]
    fn s17_2_relative_path_resolves_inside_root() {
        let root = temp_root("path-ok");
        touch(&root, "src/main.rs", "fn main() {}\n");
        let resolved = resolve_rooted(&root, "src/main.rs").expect("inside root");
        assert!(resolved.is_file());
        assert!(is_within(&canonical_root(&root), &resolved));
    }

    #[test]
    fn s17_2_dot_resolves_to_the_root_itself() {
        let root = temp_root("path-dot");
        let resolved = resolve_rooted(&root, ".").expect("root");
        assert!(is_within(&canonical_root(&root), &resolved));
    }

    #[test]
    fn s17_2_absolute_path_inside_root_is_accepted() {
        let root = temp_root("path-abs-in");
        touch(&root, "a.txt", "x");
        let abs = root.join("a.txt");
        let resolved = resolve_rooted(&root, &abs.to_string_lossy()).expect("inside");
        assert!(resolved.is_file());
    }

    #[test]
    fn s17_2_dotdot_traversal_is_rejected() {
        let root = temp_root("path-escape");
        std::fs::write(root.join("../secret.txt"), "x").expect("fixture outside root");
        #[cfg(windows)]
        let probes = [
            "../secret.txt",
            "a/../../secret.txt",
            "..\\secret.txt",
            "sub\\..\\..\\..\\secret.txt",
        ];
        #[cfg(not(windows))]
        let probes = [
            "../secret.txt",
            "a/../../secret.txt",
            "sub/../../../secret.txt",
            "./../../secret.txt",
        ];
        for bad in probes {
            let err = resolve_rooted(&root, bad).expect_err(bad);
            assert!(
                err.contains("escapes"),
                "`{bad}` should be an escape, got: {err}"
            );
        }
        std::fs::remove_file(root.join("../secret.txt")).ok();
    }

    #[test]
    fn s17_2_absolute_path_escape_is_rejected() {
        let root = temp_root("path-abs-out");
        #[cfg(windows)]
        let probes = [
            "C:\\Windows\\System32\\config.sys",
            "\\\\localhost\\c$\\secret",
            concat!(env!("CARGO_MANIFEST_DIR"), "\\Cargo.toml"),
        ];
        #[cfg(not(windows))]
        let probes = [
            "/etc/passwd",
            "/tmp",
            concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"),
        ];
        for bad in probes {
            let err = resolve_rooted(&root, bad).expect_err(bad);
            assert!(
                err.contains("escapes"),
                "`{bad}` should be an escape, got: {err}"
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn s17_2_junction_escape_is_rejected() {
        let root = temp_root("path-junction");
        let outside = temp_root("path-junction-outside");
        touch(&outside, "secret.txt", "secrets");
        // A junction (directory link) inside the root pointing outside.
        // Junctions need no admin rights, unlike symlinks.
        let link = root.join("link");
        let status = skarn_core::hidden_std_command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&outside)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn cmd");
        if !status.status.success() {
            eprintln!("skipping: cannot create junctions on this host");
            return;
        }
        let err = resolve_rooted(&root, "link/secret.txt").expect_err("junction escape");
        assert!(
            err.contains("link") || err.contains("escapes"),
            "junction escape should be rejected, got: {err}"
        );
        // A path through the junction to a NEW file is also refused (the
        // canonical ancestor check).
        let err = resolve_rooted(&root, "link/new.txt").expect_err("junction new file");
        assert!(err.contains("outside the workspace root"), "got: {err}");
    }

    #[test]
    #[cfg(windows)]
    fn s17_2_symlink_escape_is_rejected() {
        let root = temp_root("path-symlink");
        let outside = temp_root("path-symlink-outside");
        touch(&outside, "secret.txt", "secrets");
        let link = root.join("escape.rs");
        if std::os::windows::fs::symlink_file(outside.join("secret.txt"), &link).is_err() {
            eprintln!("skipping: symlink creation needs dev-mode/admin on Windows");
            return;
        }
        let err = resolve_rooted(&root, "escape.rs").expect_err("symlink escape");
        assert!(err.contains("outside the workspace root"), "got: {err}");
    }

    #[test]
    #[cfg(windows)]
    fn s17_2_non_canonical_workspace_root_alias_resolves_and_keeps_guardrails() {
        let holder = temp_root("path-root-alias");
        let real_ws = holder.join("real-workspace");
        let outside = temp_root("path-root-alias-outside");
        touch(&real_ws, "src/main.rs", "fn main() {}\n");
        touch(&outside, "secret.txt", "secrets");

        let alias_ws = holder.join("alias-workspace");
        let status = skarn_core::hidden_std_command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias_ws)
            .arg(&real_ws)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn cmd");
        if !status.status.success() {
            eprintln!("skipping: cannot create junctions on this host");
            return;
        }
        let inner_link = real_ws.join("escape-link");
        let inner_status = skarn_core::hidden_std_command("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&inner_link)
            .arg(&outside)
            .stdin(std::process::Stdio::null())
            .output()
            .expect("spawn cmd");
        if !inner_status.status.success() {
            eprintln!("skipping: cannot create junctions on this host");
            return;
        }

        // Uncanonicalized workspace root alias (junction / 8.3 short-path analog):
        // in-workspace files resolve and display relative to the workspace root,
        // deleting `.` is still refused, and inner links pointing outside still fail.
        let resolved = resolve_rooted(&alias_ws, "src/main.rs").expect("in-workspace file");
        assert_eq!(rel_display(&alias_ws, &resolved), "src/main.rs");
        assert!(read(&alias_ws, "src/main.rs").ok);
        let del_root = apply_delete(&alias_ws, "call_root", ".");
        assert!(del_root.policy_blocked);
        let escape = resolve_rooted(&alias_ws, "escape-link/secret.txt")
            .expect_err("inner link escape through aliased root");
        assert!(
            escape.contains("outside the workspace root"),
            "got: {escape}"
        );
    }

    #[test]
    fn s17_2_empty_path_is_rejected() {
        let root = temp_root("path-empty");
        assert!(resolve_rooted(&root, "").is_err());
        assert!(resolve_rooted(&root, "   ").is_err());
    }

    // -- §17.2 read cap ---------------------------------------------------------

    #[test]
    fn s17_2_read_over_4mb_is_refused() {
        let root = temp_root("read-cap");
        let big = vec![b'x'; (MAX_READ_BYTES + 1) as usize];
        std::fs::write(root.join("big.bin"), &big).expect("write fixture");
        let result = read(&root, "big.bin");
        assert!(!result.ok);
        assert!(
            result.content.contains("4MB read cap"),
            "cap error expected, got: {}",
            result.content
        );
    }

    #[test]
    fn s17_2_read_exactly_4mb_is_allowed() {
        let root = temp_root("read-edge");
        let exact = vec![b'x'; MAX_READ_BYTES as usize];
        std::fs::write(root.join("exact.txt"), &exact).expect("write fixture");
        let result = read(&root, "exact.txt");
        assert!(result.ok, "{}", result.content);
    }

    #[test]
    fn s17_2_read_slice_of_over_4mb_file_is_allowed() {
        let root = temp_root("read-cap-slice");
        // Three lines, comfortably over the cap: two huge lines then a
        // small one. The slice below only needs the small last line, so
        // it proves the cap is on the returned slice, not the file.
        let mut content = String::new();
        content.push_str(&"a".repeat(3 * 1024 * 1024));
        content.push('\n');
        content.push_str(&"b".repeat(2 * 1024 * 1024));
        content.push('\n');
        content.push_str("needle\n");
        assert!(content.len() as u64 > MAX_READ_BYTES);
        std::fs::write(root.join("big.txt"), &content).expect("write fixture");

        // A full read of the oversize file still fails.
        let full = read(&root, "big.txt");
        assert!(!full.ok);
        assert!(
            full.content.contains("4MB read cap"),
            "cap error expected, got: {}",
            full.content
        );

        // ...but the line slice the error recommends now works.
        let slice = read_file(&root, "call_1", "big.txt", Some(3), Some(3));
        assert!(slice.ok, "slice should be allowed: {}", slice.content);
        assert!(slice.content.contains("needle"));
        assert!(slice.content.contains("lines 3-3 of 3"));
        assert!(!slice.content.contains("aaaaaaaa"));
    }

    // -- read_file --------------------------------------------------------------

    #[test]
    fn read_file_returns_content_with_line_range() {
        let root = temp_root("read-lines");
        touch(&root, "f.txt", "one\ntwo\nthree\nfour\nfive\n");
        let all = read(&root, "f.txt");
        assert!(all.ok);
        assert!(all.content.contains("one\n"));
        assert!(all.content.contains("five"));
        let slice = read_file(&root, "call_1", "f.txt", Some(2), Some(3));
        assert!(slice.ok);
        assert!(slice.content.contains("two\nthree"));
        assert!(!slice.content.contains("one\n"));
        assert!(!slice.content.contains("four"));
        let bad = read_file(&root, "call_1", "f.txt", Some(3), Some(2));
        assert!(!bad.ok);
    }

    #[test]
    fn read_file_missing_is_error_and_dir_is_error() {
        let root = temp_root("read-missing");
        touch(&root, "d/inner.txt", "x");
        let missing = read(&root, "nope.txt");
        assert!(!missing.ok);
        let dir = read(&root, "d");
        assert!(!dir.ok);
        assert!(dir.content.contains("list_dir"));
    }

    // -- list_dir / fuzzy_find / search_files -----------------------------------

    #[test]
    fn list_dir_lists_one_level_skipping_hidden_and_ignored() {
        let root = temp_root("listdir");
        touch(&root, "Cargo.toml", "x");
        touch(&root, "src/main.rs", "x");
        touch(&root, ".hidden", "x");
        std::fs::write(root.join(".gitignore"), "ignored.txt\n").expect("gitignore");
        touch(&root, "ignored.txt", "x");
        let result = list_dir(&root, "call_1", ".");
        assert!(result.ok, "{}", result.content);
        assert!(result.content.contains("src/"));
        assert!(result.content.contains("Cargo.toml"));
        assert!(!result.content.contains(".hidden"));
        assert!(!result.content.contains("ignored.txt"));
        // A subdirectory lists its own level.
        let sub = list_dir(&root, "call_1", "src");
        assert!(sub.ok);
        assert!(sub.content.contains("main.rs"));
        assert!(!sub.content.contains("Cargo.toml"));
    }

    #[test]
    fn fuzzy_find_ranks_workspace_files() {
        let root = temp_root("fuzzy");
        touch(&root, "src/main.rs", "x");
        touch(&root, "src/lib.rs", "x");
        touch(&root, "docs/guide.md", "x");
        let result = fuzzy_find(&root, "call_1", "main");
        assert!(result.ok, "{}", result.content);
        assert!(result.content.contains("src/main.rs"));
        assert!(!result.content.contains("guide.md"));
        let none = fuzzy_find(&root, "call_1", "zzzznope");
        assert!(none.ok, "no match is an empty success, not an error");
        assert!(none.content.contains("no files match"));
    }

    #[test]
    fn search_files_finds_hits_case_insensitively() {
        let root = temp_root("search");
        touch(&root, "src/a.rs", "fn needle() {}\n");
        touch(&root, "src/b.rs", "nothing here\n");
        let result = search_files(&root, "call_1", "NEEDLE");
        assert!(result.ok, "{}", result.content);
        assert!(result.content.contains("src/a.rs:1"), "{}", result.content);
        assert!(result.content.contains("fn needle"));
        assert!(!result.content.contains("b.rs"));
        let none = search_files(&root, "call_1", "absent-string");
        assert!(none.ok, "no hits is an empty success, not an error");
        assert!(none.content.contains("no matches"));
    }

    // -- §17.2 output truncation -------------------------------------------------

    #[test]
    fn s17_2_output_is_truncated_with_notice_at_256kb() {
        let text = "x".repeat(MAX_OUTPUT_BYTES + 1024);
        let (capped, truncated) = cap_output(&text, MAX_OUTPUT_BYTES);
        assert!(truncated);
        assert!(capped.contains("[output truncated at 256KB]"));
        assert!(capped.len() < MAX_OUTPUT_BYTES + 64);
        let (same, truncated) = cap_output("short", MAX_OUTPUT_BYTES);
        assert_eq!(same, "short");
        assert!(!truncated);
        // The cut lands on a UTF-8 boundary.
        let multi = "é".repeat(MAX_OUTPUT_BYTES / 2 + 10); // 2 bytes per é
        let (capped, _) = cap_output(&multi, MAX_OUTPUT_BYTES);
        assert!(capped.is_char_boundary(MAX_OUTPUT_BYTES) || capped.len() < MAX_OUTPUT_BYTES + 32);
    }

    // -- write planning (§17.1/§17.4) --------------------------------------------

    #[test]
    fn plan_write_create_diff_is_all_additions() {
        let root = temp_root("write-create");
        let (rel, diff) = plan_write(&root, "new.rs", "fn main() {}\n").expect("plan");
        assert_eq!(rel, "new.rs");
        assert!(diff.contains("--- /dev/null"));
        assert!(diff.contains("+++ b/new.rs"));
        assert!(diff.contains("@@ -0,0 +1,1 @@"));
        assert!(diff.contains("+fn main() {}"));
        assert!(!diff.contains("-fn"));
        // Nothing was written — a plan, not an execution.
        assert!(!root.join("new.rs").exists());
    }

    #[test]
    fn plan_write_overwrite_diff_shows_both_sides() {
        let root = temp_root("write-over");
        touch(&root, "f.txt", "alpha\nbeta\ngamma\n");
        let (_, diff) = plan_write(&root, "f.txt", "alpha\nBETA\ngamma\n").expect("plan");
        assert!(diff.contains("--- a/f.txt"));
        assert!(diff.contains("+++ b/f.txt"));
        assert!(diff.contains("-beta"));
        assert!(diff.contains("+BETA"));
        // The file is untouched — approving is the save moment (§17.4).
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha\nbeta\ngamma\n"
        );
    }

    #[test]
    fn plan_write_refuses_oversize_content_and_dirs() {
        let root = temp_root("write-cap");
        let huge = "x".repeat(MAX_READ_BYTES as usize + 1);
        let err = plan_write(&root, "big.txt", &huge).expect_err("cap");
        assert!(err.contains("4MB write cap"), "got: {err}");
        touch(&root, "d/x", "");
        let err = plan_write(&root, "d", "content").expect_err("dir");
        assert!(err.contains("directory"));
        let err = plan_write(&root, ".", "content").expect_err("root");
        assert!(err.contains("workspace root"));
    }

    #[test]
    fn plan_write_refuses_empty_content_for_a_non_empty_target() {
        let root = temp_root("write-empty");
        touch(&root, "f.txt", "keep me\n");
        let err = plan_write(&root, "f.txt", "").expect_err("empty overwrite");
        assert!(err.contains("empty content"), "got: {err}");
        assert!(err.contains("delete_file"), "got: {err}");
        // Planning never writes: the bytes are still there.
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "keep me\n"
        );
        // An already-empty target and a brand-new file may be empty.
        touch(&root, "empty.txt", "");
        assert!(plan_write(&root, "empty.txt", "").is_ok());
        assert!(plan_write(&root, "new-empty.txt", "").is_ok());
    }

    #[test]
    fn apply_write_refuses_empty_content_without_touching_the_file() {
        let root = temp_root("apply-write-empty");
        touch(&root, "f.txt", "keep me\n");
        let result = apply_write(&root, "call_1", "f.txt", "");
        assert!(!result.ok, "{}", result.content);
        assert!(result.content.contains("delete_file"), "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "keep me\n"
        );
        // No backup and no temp: nothing was replaced.
        assert!(!root.join(".f.txt.skarn-bak").exists());
    }

    #[test]
    fn write_atomic_keeps_previous_content_in_a_sidecar() {
        let root = temp_root("write-backup");
        let target = root.join("f.txt");
        std::fs::write(&target, "old\n").expect("seed");
        let backup = write_atomic(&target, "new\n")
            .expect("write")
            .expect("existing target gets a backup");
        assert_eq!(backup, root.join(".f.txt.skarn-bak"));
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "old\n");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
        // The next write replaces the backup with the next-most-recent bytes.
        let backup = write_atomic(&target, "newer\n")
            .expect("write")
            .expect("backup");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "new\n");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "newer\n");
        // A create has nothing to preserve.
        assert!(write_atomic(&root.join("fresh.txt"), "x\n")
            .expect("create")
            .is_none());
    }

    #[test]
    fn plan_edit_validates_the_exact_match() {
        let root = temp_root("edit-plan");
        touch(&root, "f.txt", "fn main() {}\nfn other() {}\n");
        let err = plan_edit(&root, "f.txt", "absent", "x", false).expect_err("missing");
        assert!(err.contains("not found"));
        touch(&root, "dup.txt", "same\nsame\n");
        let err = plan_edit(&root, "dup.txt", "same", "x", false).expect_err("ambiguous");
        assert!(err.contains("2 times") || err.contains("occurs"));
        let (rel, diff) = plan_edit(&root, "dup.txt", "same", "x", true).expect("replace_all");
        assert_eq!(rel, "dup.txt");
        assert!(diff.contains("-same"));
        assert!(diff.contains("+x"));
        let err = plan_edit(&root, "f.txt", "fn", "fn", false).expect_err("no-op");
        assert!(err.contains("identical"));
        let err = plan_edit(&root, "missing.txt", "a", "b", false).expect_err("missing file");
        assert!(err.contains("not an existing file"));
    }

    // -- apply (§17.4: only after the user's approval) ---------------------------

    #[test]
    fn apply_write_creates_and_overwrites_atomically() {
        let root = temp_root("apply-write");
        let result = apply_write(&root, "call_1", "nested/new.rs", "content\n");
        assert!(result.ok, "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("nested/new.rs")).unwrap(),
            "content\n"
        );
        // No temp file left behind.
        assert!(!root.join("nested/.new.rs.skarn-tmp").exists());
        let result = apply_write(&root, "call_1", "nested/new.rs", "replaced\n");
        assert!(result.ok);
        assert_eq!(
            std::fs::read_to_string(root.join("nested/new.rs")).unwrap(),
            "replaced\n"
        );
        // The approved overwrite preserved the bytes the user was viewing.
        assert_eq!(
            std::fs::read_to_string(root.join("nested/.new.rs.skarn-bak")).unwrap(),
            "content\n"
        );
    }

    #[test]
    fn write_atomic_temp_names_are_unique_siblings() {
        let root = temp_root("write-tmp-unique");
        let target = root.join("f.txt");
        let mut seen = std::collections::HashSet::new();
        for _ in 0..1_000 {
            let tmp = temp_sibling(&target);
            assert_eq!(tmp.parent(), target.parent(), "temp must be a sibling");
            let name = tmp
                .file_name()
                .expect("temp name")
                .to_string_lossy()
                .into_owned();
            assert!(
                name.starts_with(".f.txt.skarn-tmp-"),
                "unexpected temp name: {name}"
            );
            assert!(
                seen.insert(tmp.clone()),
                "repeated temp path: {}",
                tmp.display()
            );
        }
    }

    #[test]
    fn concurrent_writes_to_the_same_target_do_not_collide() {
        let root = temp_root("write-concurrent");
        let target = root.join("shared.txt");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut handles = Vec::new();
        for writer in 0..8 {
            let target = target.clone();
            let barrier = std::sync::Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                let content = format!("writer {writer}\n");
                barrier.wait();
                for _ in 0..20 {
                    let _ = write_atomic(&target, &content)?;
                }
                Ok::<(), std::io::Error>(())
            }));
        }
        for handle in handles {
            handle
                .join()
                .expect("writer thread panicked")
                .expect("concurrent write_atomic failed (temp collision?)");
        }
        let final_content = std::fs::read_to_string(&target).expect("target exists");
        assert!(
            final_content.starts_with("writer "),
            "unexpected final content: {final_content}"
        );
        let leftovers: Vec<String> = std::fs::read_dir(&root)
            .expect("read fixture root")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".skarn-tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temp files left behind: {leftovers:?}"
        );
    }

    #[test]
    fn apply_write_rejects_escape_even_when_called_directly() {
        let root = temp_root("apply-escape");
        let result = apply_write(&root, "call_1", "../out.txt", "x");
        assert!(!result.ok);
        assert!(result.content.contains("escapes"));
        assert!(!root.join("../out.txt").exists());
    }

    #[test]
    fn apply_edit_replaces_and_refuses_changed_files() {
        let root = temp_root("apply-edit");
        touch(&root, "f.txt", "alpha\nbeta\ngamma\n");
        let result = apply_edit(&root, "call_1", "f.txt", "beta", "BETA", false);
        assert!(result.ok, "{}", result.content);
        assert_eq!(
            std::fs::read_to_string(root.join("f.txt")).unwrap(),
            "alpha\nBETA\ngamma\n"
        );
        // If the file changed since approval, the edit is refused.
        touch(&root, "g.txt", "one\ntwo\n");
        std::fs::write(root.join("g.txt"), "completely different\n").unwrap();
        let stale = apply_edit(&root, "call_1", "g.txt", "two", "2", false);
        assert!(!stale.ok);
        assert!(stale.content.contains("changed since"));
        assert_eq!(
            std::fs::read_to_string(root.join("g.txt")).unwrap(),
            "completely different\n"
        );
        // replace_all
        touch(&root, "h.txt", "x x x\n");
        let result = apply_edit(&root, "call_1", "h.txt", "x", "y", true);
        assert!(result.ok);
        assert_eq!(
            std::fs::read_to_string(root.join("h.txt")).unwrap(),
            "y y y\n"
        );
    }

    #[test]
    fn apply_delete_removes_files_refuses_dirs_and_root() {
        let root = temp_root("apply-delete");
        touch(&root, "doomed.txt", "x");
        let result = apply_delete(&root, "call_1", "doomed.txt");
        assert!(result.ok, "{}", result.content);
        assert!(!root.join("doomed.txt").exists());
        touch(&root, "d/keep.txt", "x");
        let dir = apply_delete(&root, "call_1", "d");
        assert!(!dir.ok);
        assert!(dir.content.contains("directory"));
        assert!(root.join("d/keep.txt").exists());
        let root_itself = apply_delete(&root, "call_1", ".");
        assert!(!root_itself.ok);
    }

    // -- unified diff -------------------------------------------------------------

    #[test]
    fn diff_identical_content_has_no_hunks() {
        let diff = unified_diff("f.txt", "a\nb\n", "a\nb\n");
        assert!(!diff.contains("@@"));
    }

    #[test]
    fn diff_distant_changes_form_separate_hunks() {
        let old: String = (0..40).map(|i| format!("line {i}\n")).collect();
        let mut new_lines: Vec<String> = (0..40).map(|i| format!("line {i}")).collect();
        new_lines[2] = "CHANGED-A".to_owned();
        new_lines[35] = "CHANGED-B".to_owned();
        let new = new_lines.join("\n");
        let diff = unified_diff("f.txt", &old, &new);
        // 33 unchanged lines between the two changes (>> 2*3 context)
        // → two separate hunks.
        assert_eq!(
            diff.matches("@@ -").count(),
            2,
            "two hunks expected:\n{diff}"
        );
        assert!(diff.contains("-line 2"));
        assert!(diff.contains("+CHANGED-A"));
        assert!(diff.contains("-line 35"));
        assert!(diff.contains("+CHANGED-B"));
    }

    #[test]
    fn diff_truncates_at_max_lines() {
        let old = (0..MAX_DIFF_LINES)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let new = (0..MAX_DIFF_LINES)
            .map(|i| format!("LINE {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let diff = unified_diff("big.txt", &old, &new);
        assert!(diff.contains("diff truncated"));
    }

    #[test]
    fn diff_deletion_and_no_trailing_newline() {
        let diff = unified_diff("f.txt", "keep\ndrop\nkeep\n", "keep\nkeep\n");
        assert!(diff.contains("-drop"));
        let diff = unified_diff("f.txt", "no newline", "no newline!");
        assert!(diff.contains("+no newline!"));
    }

    #[test]
    fn cas_mutations_reject_mid_flight_disk_drift_without_touching_target() {
        let root = temp_root("cas-drift");
        touch(&root, "cas.txt", "before\n");
        let resolved = resolve_rooted(&root, "cas.txt").unwrap();
        let pre = capture_file_precondition(&resolved).unwrap();
        assert!(pre.existed);

        // Simulate human edit on disk after planning/approval.
        std::fs::write(&resolved, "human edit\n").unwrap();

        let write_res = apply_write_cas(&root, "c1", "cas.txt", "agent\n", Some(&pre), false);
        assert!(!write_res.tool_result.ok);
        assert!(write_res.file_change.is_none());
        assert_eq!(std::fs::read_to_string(&resolved).unwrap(), "human edit\n");

        let edit_res = apply_edit_cas(
            &root,
            "c2",
            EditRequest {
                path: "cas.txt",
                old_str: "human",
                new_str: "agent",
                replace_all: false,
            },
            Some(&pre),
            false,
        );
        assert!(!edit_res.tool_result.ok);
        assert!(edit_res.file_change.is_none());
        assert_eq!(std::fs::read_to_string(&resolved).unwrap(), "human edit\n");

        let del_res = apply_delete_cas(&root, "c3", "cas.txt", Some(&pre));
        assert!(!del_res.tool_result.ok);
        assert!(del_res.file_change.is_none());
        assert!(resolved.exists());

        // Fresh precondition succeeds and leaves no .skarn-bak when write_backup == false.
        let fresh = capture_file_precondition(&resolved).unwrap();
        let ok_edit = apply_edit_cas(
            &root,
            "c4",
            EditRequest {
                path: "cas.txt",
                old_str: "human",
                new_str: "agent",
                replace_all: false,
            },
            Some(&fresh),
            false,
        );
        assert!(ok_edit.tool_result.ok);
        assert!(ok_edit.file_change.is_some());
        assert!(!backup_sibling(&resolved).exists());
    }

    #[test]
    fn edit_rejects_non_utf8_and_delete_rejects_secrets() {
        let root = std::env::temp_dir().join(format!("skarn-fs-utf8-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let bin_path = root.join("raw.bin");
        std::fs::write(&bin_path, [b'a', 0xff, b'b']).unwrap();
        assert!(plan_edit(&root, "raw.bin", "a", "x", false).is_err());
        let cas_bin = apply_edit_cas(
            &root,
            "e1",
            EditRequest {
                path: "raw.bin",
                old_str: "a",
                new_str: "x",
                replace_all: false,
            },
            None,
            false,
        );
        assert!(!cas_bin.tool_result.ok);
        assert_eq!(std::fs::read(&bin_path).unwrap(), vec![b'a', 0xff, b'b']);

        let env_path = root.join(".env");
        std::fs::write(&env_path, "KEY=1\n").unwrap();
        let del_env = apply_delete_cas(&root, "d1", ".env", None);
        assert!(!del_env.tool_result.ok);
        assert!(del_env.tool_result.policy_blocked);
        assert!(env_path.exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn de_verbatim_delegates_to_skarn_fs_for_all_variants() {
        assert_eq!(
            de_verbatim(Path::new(r"\\?\unc\srv\sh\f")),
            std::path::PathBuf::from(r"\\srv\sh\f")
        );
        assert_eq!(
            de_verbatim(Path::new("//?/C:/foo/bar")),
            std::path::PathBuf::from("C:/foo/bar")
        );
    }
}
