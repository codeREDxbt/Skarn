use skarn_protocol::SessionId;

use crate::explorer_pane::collect_workspace_files;
use crate::runtime_bridge::{BottomDockTab, ComposerWorkMode, RuntimeBridge, TranscriptViewMode};
use crate::theme::ThemeVariant;
use crate::ui::StudioIcon;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PaletteCategory {
    Session,
    Workspace,
    File,
    Theme,
    ViewMode,
    Panel,
    Workflow,
}

impl PaletteCategory {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Session => "SESSION",
            Self::Workspace => "WORKSPACE",
            Self::File => "FILE",
            Self::Theme => "THEME",
            Self::ViewMode => "VIEW",
            Self::Panel => "PANEL",
            Self::Workflow => "WORKFLOW",
        }
    }

    pub const fn icon(self) -> StudioIcon {
        match self {
            Self::Session => StudioIcon::Spark,
            Self::Workspace => StudioIcon::Folder,
            Self::File => StudioIcon::File,
            Self::Theme => StudioIcon::Monitor,
            Self::ViewMode => StudioIcon::Code,
            Self::Panel => StudioIcon::Sidebar,
            Self::Workflow => StudioIcon::Workflow,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum PaletteAction {
    NewSession,
    SwitchSession(SessionId),
    ToggleWorkMode,
    OpenFolderDialog,
    OpenFolderAt(String),
    CloseProject,
    OpenFile(String),
    SetTheme(ThemeVariant),
    SetViewMode(TranscriptViewMode),
    ToggleSidebar,
    ToggleInspector,
    ToggleTerminal,
    OpenDecisions,
    OpenWorkflows,
    ToggleLiveBrowser,
    ToggleAgentDock,
    ToggleFrameTimingHud,
    OpenPeerWindow,
    OpenSettings,
    SelectWorkflow(String),
}

#[derive(Clone, Debug)]
pub struct PaletteItem {
    pub category: PaletteCategory,
    pub title: String,
    pub subtitle: Option<String>,
    pub shortcut: Option<&'static str>,
    pub active: bool,
    pub action: PaletteAction,
    priority: i32,
}

/// Fast case-insensitive fuzzy scorer (exact > prefix > word-boundary > substring > subsequence).
pub fn fuzzy_score(query: &str, candidate: &str) -> Option<i32> {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return Some(0);
    }
    let c = candidate.to_ascii_lowercase();
    if c == q {
        return Some(1000);
    }
    if let Some(pos) = c.find(&q) {
        let bonus = if pos == 0 {
            300
        } else if c
            .as_bytes()
            .get(pos - 1)
            .is_some_and(|b| matches!(b, b' ' | b'/' | b'\\' | b'_' | b'-' | b':'))
        {
            220
        } else {
            100
        };
        return Some(bonus + (200 - (pos.min(180) as i32)) - (c.len().min(80) as i32));
    }

    // Subsequence match
    let mut score = 0i32;
    let mut last_idx: Option<usize> = None;
    let mut search_from = 0usize;
    let c_chars: Vec<char> = c.chars().collect();
    for qc in q.chars() {
        let mut found = None;
        for (i, &cc) in c_chars.iter().enumerate().skip(search_from) {
            if cc == qc {
                found = Some(i);
                break;
            }
        }
        let idx = found?;
        score += 10;
        if let Some(prev) = last_idx {
            if idx == prev + 1 {
                score += 18;
            } else {
                score -= ((idx - prev).min(8)) as i32;
            }
        } else if idx == 0 {
            score += 20;
        }
        if idx > 0 && matches!(c_chars[idx - 1], ' ' | '/' | '\\' | '_' | '-' | ':') {
            score += 12;
        }
        last_idx = Some(idx);
        search_from = idx + 1;
    }
    Some(score)
}

/// Filter and rank unified command palette items for `query`.
pub fn filter_palette_items(items: Vec<PaletteItem>, query: &str) -> Vec<PaletteItem> {
    let q = query.trim();
    if q.is_empty() {
        let mut ordered = items;
        ordered.sort_by(|a, b| {
            b.priority
                .cmp(&a.priority)
                .then_with(|| a.title.cmp(&b.title))
        });
        ordered.truncate(60);
        return ordered;
    }
    let mut scored: Vec<(i32, PaletteItem)> = items
        .into_iter()
        .filter_map(|item| {
            let title_score = fuzzy_score(q, &item.title);
            let sub_score = item
                .subtitle
                .as_deref()
                .and_then(|s| fuzzy_score(q, s))
                .map(|s| s - 20);
            let cat_score = fuzzy_score(q, item.category.label()).map(|s| s - 60);
            let best = [title_score, sub_score, cat_score]
                .into_iter()
                .flatten()
                .max()?;
            Some((best + item.priority / 4, item))
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
    scored.into_iter().take(60).map(|(_, item)| item).collect()
}

/// Collect the complete set of palette items from `RuntimeBridge`.
#[allow(dead_code)]
pub fn collect_palette_items(bridge: &RuntimeBridge, in_editor: bool) -> Vec<PaletteItem> {
    let mut items = collect_palette_items_without_files(bridge, in_editor);
    items.extend(collect_workspace_file_palette_items(bridge));
    items
}

pub(super) fn collect_workspace_file_palette_items(bridge: &RuntimeBridge) -> Vec<PaletteItem> {
    let mut items = Vec::new();
    // 7. Workspace Files (prioritize source/config/markdown above binary assets)
    if let Some(root) = bridge.file_tree.root.as_ref() {
        let mut files = collect_workspace_files(root);
        files.sort_by(|a, b| {
            let da = skarn_fs::fuzzy::display_path(&a.0);
            let db = skarn_fs::fuzzy::display_path(&b.0);
            crate::explorer_pane::quick_open_file_priority(&da)
                .cmp(&crate::explorer_pane::quick_open_file_priority(&db))
                .then_with(|| da.cmp(&db))
        });
        for (path, dir_tag) in files.into_iter().take(250) {
            let rel = skarn_fs::fuzzy::display_path(&path);
            let leaf = rel
                .rsplit_once('/')
                .map(|(_, f)| f.to_string())
                .unwrap_or_else(|| rel.clone());
            let is_bin = crate::explorer_pane::is_binary_asset_path(&rel);
            items.push(PaletteItem {
                category: PaletteCategory::File,
                title: leaf,
                subtitle: (!dir_tag.is_empty()).then_some(dir_tag),
                shortcut: None,
                active: false,
                action: PaletteAction::OpenFile(rel),
                priority: if is_bin { 2 } else { 10 },
            });
        }
    }
    items
}

pub(super) fn collect_palette_items_without_files(
    bridge: &RuntimeBridge,
    in_editor: bool,
) -> Vec<PaletteItem> {
    let mut items = Vec::new();

    // 1. Sessions
    items.push(PaletteItem {
        category: PaletteCategory::Session,
        title: "New Agent Session".into(),
        subtitle: Some("Start a fresh conversation thread".into()),
        shortcut: Some("Ctrl+N"),
        active: false,
        action: PaletteAction::NewSession,
        priority: 120,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Session,
        title: match bridge.work_mode {
            ComposerWorkMode::Build => "Switch to Plan Mode".into(),
            ComposerWorkMode::Plan => "Switch to Build Mode".into(),
        },
        subtitle: Some("Toggle read-only planning vs implementation".into()),
        shortcut: Some("Shift+Tab"),
        active: bridge.work_mode == ComposerWorkMode::Plan,
        action: PaletteAction::ToggleWorkMode,
        priority: 115,
    });

    for group in bridge.project_groups() {
        for row in group.sessions {
            let is_active = bridge.active_session_id.as_ref() == Some(&row.session_id);
            items.push(PaletteItem {
                category: PaletteCategory::Session,
                title: row.title,
                subtitle: Some(group.label.clone()),
                shortcut: None,
                active: is_active,
                action: PaletteAction::SwitchSession(row.session_id),
                priority: if is_active { 65 } else { 60 },
            });
        }
    }

    // 2. Workspaces
    items.push(PaletteItem {
        category: PaletteCategory::Workspace,
        title: "Open Folder…".into(),
        subtitle: Some("Open a project directory in Skarn".into()),
        shortcut: None,
        active: false,
        action: PaletteAction::OpenFolderDialog,
        priority: 100,
    });
    if bridge.workspace_root().is_some() {
        items.push(PaletteItem {
            category: PaletteCategory::Workspace,
            title: "Close Project".into(),
            subtitle: Some(bridge.workspace_display_name()),
            shortcut: None,
            active: false,
            action: PaletteAction::CloseProject,
            priority: 85,
        });
    }
    for proj in &bridge.bootstrap.recent_projects {
        items.push(PaletteItem {
            category: PaletteCategory::Workspace,
            title: format!("Open Workspace: {}", proj.name),
            subtitle: Some(proj.path.clone()),
            shortcut: None,
            active: bridge.workspace_root() == Some(proj.path.as_str()),
            action: PaletteAction::OpenFolderAt(proj.path.clone()),
            priority: 55,
        });
    }

    // 3. Themes
    for variant in ThemeVariant::ALL {
        items.push(PaletteItem {
            category: PaletteCategory::Theme,
            title: format!("Theme: {}", variant.label()),
            subtitle: Some("Apply mineral color palette across all windows".into()),
            shortcut: None,
            active: bridge.theme_variant == variant,
            action: PaletteAction::SetTheme(variant),
            priority: 90,
        });
    }

    // 4. Transcript View Modes
    for mode in TranscriptViewMode::ALL {
        items.push(PaletteItem {
            category: PaletteCategory::ViewMode,
            title: format!("View Mode: {}", mode.label()),
            subtitle: Some("Change transcript density".into()),
            shortcut: Some("Ctrl+O"),
            active: bridge.view_mode == mode,
            action: PaletteAction::SetViewMode(mode),
            priority: 88,
        });
    }

    // 5. Toggle Panels & Peer Window
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: if in_editor {
            "Toggle Explorer Sidebar".into()
        } else {
            "Toggle Sessions Sidebar".into()
        },
        subtitle: None,
        shortcut: Some("Ctrl+B"),
        active: if in_editor {
            bridge.editor_left_sidebar_open
        } else {
            bridge.sidebar_open
        },
        action: PaletteAction::ToggleSidebar,
        priority: 95,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Toggle Inspector / Changes".into(),
        subtitle: Some("Inspect git diff and modified files".into()),
        shortcut: None,
        active: if in_editor {
            bridge.editor_left_sidebar_open
                && bridge.editor_left_tab == crate::runtime_bridge::EditorLeftTab::Changes
        } else {
            bridge.agents_changes_open
        },
        action: PaletteAction::ToggleInspector,
        priority: 94,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Toggle Terminal".into(),
        subtitle: Some("Integrated PTY shell dock".into()),
        shortcut: Some("Ctrl+`"),
        active: if in_editor {
            bridge.bottom_dock_open && bridge.bottom_dock_tab == BottomDockTab::Terminal
        } else {
            bridge.inspector_open
                && bridge.inspector_tab == crate::runtime_bridge::InspectorTab::Terminal
        },
        action: PaletteAction::ToggleTerminal,
        priority: 93,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Open Decisions Ledger".into(),
        subtitle: Some("Scoped grants & decision traces".into()),
        shortcut: None,
        active: if in_editor {
            bridge.bottom_dock_open && bridge.bottom_dock_tab == BottomDockTab::Decisions
        } else {
            bridge.inspector_open
                && !bridge.inspector_overview_mode
                && bridge.inspector_tab == crate::runtime_bridge::InspectorTab::Decisions
        },
        action: PaletteAction::OpenDecisions,
        priority: 82,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Open Workflows Panel".into(),
        subtitle: Some("Multi-step workflow runs & approvals".into()),
        shortcut: None,
        active: if in_editor {
            bridge.bottom_dock_open && bridge.bottom_dock_tab == BottomDockTab::Workflows
        } else {
            bridge.inspector_open
                && !bridge.inspector_overview_mode
                && bridge.inspector_tab == crate::runtime_bridge::InspectorTab::Workflows
        },
        action: PaletteAction::OpenWorkflows,
        priority: 81,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Toggle Live Browser".into(),
        subtitle: Some("On-demand embedded preview surface".into()),
        shortcut: Some("Ctrl+Shift+L"),
        active: bridge.live_browser_open,
        action: PaletteAction::ToggleLiveBrowser,
        priority: 80,
    });
    if in_editor {
        items.push(PaletteItem {
            category: PaletteCategory::Panel,
            title: "Toggle Agent Dock".into(),
            subtitle: Some("Show or hide the inline right Agent panel".into()),
            shortcut: Some("Ctrl+Shift+A"),
            active: bridge.editor_right_dock_open,
            action: PaletteAction::ToggleAgentDock,
            priority: 92,
        });
    }
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: if in_editor {
            "Open Agents Window".into()
        } else {
            "Open Code Editor Window".into()
        },
        subtitle: Some("Switch to peer window sharing this runtime".into()),
        shortcut: None,
        active: false,
        action: PaletteAction::OpenPeerWindow,
        priority: 91,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Toggle Frame Timing HUD".into(),
        subtitle: Some("Show rolling avg/p99 frame time vs 8.33ms (120 FPS) budget".into()),
        shortcut: None,
        active: bridge.frame_timing_hud_visible,
        action: PaletteAction::ToggleFrameTimingHud,
        priority: 75,
    });
    items.push(PaletteItem {
        category: PaletteCategory::Panel,
        title: "Open Settings".into(),
        subtitle: Some("Providers, appearance, privacy & updates".into()),
        shortcut: Some("Ctrl+,"),
        active: bridge.settings_open,
        action: PaletteAction::OpenSettings,
        priority: 89,
    });

    // 6. Workflows
    for run in &bridge.workflow_runs {
        items.push(PaletteItem {
            category: PaletteCategory::Workflow,
            title: format!("Workflow: {}", run.name),
            subtitle: Some(crate::workflows_pane::workflow_status_label(run.status).to_string()),
            shortcut: None,
            active: bridge.active_workflow_run_id.as_deref() == Some(run.run_id.as_str()),
            action: PaletteAction::SelectWorkflow(run.run_id.clone()),
            priority: 50,
        });
    }

    items
}
