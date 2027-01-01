#[cfg(test)]
mod cases {
    use super::super::group_git_entries;
    use std::path::PathBuf;

    #[test]
    fn group_git_entries_splits_staged_worktree_and_untracked() {
        let entries = vec![
            skarn_git::FileStatus {
                path: PathBuf::from("src/a.rs"),
                abs_path: PathBuf::from("/repo/src/a.rs"),
                staged: skarn_git::Slot::Modified,
                worktree: skarn_git::Slot::Unmodified,
            },
            skarn_git::FileStatus {
                path: PathBuf::from("src/b.rs"),
                abs_path: PathBuf::from("/repo/src/b.rs"),
                staged: skarn_git::Slot::Modified,
                worktree: skarn_git::Slot::Modified,
            },
            skarn_git::FileStatus {
                path: PathBuf::from("src/new.rs"),
                abs_path: PathBuf::from("/repo/src/new.rs"),
                staged: skarn_git::Slot::Unmodified,
                worktree: skarn_git::Slot::New,
            },
        ];

        let grouped = group_git_entries(&entries);
        assert_eq!(grouped.staged.len(), 2);
        assert_eq!(grouped.worktree.len(), 1);
        assert_eq!(grouped.untracked.len(), 1);
        assert_eq!(grouped.untracked[0].1, 'U');
    }
}
