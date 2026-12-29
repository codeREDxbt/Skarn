//! Studio v3 Unified Command Palette (`Ctrl+K`).
//!
//! Works identically across both `AgentsWindow` and `EditorWindow`, sharing the
//! single `Entity<RuntimeBridge>`. Uses `StudioModal` + `StudioTextInput` with
//! matte surfaces, `1px` hairlines, monochrome `ui/icons.rs` SVGs, and
//! right-aligned `CommitMono` shortcut hints.
//!
//! Unified fuzzy search spans:
//! - Sessions (switch + New Session)
//! - Recent Workspaces / Open Folder / Close Project
//! - Workspace Files
//! - Themes (`Basalt Dark`, `Alabaster Daylight`, `Cordierite Galaxy`)
//! - View Modes (`Normal`, `Thinking`, `Verbose`, `Summary`)
//! - Toggle Panels (Inspector, Sidebar, Terminal, Decisions, Workflows, Live Browser, Agent Dock, Peer Window, Settings)
//! - Workflows

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    actions, div, prelude::*, px, uniform_list, App, Context, Entity, FocusHandle, Focusable,
    FontWeight, KeyBinding, PathPromptOptions, Render, ScrollStrategy, SharedString,
    UniformListScrollHandle, Window,
};
use skarn_protocol::SessionId;

use crate::explorer_pane::collect_workspace_files;
use crate::runtime_bridge::{
    BottomDockTab, ComposerWorkMode, RuntimeBridge, SettingsTab, TranscriptViewMode,
};
use crate::theme::{
    tabular_nums, StudioTheme, ThemeVariant, FONT_MONO, RADIUS_SM, SPACE_2, SPACE_3, TYPE_BADGE,
    TYPE_UI,
};
use crate::ui::{
    icon, StudioEmptyState, StudioIcon, StudioKeycap, StudioModal, StudioTextInput, ICON_MD,
    ICON_SM,
};
use crate::{open_or_focus_agents_window, open_or_focus_editor_window};

actions!(
    command_palette,
    [PaletteUp, PaletteDown, PaletteAccept, PaletteCancel]
);

pub fn register_command_palette_keybindings(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", PaletteUp, Some("CommandPaletteModal")),
        KeyBinding::new("down", PaletteDown, Some("CommandPaletteModal")),
        KeyBinding::new("enter", PaletteAccept, Some("CommandPaletteModal")),
        KeyBinding::new("escape", PaletteCancel, Some("CommandPaletteModal")),
    ]);
}

pub type PaletteDismissCallback = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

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

fn collect_workspace_file_palette_items(bridge: &RuntimeBridge) -> Vec<PaletteItem> {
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

fn collect_palette_items_without_files(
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

/// Fuzzy Unified Command Palette (`Ctrl+K`) modal shared by `AgentsWindow` and `EditorWindow`.
pub struct CommandPaletteModal {
    bridge: Entity<RuntimeBridge>,
    in_editor: bool,
    input: Entity<StudioTextInput>,
    query: String,
    selected_idx: usize,
    scroll_handle: UniformListScrollHandle,
    cached_tree_rev: std::cell::Cell<Option<u64>>,
    cached_file_items: std::cell::RefCell<Vec<PaletteItem>>,
    focus_handle: FocusHandle,
    on_dismiss: Option<PaletteDismissCallback>,
    last_observer_key: u64,
    last_theme_variant: crate::theme::ThemeVariant,
}

impl CommandPaletteModal {
    pub fn new(
        bridge: Entity<RuntimeBridge>,
        in_editor: bool,
        on_dismiss: Option<PaletteDismissCallback>,
        cx: &mut Context<Self>,
    ) -> Self {
        let t = bridge.read(cx).theme();
        let this_weak = cx.entity().downgrade();
        let input = cx.new(|cx| {
            StudioTextInput::new(
                "command-palette-input",
                "Type a command, session, file, theme, or workflow…",
                t,
                cx,
            )
            .with_monospace(true)
            .on_change({
                let weak = this_weak.clone();
                move |val, _, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.query = val.to_string();
                        m.selected_idx = 0;
                        cx.notify();
                    });
                }
            })
            .on_submit({
                let weak = this_weak.clone();
                move |_, window, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.accept_selected(window, cx);
                    });
                }
            })
            .on_cancel({
                let weak = this_weak.clone();
                move |window, cx| {
                    let _ = weak.update(cx, |m, cx| {
                        m.close_and_restore(window, cx);
                    });
                }
            })
        });

        let (initial_key, initial_theme_variant) = bridge.read_with(cx, |b, _| {
            (b.command_palette_observer_key(), b.theme_variant)
        });
        cx.observe(&bridge, |this, b, cx| {
            let (key, t) = b.read_with(cx, |br, _| (br.command_palette_observer_key(), br.theme()));
            if key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.input.update(cx, |inp, cx| inp.set_theme(t, cx));
            }
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            in_editor,
            input,
            query: String::new(),
            selected_idx: 0,
            scroll_handle: UniformListScrollHandle::new(),
            cached_tree_rev: std::cell::Cell::new(None),
            cached_file_items: std::cell::RefCell::new(Vec::new()),
            focus_handle: cx.focus_handle(),
            on_dismiss,
            last_observer_key: initial_key,
            last_theme_variant: initial_theme_variant,
        }
    }

    pub fn focus_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.query.clear();
        self.selected_idx = 0;
        self.input.update(cx, |inp, cx| {
            inp.set_value("", cx);
            inp.focus(window, cx);
        });
        cx.notify();
    }

    #[cfg(test)]
    pub fn set_query_for_test(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let q = query.into();
        self.query = q.clone();
        self.selected_idx = 0;
        self.input.update(cx, |inp, cx| inp.set_value(q, cx));
        cx.notify();
    }

    pub fn filtered_items(&self, cx: &App) -> Vec<PaletteItem> {
        let b = self.bridge.read(cx);
        let rev = b.file_tree_revision;
        if self.cached_tree_rev.get() != Some(rev) {
            *self.cached_file_items.borrow_mut() = collect_workspace_file_palette_items(b);
            self.cached_tree_rev.set(Some(rev));
        }
        let mut all = collect_palette_items_without_files(b, self.in_editor);
        all.extend(self.cached_file_items.borrow().iter().cloned());
        filter_palette_items(all, &self.query)
    }

    fn close_and_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.bridge.update(cx, |b, cx| b.close_command_palette(cx));
        if let Some(cb) = &self.on_dismiss {
            cb(window, cx);
        }
    }

    pub fn execute_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let in_editor = self.in_editor;
        let bridge_clone = self.bridge.clone();
        self.bridge.update(cx, |b, cx| {
            b.close_command_palette(cx);
            match action.clone() {
                PaletteAction::NewSession => b.new_session(cx),
                PaletteAction::SwitchSession(sid) => b.switch_session(sid, cx),
                PaletteAction::ToggleWorkMode => b.toggle_work_mode(cx),
                PaletteAction::OpenFolderDialog => {}
                PaletteAction::OpenFolderAt(path) => b.open_folder_at(path, cx),
                PaletteAction::CloseProject => b.close_folder(cx),
                PaletteAction::OpenFile(rel) => {
                    if in_editor {
                        b.open_file_tab(&rel, cx);
                    } else {
                        b.open_file_preview(
                            &rel,
                            false,
                            crate::runtime_bridge::FilePreviewMode::Preview,
                            cx,
                        );
                    }
                }
                PaletteAction::SetTheme(variant) => b.set_theme(variant, cx),
                PaletteAction::SetViewMode(mode) => b.set_view_mode(mode, cx),
                PaletteAction::ToggleSidebar => {
                    if in_editor {
                        b.toggle_editor_left_sidebar(cx);
                    } else {
                        b.toggle_sidebar(cx);
                    }
                }
                PaletteAction::ToggleInspector => {
                    if in_editor {
                        if b.editor_left_sidebar_open
                            && b.editor_left_tab == crate::runtime_bridge::EditorLeftTab::Changes
                        {
                            b.toggle_editor_left_sidebar(cx);
                        } else {
                            b.set_editor_left_tab(
                                crate::runtime_bridge::EditorLeftTab::Changes,
                                cx,
                            );
                        }
                    } else {
                        b.toggle_agents_changes(cx);
                    }
                }
                PaletteAction::ToggleTerminal => {
                    if in_editor {
                        if b.bottom_dock_open && b.bottom_dock_tab == BottomDockTab::Terminal {
                            b.toggle_bottom_dock(cx);
                        } else {
                            b.open_bottom_dock_tab(BottomDockTab::Terminal, cx);
                        }
                    } else {
                        b.toggle_inspector_terminal(cx);
                    }
                }
                PaletteAction::OpenDecisions => {
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Decisions, cx);
                    } else {
                        b.open_agents_decisions(cx);
                    }
                }
                PaletteAction::OpenWorkflows => {
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Workflows, cx);
                    } else {
                        b.open_agents_workflows(cx);
                    }
                }
                PaletteAction::ToggleLiveBrowser => b.toggle_live_browser(cx),
                PaletteAction::ToggleAgentDock => b.toggle_editor_right_dock(cx),
                PaletteAction::ToggleFrameTimingHud => b.toggle_frame_timing_hud(cx),
                PaletteAction::OpenPeerWindow => {}
                PaletteAction::OpenSettings => b.open_settings(SettingsTab::Providers, cx),
                PaletteAction::SelectWorkflow(run_id) => {
                    b.select_workflow_run(run_id, cx);
                    if in_editor {
                        b.open_bottom_dock_tab(BottomDockTab::Workflows, cx);
                    } else {
                        b.open_agents_workflows(cx);
                    }
                }
            }
        });

        match action {
            PaletteAction::OpenFolderDialog => {
                let rx = cx.prompt_for_paths(PathPromptOptions {
                    files: false,
                    directories: true,
                    multiple: false,
                    prompt: Some("Open Folder".into()),
                });
                let bridge = bridge_clone;
                cx.spawn(async move |_, cx| {
                    if let Ok(Ok(Some(paths))) = rx.await {
                        if let Some(dir) = paths.into_iter().next() {
                            let path_str = dir.to_string_lossy().into_owned();
                            cx.update(|cx| {
                                bridge.update(cx, |b, cx| b.open_folder_at(path_str, cx));
                            });
                        }
                    }
                })
                .detach();
            }
            PaletteAction::OpenPeerWindow => {
                if in_editor {
                    open_or_focus_agents_window(bridge_clone, cx);
                } else {
                    open_or_focus_editor_window(bridge_clone, cx);
                }
            }
            PaletteAction::ToggleLiveBrowser if !in_editor => {
                open_or_focus_editor_window(bridge_clone, cx);
            }
            _ => {
                if let Some(cb) = &self.on_dismiss {
                    cb(window, cx);
                }
            }
        }
    }

    pub fn accept_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.filtered_items(cx);
        if let Some(item) = items.get(self.selected_idx).or_else(|| items.first()) {
            let action = item.action.clone();
            self.execute_action(action, window, cx);
        } else {
            self.close_and_restore(window, cx);
        }
    }

    fn on_up(&mut self, _: &PaletteUp, _window: &mut Window, cx: &mut Context<Self>) {
        self.selected_idx = self.selected_idx.saturating_sub(1);
        self.scroll_handle
            .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        cx.notify();
    }

    fn on_down(&mut self, _: &PaletteDown, _window: &mut Window, cx: &mut Context<Self>) {
        let len = self.filtered_items(cx).len();
        if len > 0 {
            self.selected_idx = (self.selected_idx + 1).min(len - 1);
            self.scroll_handle
                .scroll_to_item(self.selected_idx, ScrollStrategy::Nearest);
        }
        cx.notify();
    }

    fn on_accept(&mut self, _: &PaletteAccept, window: &mut Window, cx: &mut Context<Self>) {
        self.accept_selected(window, cx);
    }

    fn on_cancel(&mut self, _: &PaletteCancel, window: &mut Window, cx: &mut Context<Self>) {
        self.close_and_restore(window, cx);
    }
}

impl Focusable for CommandPaletteModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for CommandPaletteModal {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t: StudioTheme = self.bridge.read(cx).theme();
        let items = self.filtered_items(cx);
        let items_len = items.len();
        let selected_idx = self.selected_idx.min(items_len.saturating_sub(1));
        let bridge_for_backdrop = self.bridge.clone();
        let dismiss_for_backdrop = self.on_dismiss.clone();

        let body = div()
            .id("command-palette-body")
            .key_context("CommandPaletteModal")
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::on_up))
            .on_action(cx.listener(Self::on_down))
            .on_action(cx.listener(Self::on_accept))
            .on_action(cx.listener(Self::on_cancel))
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .p(px(SPACE_3))
                    .border_b_1()
                    .border_color(t.grid_minor)
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(StudioIcon::Search, ICON_MD, t.pyrite))
                    .child(div().flex_1().min_w_0().child(self.input.clone()))
                    .child(
                        div()
                            .id("command-palette-esc-btn")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .rounded(px(crate::theme::RADIUS_1))
                            .hover(|s| s.opacity(0.85))
                            .active(|s| s.opacity(0.7))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.close_and_restore(window, cx);
                            }))
                            .child(StudioKeycap::render(t, "ESC")),
                    ),
            )
            .child(if items.is_empty() {
                div().flex_1().child(StudioEmptyState::render(
                    t,
                    StudioIcon::Search,
                    "No matching commands",
                    "Try a session title, file name, theme, panel, or workflow.",
                    None,
                ))
            } else {
                let count = items.len();
                div().flex_1().min_h_0().p(px(SPACE_2)).child(
                    uniform_list(
                        "command-palette-results",
                        count,
                        cx.processor(move |_this, range: Range<usize>, _window, _cx| {
                            range
                                .map(|idx| {
                                    let item = &items[idx];
                                    let is_selected = idx == selected_idx;
                                    let action = item.action.clone();
                                    let cat_label = item.category.label();
                                    let ic = item.category.icon();
                                    div()
                                        .id(("command-palette-row", idx))
                                        .w_full()
                                        .h(px(34.0))
                                        .px(px(SPACE_2))
                                        .rounded(px(RADIUS_SM))
                                        .bg(if is_selected {
                                            t.surface_active
                                        } else {
                                            t.surface_floating
                                        })
                                        .hover(|s| s.bg(t.surface_hover))
                                        .cursor_pointer()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(SPACE_2))
                                        .on_click(_cx.listener(move |this, _, window, cx| {
                                            this.execute_action(action.clone(), window, cx);
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .min_w_0()
                                                .flex_1()
                                                .child(icon(
                                                    ic,
                                                    ICON_MD,
                                                    if is_selected || item.active {
                                                        t.pyrite
                                                    } else {
                                                        t.ink_muted
                                                    },
                                                ))
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_size(px(TYPE_UI))
                                                        .font_weight(if is_selected {
                                                            FontWeight::MEDIUM
                                                        } else {
                                                            FontWeight::NORMAL
                                                        })
                                                        .text_color(if is_selected {
                                                            t.ink_bright
                                                        } else {
                                                            t.ink_primary
                                                        })
                                                        .child(item.title.clone()),
                                                )
                                                .when_some(item.subtitle.clone(), |row, sub| {
                                                    row.child(
                                                        div()
                                                            .flex_1()
                                                            .min_w_0()
                                                            .truncate()
                                                            .font_family(FONT_MONO)
                                                            .text_size(px(TYPE_BADGE))
                                                            .text_color(t.ink_muted)
                                                            .child(sub),
                                                    )
                                                }),
                                        )
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(SPACE_2))
                                                .flex_shrink_0()
                                                .when(item.active, |el| {
                                                    el.child(icon(
                                                        StudioIcon::Check,
                                                        ICON_SM,
                                                        t.pyrite,
                                                    ))
                                                })
                                                .when_some(item.shortcut, |el, sc| {
                                                    el.child(
                                                        StudioKeycap::render(t, sc)
                                                            .text_color(t.ink_secondary),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .font_family(FONT_MONO)
                                                        .text_size(px(TYPE_BADGE))
                                                        .text_color(t.ink_muted)
                                                        .child(SharedString::from(cat_label)),
                                                ),
                                        )
                                        .into_any_element()
                                })
                                .collect()
                        }),
                    )
                    .track_scroll(&self.scroll_handle)
                    .size_full(),
                )
            })
            .child(
                div()
                    .h(px(26.0))
                    .px(px(SPACE_3))
                    .border_t_1()
                    .border_color(t.grid_minor)
                    .bg(t.surface)
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(TYPE_BADGE))
                    .text_color(t.ink_muted)
                    .child("↑↓ navigate · Enter run · Esc close")
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .font_features(tabular_nums())
                            .child(format!(
                                "{} {}",
                                items_len,
                                if items_len == 1 { "result" } else { "results" }
                            )),
                    ),
            )
            .into_any_element();

        StudioModal::render(
            "command-palette-modal",
            t,
            600.0,
            440.0,
            body,
            move |_, w, cx| {
                bridge_for_backdrop.update(cx, |b, cx| b.close_command_palette(cx));
                if let Some(cb) = &dismiss_for_backdrop {
                    cb(w, cx);
                }
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuzzy_matcher_ranks_exact_and_prefix_above_subsequence() {
        let exact = fuzzy_score("theme", "theme").unwrap();
        let prefix = fuzzy_score("theme", "Theme: Basalt Dark").unwrap();
        let subseq = fuzzy_score("thm", "Theme: Cordierite Galaxy").unwrap();
        assert!(exact > prefix);
        assert!(prefix > subseq);
        assert!(fuzzy_score("zzz", "Theme: Basalt Dark").is_none());
    }

    #[gpui::test]
    async fn frame_timing_hud_toggles_cleanly_and_stays_hidden_by_default(
        cx: &mut gpui::TestAppContext,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let runtime = std::sync::Arc::new(skarn_runtime::SkarnRuntime::from_settings_path(
            dir.path().join("settings.json"),
        ));
        let bounds = gpui::Bounds {
            origin: gpui::point(px(0.0), px(0.0)),
            size: gpui::size(px(800.0), px(600.0)),
        };
        let bridge_cell: std::rc::Rc<std::cell::RefCell<Option<Entity<RuntimeBridge>>>> =
            std::rc::Rc::new(std::cell::RefCell::new(None));
        let bridge_sink = bridge_cell.clone();
        let window = cx
            .update(|cx| {
                let _ = crate::theme::register_studio_fonts(cx);
                register_command_palette_keybindings(cx);
                crate::ui::primitives::register_input_keybindings(cx);
                cx.open_window(
                    gpui::WindowOptions {
                        window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
                        ..Default::default()
                    },
                    move |_, cx| {
                        let bridge = cx.new(|cx| RuntimeBridge::with_runtime(runtime, false, cx));
                        *bridge_sink.borrow_mut() = Some(bridge.clone());
                        cx.new(|cx| CommandPaletteModal::new(bridge, false, None, cx))
                    },
                )
            })
            .await
            .expect("open command palette window");

        let bridge = bridge_cell.borrow().clone().expect("bridge");
        let mut vcx = gpui::VisualTestContext::from_window(window.into(), cx);
        let modal = window.root(&mut vcx).expect("modal root");

        // Hidden by default.
        assert!(
            !bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "frame timing HUD must default to hidden"
        );

        // Search and accept "Toggle Frame Timing HUD" -> enables HUD.
        vcx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.set_query_for_test("Toggle Frame Timing HUD", cx);
                let items = m.filtered_items(cx);
                assert!(
                    items
                        .iter()
                        .any(|i| i.action == PaletteAction::ToggleFrameTimingHud),
                    "command palette must list Toggle Frame Timing HUD"
                );
                m.accept_selected(window, cx);
            });
        });
        assert!(
            bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "accepting Toggle Frame Timing HUD must turn HUD on"
        );

        // Accept again -> turns HUD back off.
        vcx.update(|window, cx| {
            modal.update(cx, |m, cx| {
                m.set_query_for_test("Toggle Frame Timing HUD", cx);
                m.accept_selected(window, cx);
            });
        });
        assert!(
            !bridge.read_with(&vcx, |b, _| b.frame_timing_hud_visible),
            "accepting Toggle Frame Timing HUD a second time must turn HUD off"
        );
    }
}
