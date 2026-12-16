use skarn_protocol::{
    validate_external_url, validate_workspace_relative_path, ProtocolValidationError,
};
use std::path::{Path, PathBuf};

/// Workspace path guard used by the workspace adapter.
pub fn resolve_workspace_path(
    root: &Path,
    relative: &str,
) -> Result<PathBuf, ProtocolValidationError> {
    validate_workspace_relative_path(relative)?;
    let root = root
        .canonicalize()
        .map_err(|_| ProtocolValidationError::InvalidWorkspacePath)?;
    let candidate = root.join(relative);
    let canonical = candidate
        .canonicalize()
        .map_err(|_| ProtocolValidationError::InvalidWorkspacePath)?;
    if canonical.starts_with(&root) {
        Ok(canonical)
    } else {
        Err(ProtocolValidationError::InvalidWorkspacePath)
    }
}

/// External URL guard retained for link-opening commands.
pub fn validate_external(value: &str) -> Result<(), ProtocolValidationError> {
    validate_external_url(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn rejects_escape_and_accepts_existing_child() {
        let root = std::env::temp_dir().join(format!("skarn-shell-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).expect("mkdir");
        fs::write(root.join("src/main.rs"), "fn main() {}").expect("write");
        assert!(resolve_workspace_path(&root, "src/main.rs").is_ok());
        assert!(resolve_workspace_path(&root, "../secret").is_err());
        let _ = fs::remove_dir_all(root);
    }
}
