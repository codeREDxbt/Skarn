#[cfg(test)]
mod cases {
    use super::super::errors::git_error;
    use super::super::paths::language_for;
    use super::super::*;
    use skarn_protocol::{GitConflictSideDto, SearchQueryDto, TextChange, TextPosition};
    use std::fs;
    use tempfile::{tempdir, TempDir};

    struct Fixture {
        _directory: TempDir,
        root: PathBuf,
    }

    impl Fixture {
        fn new() -> Self {
            let directory = tempdir().expect("tempdir");
            let root = directory.path().join("project");
            fs::create_dir_all(root.join("src/nested")).expect("nested dirs");
            fs::write(
                root.join("src/main.rs"),
                "fn main() {\n    let needle = 1;\n}\n",
            )
            .expect("main.rs");
            fs::write(root.join("src/nested/note.txt"), "nested\n").expect("note");
            fs::write(root.join("README.md"), "# Project\n").expect("readme");
            Self {
                _directory: directory,
                root,
            }
        }

        fn workspace(&self) -> Workspace {
            Workspace::open(self.root.clone()).expect("workspace")
        }
    }

    fn position(line: u32, utf16_column: u32) -> TextPosition {
        TextPosition { line, utf16_column }
    }

    fn change(start: TextPosition, end: TextPosition, replacement: &str) -> TextChange {
        TextChange {
            start,
            end,
            replacement: replacement.to_owned(),
        }
    }

    #[test]
    fn open_rejects_files_and_missing_directories() {
        let fixture = Fixture::new();
        let file_error = Workspace::open(fixture.root.join("README.md"))
            .err()
            .expect("file error");
        assert_eq!(file_error.code, "not_a_directory");
        let missing_error = Workspace::open(fixture.root.join("missing"))
            .err()
            .expect("missing error");
        assert_eq!(missing_error.code, "not_a_directory");
    }

    #[test]
    fn tree_is_relative_and_directories_come_first() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let tree = workspace.tree().expect("tree");
        let root = tree.root.expect("root node");
        assert_eq!(root.path.as_str(), "project");
        assert_eq!(root.kind, FileTreeNodeKind::Directory);
        assert_eq!(root.children[0].path.as_str(), "src");
        assert_eq!(root.children[0].kind, FileTreeNodeKind::Directory);
        let src = &root.children[0];
        assert_eq!(src.children[0].path.as_str(), "src/nested");
        assert_eq!(src.children[1].path.as_str(), "src/main.rs");
        assert_eq!(src.children[1].kind, FileTreeNodeKind::File);
        assert!(src.children[1].children.is_empty());
        assert!(root
            .children
            .iter()
            .any(|child| child.path.as_str() == "README.md"));
    }

    #[test]
    fn open_file_sets_language_and_stable_buffer_id() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let snapshot = workspace.open_file("src\\main.rs").expect("open");
        assert_eq!(snapshot.path.as_str(), "src/main.rs");
        assert_eq!(snapshot.language, "rust");
        assert_eq!(snapshot.version, 1);
        assert!(!snapshot.dirty);
        assert!(snapshot.selection.is_none());
        assert!(snapshot.buffer_id.as_str().starts_with("buf_"));
        assert_eq!(snapshot.buffer_id.as_str().len(), 20);

        let again = workspace.open_file("src/main.rs").expect("reopen");
        assert_eq!(again.buffer_id, snapshot.buffer_id);
    }

    #[test]
    fn language_mapping_covers_common_extensions() {
        assert_eq!(language_for(Path::new("a.tsx")), "typescript");
        assert_eq!(language_for(Path::new("a.jsx")), "javascript");
        assert_eq!(language_for(Path::new("a.css")), "css");
        assert_eq!(language_for(Path::new("a.json")), "json");
        assert_eq!(language_for(Path::new("a.md")), "markdown");
        assert_eq!(language_for(Path::new("a.toml")), "toml");
        assert_eq!(language_for(Path::new("a.unknown")), "text");
    }

    #[test]
    fn unsafe_paths_are_rejected() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        for path in [
            "",
            "/etc/passwd",
            "\\windows\\system32",
            "C:\\secret.txt",
            "../outside.txt",
            "./README.md",
            "src/../README.md",
            "src//main.rs",
        ] {
            let error = workspace.open_file(path).unwrap_err();
            assert_eq!(error.code, "invalid_path", "path {path:?}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn symlink_escapes_are_rejected_when_symlinks_are_available() {
        use std::os::windows::fs::symlink_file;

        let fixture = Fixture::new();
        let outside = fixture._directory.path().join("outside.txt");
        fs::write(&outside, "outside\n").expect("outside file");
        let link = fixture.root.join("escape.txt");
        if symlink_file(&outside, &link).is_err() {
            return;
        }
        let error = fixture.workspace().open_file("escape.txt").unwrap_err();
        assert_eq!(error.code, "path_escape");
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escapes_are_rejected() {
        use std::os::unix::fs::symlink;

        let fixture = Fixture::new();
        let outside = fixture._directory.path().join("outside.txt");
        fs::write(&outside, "outside\n").expect("outside file");
        symlink(&outside, fixture.root.join("escape.txt")).expect("symlink");
        let error = fixture.workspace().open_file("escape.txt").unwrap_err();
        assert_eq!(error.code, "path_escape");
    }

    #[test]
    fn binary_and_oversized_files_are_rejected() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("binary.dat"), [0_u8, 1, 2, 3]).expect("binary");
        fs::write(fixture.root.join("invalid.txt"), [0xff_u8, 0xfe]).expect("invalid");
        let large = fs::File::create(fixture.root.join("large.txt")).expect("large file");
        large
            .set_len(MAX_FILE_BYTES + 1)
            .expect("resize large file");

        let workspace = fixture.workspace();
        assert_eq!(
            workspace.open_file("binary.dat").unwrap_err().code,
            "binary_file"
        );
        assert_eq!(
            workspace.open_file("invalid.txt").unwrap_err().code,
            "binary_file"
        );
        assert_eq!(
            workspace.open_file("large.txt").unwrap_err().code,
            "file_too_large"
        );
    }

    #[test]
    fn apply_change_updates_single_and_multiline_ranges() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("edit.txt"), "alpha\nbeta\ngamma\n").expect("edit file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("edit.txt").expect("open");

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 5), "ALPHA")],
            )
            .expect("single line change");
        assert_eq!(changed.version, 2);
        assert_eq!(changed.changes.len(), 1);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "ALPHA\nbeta\ngamma\n");
        assert!(buffer.dirty);

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(0, 0), position(2, 0), "one\ntwo\n")],
            )
            .expect("multiline change");
        assert_eq!(changed.version, 3);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "one\ntwo\ngamma\n");
        assert!(buffer.dirty);
    }

    #[test]
    fn apply_change_resolves_every_change_against_the_pre_edit_text() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("multi.txt"), "alpha\nbeta\ngamma").expect("multi file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("multi.txt").expect("open");

        let changed = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(0, 0), position(0, 5), "one\ntwo"),
                    change(position(2, 0), position(2, 5), "omega"),
                ],
            )
            .expect("multi selection change");
        assert_eq!(changed.version, 2);
        assert_eq!(changed.changes.len(), 2);
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "one\ntwo\nbeta\nomega");
        assert!(buffer.dirty);
    }

    #[test]
    fn apply_change_rejects_overlapping_or_unsorted_changes_without_mutation() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("overlap.txt"), "alpha\nbeta\ngamma").expect("overlap file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("overlap.txt").expect("open");

        let overlapping = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(0, 0), position(1, 2), "x"),
                    change(position(1, 0), position(1, 4), "y"),
                ],
            )
            .unwrap_err();
        assert_eq!(overlapping.code, "invalid_change");

        let unsorted = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[
                    change(position(2, 0), position(2, 5), "y"),
                    change(position(0, 0), position(0, 5), "x"),
                ],
            )
            .unwrap_err();
        assert_eq!(unsorted.code, "invalid_change");

        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "alpha\nbeta\ngamma");
        assert_eq!(buffer.version, 1);
        assert!(!buffer.dirty);
    }

    #[test]
    fn apply_change_counts_utf16_columns_and_handles_crlf() {
        let fixture = Fixture::new();
        fs::write(fixture.root.join("astral.txt"), "a😀b\r\nsecond\n").expect("astral file");
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("astral.txt").expect("open");

        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 3), position(0, 4), "X")],
            )
            .expect("astral change");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "a😀X\r\nsecond\n");
        assert_eq!(buffer.version, 2);

        workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(1, 0), position(1, 0), "> ")],
            )
            .expect("crlf line insert");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "a😀X\r\n> second\n");
    }

    #[test]
    fn stale_versions_and_invalid_columns_are_rejected_without_mutation() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 0), "x")],
            )
            .expect("first change");

        let stale = workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 0), "y")],
            )
            .unwrap_err();
        assert_eq!(stale.code, "stale_buffer_version");

        let bad_column = workspace
            .apply_change(
                &buffer.buffer_id,
                2,
                &[change(position(0, 999), position(0, 999), "z")],
            )
            .unwrap_err();
        assert_eq!(bad_column.code, "invalid_change");
        let buffer = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(buffer.text, "x# Project\n");
        assert_eq!(buffer.version, 2);
    }

    #[test]
    fn save_writes_disk_and_clears_dirty_without_bumping_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Saved")],
            )
            .expect("change");

        let saved = workspace.save_buffer(&buffer.buffer_id).expect("save");
        assert_eq!(saved.version, 2);
        assert!(!saved.dirty);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).expect("disk read"),
            "# Saved\n"
        );
        let reopened = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert!(!reopened.dirty);
        assert_eq!(reopened.text, "# Saved\n");
    }

    #[test]
    fn close_buffer_forgets_it_and_buffers_are_sorted() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("readme");
        let main = workspace.open_file("src/main.rs").expect("main");
        let paths: Vec<_> = workspace
            .buffers()
            .into_iter()
            .map(|buffer| buffer.path.as_str().to_owned())
            .collect();
        assert_eq!(
            paths,
            vec!["README.md".to_owned(), "src/main.rs".to_owned()]
        );

        workspace.close_buffer(&main.buffer_id).expect("close");
        assert_eq!(
            workspace.buffer(&main.buffer_id).unwrap_err().code,
            "unknown_buffer"
        );
        assert_eq!(
            workspace.close_buffer(&main.buffer_id).unwrap_err().code,
            "unknown_buffer"
        );
        assert_eq!(workspace.buffers().len(), 1);
        assert_eq!(workspace.buffers()[0].buffer_id, readme.buffer_id);
    }

    #[test]
    fn active_buffer_tracks_switches_and_nearest_neighbor_on_close() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("readme");
        let main = workspace.open_file("src/main.rs").expect("main");
        let note = workspace.open_file("src/nested/note.txt").expect("note");

        // The last open is active, not the first path.
        assert_eq!(workspace.active_buffer_id(), Some(note.buffer_id.clone()));

        // Switching tabs records the choice for the next bootstrap.
        workspace
            .set_active_buffer(&main.buffer_id)
            .expect("select main");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));

        // Closing the active last tab moves to its previous neighbor, not to
        // the alphabetically first README buffer.
        workspace
            .set_active_buffer(&note.buffer_id)
            .expect("select note");
        workspace.close_buffer(&note.buffer_id).expect("close note");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));
        assert_ne!(workspace.active_buffer_id(), Some(readme.buffer_id.clone()));

        // Closing a non-active tab leaves the active one alone.
        workspace
            .set_active_buffer(&main.buffer_id)
            .expect("select main");
        workspace
            .close_buffer(&readme.buffer_id)
            .expect("close readme");
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id.clone()));

        // A stale id is rejected and never becomes the active buffer.
        assert_eq!(
            workspace
                .set_active_buffer(&readme.buffer_id)
                .unwrap_err()
                .code,
            "unknown_buffer"
        );
        assert_eq!(workspace.active_buffer_id(), Some(main.buffer_id));
    }

    #[test]
    fn selection_is_kept_on_the_buffer_snapshot() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        let selection = Selection {
            anchor: position(0, 0),
            active: position(0, 2),
            version: 1,
        };
        workspace
            .set_selection(&buffer.buffer_id, selection.clone())
            .expect("selection");
        assert_eq!(
            workspace
                .buffer(&buffer.buffer_id)
                .expect("buffer")
                .selection,
            Some(selection)
        );
    }

    #[test]
    fn search_maps_literal_hits_to_relative_paths_and_one_based_columns() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let results = workspace
            .search(&SearchQueryDto {
                query: "needle".to_owned(),
                case_sensitive: true,
                whole_word: true,
                use_regex: false,
            })
            .expect("search");
        assert!(results.request_id.is_none());
        assert_eq!(results.hits.len(), 1);
        let hit = &results.hits[0];
        assert_eq!(hit.path.as_str(), "src/main.rs");
        assert_eq!(hit.line, 2);
        assert_eq!(hit.column, 9);
        assert!(hit.preview.contains("needle"));
    }

    #[test]
    fn search_maps_regex_hits_to_relative_paths_and_one_based_columns() {
        let fixture = Fixture::new();
        let results = fixture
            .workspace()
            .search(&SearchQueryDto {
                query: r"need\w+".to_owned(),
                case_sensitive: true,
                whole_word: true,
                use_regex: true,
            })
            .expect("regex search");
        assert!(results.request_id.is_none());
        assert_eq!(results.hits.len(), 1);
        let hit = &results.hits[0];
        assert_eq!(hit.path.as_str(), "src/main.rs");
        assert_eq!(hit.line, 2);
        assert_eq!(hit.column, 9);
        assert!(hit.preview.contains("needle"));
    }

    #[test]
    fn regex_search_reports_an_invalid_pattern_as_invalid_query() {
        let fixture = Fixture::new();
        let error = fixture
            .workspace()
            .search(&SearchQueryDto {
                query: "(unclosed".to_owned(),
                case_sensitive: false,
                whole_word: false,
                use_regex: true,
            })
            .unwrap_err();
        assert_eq!(error.code, "invalid_query");
        assert!(error.message.contains("invalid regular expression"));
    }

    /// Init a repo at `root` whose initial commit holds the fixture files.
    fn init_repo_with_fixture_commit(root: &Path) {
        let repo = git2::Repository::init(root).expect("init repo");
        {
            let mut config = repo.config().expect("config");
            config
                .set_str("user.name", "Skarn Test")
                .expect("user.name");
            config
                .set_str("user.email", "test@skarn.invalid")
                .expect("user.email");
        }
        {
            let mut index = repo.index().expect("index");
            for path in ["README.md", "src/main.rs", "src/nested/note.txt"] {
                index.add_path(Path::new(path)).expect("add fixture file");
            }
            index.write().expect("write index");
            let tree_id = index.write_tree().expect("write tree");
            let tree = repo.find_tree(tree_id).expect("find tree");
            let signature =
                git2::Signature::now("Skarn Test", "test@skarn.invalid").expect("signature");
            repo.commit(Some("HEAD"), &signature, &signature, "init", &tree, &[])
                .expect("initial commit");
        }
    }

    #[test]
    fn staged_git_diff_shows_the_head_to_index_side() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);

        fs::write(fixture.root.join("README.md"), "# Project\nchanged\n").expect("edit readme");
        let workspace = fixture.workspace();
        let staged = workspace.git_stage("README.md").expect("stage");
        assert_eq!(staged.staged_paths.len(), 1);

        // A staged-only row must show the HEAD→index diff, not an empty
        // index→worktree diff.
        let diff = workspace.git_diff("README.md").expect("staged diff");
        assert!(
            diff.unified_diff.contains("+changed"),
            "staged diff was empty: {}",
            diff.unified_diff
        );
    }

    #[test]
    fn git_status_keeps_a_partially_staged_file_in_both_slots() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        let workspace = fixture.workspace();

        // Stage one edit, then layer a *further* unstaged edit on top — the
        // `MM` case the flattened arrays cannot describe.
        fs::write(fixture.root.join("README.md"), "# Project\nstaged\n").expect("staged edit");
        workspace.git_stage("README.md").expect("stage");
        fs::write(
            fixture.root.join("README.md"),
            "# Project\nstaged\nunstaged\n",
        )
        .expect("unstaged edit");

        let status = workspace.git_status().expect("status");
        let file = status
            .files
            .iter()
            .find(|file| file.path.as_str() == "README.md")
            .expect("README.md in files");
        assert!(file.staged, "index side must stay dirty");
        assert!(file.worktree, "worktree side must stay dirty");
        // The legacy arrays keep their old (flattened) meaning.
        assert!(status
            .staged_paths
            .iter()
            .any(|path| path.as_str() == "README.md"));
        assert!(status
            .changed_paths
            .iter()
            .any(|path| path.as_str() == "README.md"));

        // The unstaged delta is reachable: staging again clears the worktree
        // slot while the staged slot stays set.
        let restaged = workspace.git_stage("README.md").expect("restage");
        let file = restaged
            .files
            .iter()
            .find(|file| file.path.as_str() == "README.md")
            .expect("README.md in files");
        assert!(file.staged);
        assert!(!file.worktree, "the unstaged delta has been staged");
    }

    #[test]
    fn git_status_separates_staged_only_and_untracked_files() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        fs::write(fixture.root.join("src/untracked.rs"), "fn new() {}\n").expect("untracked");
        let workspace = fixture.workspace();

        fs::write(fixture.root.join("README.md"), "# Project\nstaged only\n").expect("staged edit");
        let status = workspace.git_stage("README.md").expect("stage");
        assert_eq!(status.files.len(), 2, "{:?}", status.files);

        let file = |path: &str| {
            status
                .files
                .iter()
                .find(|file| file.path.as_str() == path)
                .cloned()
        };
        let readme = file("README.md").expect("README.md");
        assert!(readme.staged);
        assert!(!readme.worktree, "a fully staged file has no worktree side");
        let untracked = file("src/untracked.rs").expect("untracked file");
        assert!(!untracked.staged, "untracked files are not staged");
        assert!(untracked.worktree, "untracked files are worktree-only");
        assert_eq!(
            status
                .staged_paths
                .iter()
                .map(WorkspacePath::as_str)
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert!(status
            .changed_paths
            .iter()
            .any(|path| path.as_str() == "src/untracked.rs"));
    }

    #[test]
    fn daily_git_workspace_surface_covers_the_panel_commands() {
        let fixture = Fixture::new();
        init_repo_with_fixture_commit(&fixture.root);
        let workspace = fixture.workspace();
        let main = workspace
            .git_status()
            .expect("status")
            .branch
            .expect("checked-out branch");

        // Branches: list, create + checkout, log, show.
        let branches = workspace.git_branches().expect("branches");
        assert_eq!(branches.branches.len(), 1);
        assert_eq!(branches.branches[0].name, main);
        assert!(branches.branches[0].current);

        let created = workspace
            .git_create_branch("feature/git", true)
            .expect("create branch");
        assert_eq!(created.branch.as_deref(), Some("feature/git"));
        let branches = workspace.git_branches().expect("branches");
        assert_eq!(
            branches
                .branches
                .iter()
                .map(|branch| (branch.name.as_str(), branch.current))
                .collect::<Vec<_>>(),
            vec![("feature/git", true), (main.as_str(), false)]
        );

        let log = workspace.git_log(10, None).expect("log");
        assert_eq!(log.commits.len(), 1);
        assert_eq!(log.commits[0].summary, "init");
        assert_eq!(log.commits[0].sha.len(), 40);
        let detail = workspace
            .git_show_commit(&log.commits[0].sha)
            .expect("show commit");
        assert_eq!(detail.sha, log.commits[0].sha);
        assert_eq!(detail.message.trim(), "init");
        assert!(
            detail.unified_diff.contains("README.md"),
            "{}",
            detail.unified_diff
        );
        assert!(
            workspace
                .git_log(10, Some("README.md"))
                .expect("log path")
                .commits
                .len()
                == 1
        );

        // Discard one path (both sides) and delete an untracked file.
        fs::write(fixture.root.join("README.md"), "# Project\nedited\n").expect("edit");
        workspace.git_stage("README.md").expect("stage");
        fs::write(fixture.root.join("README.md"), "# Project\nedited again\n").expect("edit");
        let discarded = workspace.git_discard("README.md").expect("discard");
        assert!(discarded.files.is_empty(), "{:?}", discarded.files);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md"))
                .expect("read")
                .replace("\r\n", "\n"),
            "# Project\n"
        );
        fs::write(fixture.root.join("untracked.txt"), "temporary\n").expect("untracked");
        assert!(workspace
            .git_stage_all()
            .expect("stage all")
            .staged_paths
            .iter()
            .any(|path| path.as_str() == "untracked.txt"));
        assert!(workspace
            .git_unstage_all()
            .expect("unstage all")
            .staged_paths
            .is_empty());
        workspace
            .git_discard("untracked.txt")
            .expect("discard untracked");
        assert!(!fixture.root.join("untracked.txt").exists());

        // Stash: save, list, apply (keeps the entry), drop.
        fs::write(fixture.root.join("README.md"), "# Project\nparked\n").expect("parked edit");
        let stashed = workspace
            .git_stash_save(Some("park it"))
            .expect("stash save");
        assert!(stashed.files.is_empty(), "{:?}", stashed.files);
        let stashes = workspace.git_stash_list().expect("stash list");
        assert_eq!(stashes.stashes.len(), 1);
        assert_eq!(stashes.stashes[0].index, 0);
        assert!(stashes.stashes[0].message.contains("park it"));
        let applied = workspace.git_stash_apply(0).expect("stash apply");
        assert!(applied
            .files
            .iter()
            .any(|file| file.path.as_str() == "README.md" && file.worktree));
        assert_eq!(workspace.git_stash_list().expect("list").stashes.len(), 1);
        workspace.git_stash_drop(0).expect("stash drop");
        assert!(workspace.git_stash_list().expect("list").stashes.is_empty());
        workspace
            .git_discard("README.md")
            .expect("clean after stash");

        // Commit on the feature branch.
        fs::write(fixture.root.join("README.md"), "# Project\nfeature\n").expect("feature edit");
        workspace.git_stage("README.md").expect("stage feature");
        workspace
            .git_commit("feature edit")
            .expect("feature commit");

        // Diverge on the main branch.
        let switched = workspace.git_switch_branch(&main).expect("switch main");
        assert_eq!(
            switched.branch.as_deref(),
            Some(main.as_str()),
            "switch must move HEAD to main"
        );
        fs::write(fixture.root.join("README.md"), "# Project\nmain\n").expect("main edit");
        workspace.git_stage("README.md").expect("stage main");
        workspace.git_commit("main edit").expect("main commit");
        assert_eq!(
            workspace.git_status().expect("status").branch.as_deref(),
            Some(main.as_str())
        );
        let feature_status = workspace.git_status().expect("status");
        assert!(
            feature_status.files.is_empty(),
            "the main edit must be committed clean: {:?}",
            feature_status.files
        );
        assert_eq!(
            workspace.git_log(10, None).expect("log").commits.len(),
            2,
            "main sees init + the main edit; the feature commit stays off-branch"
        );

        // Merge reports the conflict as data, not an opaque error.
        let merged = workspace.git_merge("feature/git").expect("merge");
        assert_eq!(
            merged
                .conflicts
                .iter()
                .map(|path| path.as_str())
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert!(merged.files.is_empty(), "{:?}", merged.files);

        let resolved = workspace
            .git_resolve_conflict("README.md", GitConflictSideDto::Ours)
            .expect("resolve ours");
        assert!(resolved.conflicts.is_empty());
        // Keeping our side leaves the tree identical to HEAD, so no row is
        // staged — but the merge state is still committed below.
        assert!(resolved.files.is_empty(), "{:?}", resolved.files);
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md"))
                .expect("read")
                .replace("\r\n", "\n"),
            "# Project\nmain\n"
        );
        workspace
            .git_commit("merge feature/git")
            .expect("merge commit");
        let clean = workspace.git_status().expect("status");
        assert!(clean.conflicts.is_empty());
        assert!(clean.files.is_empty(), "{:?}", clean.files);

        // The feature branch is merged now, so the safe delete succeeds.
        workspace
            .git_delete_branch("feature/git")
            .expect("delete merged branch");

        // Network commands fail with a typed, readable error and no remote.
        let push = workspace.git_network().push().expect_err("no remote");
        assert_eq!(push.code, "git_error", "{push:?}");
        assert!(push.message.contains("no git remote"), "{push:?}");
    }

    #[test]
    fn git_timeout_maps_to_the_typed_network_timeout_code() {
        let error = git_error(skarn_git::GitError::Timeout {
            operation: "fetch",
            seconds: 180,
            detail: "remote did not answer".into(),
        });
        assert_eq!(error.code, "network_timeout");
        assert!(error.message.contains("timed out"), "{error:?}");
    }

    #[test]
    fn git_network_handle_is_typed_outside_a_repository() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        assert_eq!(
            workspace.git_network().fetch().unwrap_err().code,
            "not_a_git_repo"
        );
    }

    #[test]
    fn git_is_empty_without_a_repository() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let status = workspace.git_status().expect("status");
        assert!(status.branch.is_none());
        assert!(status.changed_paths.is_empty());
        assert!(status.staged_paths.is_empty());
        assert!(status.files.is_empty());
        assert_eq!(
            workspace.git_diff("README.md").unwrap_err().code,
            "not_a_git_repo"
        );
        assert_eq!(
            workspace.git_stage("README.md").unwrap_err().code,
            "not_a_git_repo"
        );
        assert_eq!(
            workspace.git_commit("message").unwrap_err().code,
            "not_a_git_repo"
        );
    }

    #[test]
    fn refresh_reloads_a_clean_buffer_once_and_keeps_its_identity() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        let selection = Selection {
            anchor: position(0, 0),
            active: position(0, 4),
            version: 1,
        };
        workspace
            .set_selection(&buffer.buffer_id, selection.clone())
            .expect("selection");
        fs::write(fixture.root.join("README.md"), "# Changed on disk\n").expect("external write");

        let outcome = workspace.refresh_clean_buffers();
        assert_eq!(outcome.updated.len(), 1, "{outcome:#?}");
        assert!(outcome.dirty.is_empty(), "{outcome:#?}");
        assert!(outcome.skipped.is_empty(), "{outcome:#?}");
        let snapshot = &outcome.updated[0];
        assert_eq!(snapshot.buffer_id, buffer.buffer_id);
        assert_eq!(snapshot.path.as_str(), "README.md");
        assert_eq!(snapshot.language, "markdown");
        assert_eq!(snapshot.text, "# Changed on disk\n");
        assert_eq!(
            snapshot.version, 2,
            "a reload bumps the version exactly once"
        );
        assert!(!snapshot.dirty);
        assert_eq!(
            snapshot.selection,
            Some(selection),
            "selection is preserved"
        );

        let stored = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(stored.text, "# Changed on disk\n");
        assert_eq!(stored.version, 2);

        // Nothing changed since the reload: no second bump, no snapshot.
        let again = workspace.refresh_clean_buffers();
        assert!(again.updated.is_empty(), "{again:#?}");
        assert_eq!(workspace.buffer(&buffer.buffer_id).unwrap().version, 2);
    }

    #[test]
    fn refresh_leaves_a_dirty_buffer_alone_and_reports_a_conflict() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert_eq!(
            outcome
                .dirty
                .iter()
                .map(WorkspacePath::as_str)
                .collect::<Vec<_>>(),
            vec!["README.md"]
        );
        assert_eq!(outcome.conflicts.len(), 1, "{outcome:#?}");
        assert_eq!(outcome.conflicts[0].buffer_id, buffer.buffer_id);
        assert_eq!(outcome.conflicts[0].path.as_str(), "README.md");
        assert!(outcome.skipped.is_empty(), "{outcome:#?}");
        let stored = workspace.buffer(&buffer.buffer_id).expect("buffer");
        assert_eq!(stored.text, "# Local\n", "unsaved local edits survive");
        assert_eq!(stored.version, 2, "a dirty buffer is not reloaded");
        assert!(stored.dirty);
        assert!(
            workspace.conflict_for(&buffer.buffer_id).is_some(),
            "the conflict is tracked in memory"
        );
    }

    #[test]
    fn refresh_does_not_flag_a_dirty_buffer_whose_disk_baseline_is_unchanged() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert!(outcome.conflicts.is_empty(), "{outcome:#?}");
        assert_eq!(outcome.dirty.len(), 1, "{outcome:#?}");
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            workspace.buffer(&buffer.buffer_id).unwrap().text,
            "# Local\n"
        );
    }

    #[test]
    fn reload_from_disk_discards_the_conflict_and_bumps_the_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let reloaded = workspace
            .reload_buffer_from_disk(&buffer.buffer_id)
            .expect("reload");
        assert_eq!(reloaded.text, "# Workflow won\n");
        assert_eq!(reloaded.version, 3);
        assert!(!reloaded.dirty);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Workflow won\n",
            "reload never writes the discarded local text to disk"
        );
        assert_eq!(
            workspace
                .reload_buffer_from_disk(&buffer.buffer_id)
                .unwrap_err()
                .code,
            "no_buffer_conflict",
            "a second reload cannot discard edits after the decision"
        );
    }

    #[test]
    fn keep_edits_clears_the_conflict_and_preserves_text_and_version() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let kept = workspace
            .keep_buffer_edits(&buffer.buffer_id)
            .expect("keep edits");
        assert_eq!(kept.text, "# Local\n", "local text survives");
        assert_eq!(kept.version, 2, "keep does not bump the version");
        assert!(kept.dirty);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Workflow won\n",
            "keep never overwrites the disk"
        );
        assert_eq!(
            workspace
                .keep_buffer_edits(&buffer.buffer_id)
                .unwrap_err()
                .code,
            "no_buffer_conflict"
        );
        assert!(
            workspace.refresh_clean_buffers().conflicts.is_empty(),
            "the acknowledged disk text must not raise the same conflict again"
        );
        fs::write(
            fixture.root.join("README.md"),
            "# Another external change\n",
        )
        .unwrap();
        assert_eq!(workspace.refresh_clean_buffers().conflicts.len(), 1);
    }

    #[test]
    fn refresh_does_not_replace_a_buffer_saved_during_the_read() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let id = workspace.open_file("README.md").unwrap().buffer_id;
        workspace
            .apply_change(&id, 1, &[change(position(0, 0), position(0, 9), "# Local")])
            .unwrap();
        let file = fixture.root.join("README.md");
        fs::write(&file, "# External\n").unwrap();
        let outcome = workspace.refresh_with_reader(|path, rel| {
            let stale = Workspace::read_editor_text(path, rel)?;
            workspace.save_buffer(&id)?;
            Ok(stale)
        });
        assert!(outcome.updated.is_empty());
        assert_eq!(workspace.buffer(&id).unwrap().text, "# Local\n");
        assert_eq!(fs::read_to_string(file).unwrap(), "# Local\n");
        assert!(workspace.refresh_clean_buffers().updated.is_empty());
    }

    #[test]
    fn reload_never_discards_an_edit_made_while_the_disk_read_is_in_flight() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").unwrap();
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .unwrap();
        fs::write(fixture.root.join("README.md"), "# External\n").unwrap();
        workspace.refresh_clean_buffers();
        let error = workspace
            .reload_buffer_with_reader(&buffer.buffer_id, |path, relative| {
                let text = Workspace::read_editor_text(path, relative)?;
                workspace.apply_change(
                    &buffer.buffer_id,
                    2,
                    &[change(position(0, 0), position(0, 7), "# New local")],
                )?;
                Ok(text)
            })
            .unwrap_err();
        assert_eq!(error.code, "stale_buffer_version");
        assert_eq!(
            workspace.buffer(&buffer.buffer_id).unwrap().text,
            "# New local\n"
        );
        assert!(workspace.conflict_for(&buffer.buffer_id).is_some());
    }

    #[test]
    fn save_after_a_conflict_clears_the_marker_and_writes_local_text() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        workspace
            .apply_change(
                &buffer.buffer_id,
                1,
                &[change(position(0, 0), position(0, 9), "# Local")],
            )
            .expect("local edit");
        fs::write(fixture.root.join("README.md"), "# Workflow won\n").expect("external write");
        workspace.refresh_clean_buffers();

        let saved = workspace.save_buffer(&buffer.buffer_id).expect("save");
        assert_eq!(saved.text, "# Local\n");
        assert!(!saved.dirty);
        let cleared = workspace
            .take_conflict(&buffer.buffer_id)
            .expect("save leaves the marker for the command layer to clear");
        assert_eq!(cleared.buffer_id, buffer.buffer_id);
        assert!(workspace.conflict_for(&buffer.buffer_id).is_none());
        assert_eq!(
            fs::read_to_string(fixture.root.join("README.md")).unwrap(),
            "# Local\n",
        );
    }

    #[test]
    fn refresh_keeps_a_tab_whose_file_was_deleted() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let buffer = workspace.open_file("README.md").expect("open");
        fs::remove_file(fixture.root.join("README.md")).expect("delete");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        assert!(outcome.dirty.is_empty(), "{outcome:#?}");
        assert_eq!(outcome.skipped.len(), 1, "{outcome:#?}");
        let skipped = &outcome.skipped[0];
        assert_eq!(skipped.path.as_str(), "README.md");
        assert_eq!(skipped.code, "file_missing");
        assert!(skipped.message.contains("no longer exists"), "{skipped:#?}");
        let stored = workspace.buffer(&buffer.buffer_id).expect("tab stays open");
        assert_eq!(stored.text, "# Project\n");
        assert_eq!(stored.version, 1);
        assert_eq!(workspace.buffers().len(), 1);
    }

    #[test]
    fn refresh_skips_binary_and_oversized_files_with_a_reason() {
        let fixture = Fixture::new();
        let workspace = fixture.workspace();
        let readme = workspace.open_file("README.md").expect("open readme");
        let main = workspace.open_file("src/main.rs").expect("open main");
        fs::write(fixture.root.join("README.md"), [0xff_u8, 0xfe]).expect("invalid utf8");
        fs::File::create(fixture.root.join("src/main.rs"))
            .expect("large file")
            .set_len(MAX_FILE_BYTES + 1)
            .expect("resize");

        let outcome = workspace.refresh_clean_buffers();
        assert!(outcome.updated.is_empty(), "{outcome:#?}");
        let codes: Vec<_> = outcome
            .skipped
            .iter()
            .map(|skipped| (skipped.path.as_str(), skipped.code))
            .collect();
        assert_eq!(
            codes,
            vec![
                ("README.md", "binary_file"),
                ("src/main.rs", "file_too_large"),
            ]
        );
        // Both tabs stay open with their last known text.
        assert_eq!(
            workspace.buffer(&readme.buffer_id).unwrap().text,
            "# Project\n"
        );
        assert_eq!(
            workspace.buffer(&main.buffer_id).unwrap().text,
            "fn main() {\n    let needle = 1;\n}\n"
        );
    }
}
