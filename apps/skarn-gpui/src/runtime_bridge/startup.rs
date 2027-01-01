use super::*;

/// Active tab inside the Settings workstation modal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum SettingsTab {
    #[default]
    Providers,
    Workspace,
    Appearance,
    Updates,
}

/// Preferred initial window(s) for `skarn-gpui` (`gpui-preferences.json` & CLI flags).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StartupSurface {
    #[default]
    Agents,
    Editor,
    Both,
}

impl StartupSurface {
    pub const ALL: [Self; 3] = [Self::Agents, Self::Editor, Self::Both];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Agents => "agents",
            Self::Editor => "editor",
            Self::Both => "both",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Agents => "Agent only",
            Self::Editor => "Editor only",
            Self::Both => "Both",
        }
    }

    pub const fn subtitle(self) -> &'static str {
        match self {
            Self::Agents => "Standalone Agents chat without spawning the Code Editor",
            Self::Editor => "Code Editor workspace without the inline Agent dock",
            Self::Both => "Open both Agents and Editor peer windows together",
        }
    }

    pub fn from_key(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "agents" | "agent_only" | "agents_standalone" => Some(Self::Agents),
            "editor" | "editor_only" | "editor_split" => Some(Self::Editor),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    pub const fn to_startup_mode(self) -> StartupMode {
        match self {
            Self::Agents => StartupMode::AgentsStandalone,
            Self::Editor => StartupMode::EditorOnly,
            Self::Both => StartupMode::Both,
        }
    }

    pub fn from_startup_mode(mode: StartupMode, last_active_surface: &str) -> Self {
        match mode {
            StartupMode::AgentsStandalone => Self::Agents,
            StartupMode::EditorOnly | StartupMode::EditorSplit => Self::Editor,
            StartupMode::Both => Self::Both,
            StartupMode::RestoreLast => match AppSurface::from_persisted(last_active_surface) {
                AppSurface::Editor => Self::Editor,
                AppSurface::Agents => Self::Agents,
            },
        }
    }

    /// Resolve initial `editor_right_dock_open` for app boot. Explicit
    /// `StartupMode::EditorOnly` starts with the inline Agent dock closed so
    /// the editor workspace opens clean while staying manually toggleable.
    pub const fn resolve_initial_editor_right_dock_open(
        surface: Self,
        mode: StartupMode,
        saved_editor_right_dock_open: bool,
    ) -> bool {
        if matches!((surface, mode), (Self::Editor, StartupMode::EditorOnly)) {
            false
        } else {
            saved_editor_right_dock_open
        }
    }

    /// Parse explicit `--agents`, `--editor`, or `--both` CLI overrides.
    pub fn from_cli_args(args: impl IntoIterator<Item = String>) -> Option<Self> {
        Self::parse_cli_args(args).0
    }

    /// Parse explicit surface flags (`--agents`, `--editor`, `--both`) and an
    /// optional positional workspace path (e.g. from `Exec=skarn %F`).
    /// Existing directories open directly; existing files resolve to their
    /// parent directory; invalid or nonexistent paths are ignored safely.
    pub fn parse_cli_args(
        args: impl IntoIterator<Item = String>,
    ) -> (Option<Self>, Option<String>) {
        let mut chosen = None;
        let mut workspace_path = None;
        let mut after_double_dash = false;
        for arg in args {
            if !after_double_dash {
                match arg.as_str() {
                    "--agents" => {
                        chosen = Some(Self::Agents);
                        continue;
                    }
                    "--editor" => {
                        chosen = Some(Self::Editor);
                        continue;
                    }
                    "--both" => {
                        chosen = Some(Self::Both);
                        continue;
                    }
                    "--" => {
                        after_double_dash = true;
                        continue;
                    }
                    s if s.starts_with('-') => continue,
                    _ => {}
                }
            }
            if workspace_path.is_none() {
                if let Some(resolved) = resolve_cli_workspace_path(Path::new(&arg)) {
                    workspace_path = Some(resolved);
                }
            }
        }
        (chosen, workspace_path)
    }
}

fn resolve_cli_workspace_path(path: &Path) -> Option<String> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let meta = std::fs::metadata(path).ok()?;
    let target = if meta.is_dir() {
        path
    } else if meta.is_file() {
        path.parent().filter(|p| !p.as_os_str().is_empty())?
    } else {
        return None;
    };
    let canonical = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
    Some(skarn_fs::strip_verbatim_prefix(&canonical.to_string_lossy()).into_owned())
}

/// Explicit active workspace representation (`None` = `Scratch / No Project` mode).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct WorkspaceProject {
    pub root: String,
    pub name: String,
    pub branch: Option<String>,
    pub is_git_repo: bool,
}

/// Clean entry for the Workspace Switcher recent projects menu.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentWorkspaceEntry {
    pub path: String,
    pub name: String,
    pub is_active: bool,
    pub is_trusted: bool,
}

/// Collapsed read-only Q&A receipt preserved after a `QuestionCard` is answered or skipped.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AnsweredQuestionReceipt {
    pub question_id: String,
    pub header: Option<String>,
    pub question: String,
    pub answer: String,
    pub skipped: bool,
}

/// Test/host hook overriding the OS folder picker dialog.
pub type FolderPickerHook = Arc<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// Transcript display density (`Ctrl+O` cycles in Studio v3 order).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TranscriptViewMode {
    #[default]
    Normal,
    Thinking,
    Verbose,
    Summary,
}

impl TranscriptViewMode {
    pub const ALL: [Self; 4] = [Self::Normal, Self::Thinking, Self::Verbose, Self::Summary];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Thinking => "Thinking",
            Self::Verbose => "Verbose",
            Self::Summary => "Summary",
        }
    }

    pub const fn key(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Thinking => "thinking",
            Self::Verbose => "verbose",
            Self::Summary => "summary",
        }
    }

    pub fn from_key(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "thinking" => Self::Thinking,
            "verbose" => Self::Verbose,
            "summary" => Self::Summary,
            _ => Self::Normal,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Normal => Self::Thinking,
            Self::Thinking => Self::Verbose,
            Self::Verbose => Self::Summary,
            Self::Summary => Self::Normal,
        }
    }
}
