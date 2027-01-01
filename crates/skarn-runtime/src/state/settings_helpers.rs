use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use skarn_protocol::{
    BootstrapState, FrontendEvent, LayaSelfTestReportDto, ProtocolErrorDto,
    ProviderHarnessConfigDto, SettingsViewDto, WorkspaceId,
};
use url::Url;

use crate::sessions::SessionEngine;

use super::decision_helpers::build_decision_provider_status_dto;
use super::SkarnRuntime;

/// The wire view of the settings the web shell consumes. Kept in one place so
/// the startup bootstrap and a persisted `SettingsUpdate` cannot drift.
pub(super) fn settings_view_with_decisions(
    settings: &skarn_settings::Settings,
    trust: &crate::workspace::LiveTrustState,
    sessions: Option<&SessionEngine>,
    laya_manager: Option<&skarn_decision::LayaLifecycleManager>,
    last_self_test: Option<LayaSelfTestReportDto>,
    app_data_dir: Option<&Path>,
) -> SettingsViewDto {
    let is_legacy_theme = settings.ui.theme == "selora-dark"; // skarn-v1-migration-compat
    let theme = if is_legacy_theme {
        "skarn-dark".to_owned()
    } else {
        settings.ui.theme.clone()
    };
    let (
        jev_key_configured,
        gemini_key_configured,
        custom_decision_key_configured,
        decision_providers,
    ) = match (sessions, laya_manager) {
        (Some(s), Some(laya)) => {
            let status = build_decision_provider_status_dto(
                &settings.decision_providers,
                s,
                trust,
                laya,
                last_self_test,
                false,
            );
            (
                status.jev_key_configured,
                status.gemini_key_configured,
                status.custom_decision_key_configured,
                Some(status),
            )
        }
        _ => (false, false, false, None),
    };
    SettingsViewDto {
        reduced_motion: settings.ui.reduce_motion,
        theme,
        // Â§5.1: the rebindable set, populated from settings.keybinds so a
        // user's egui-side rebind carries into the web shell.
        keybind_command_palette: settings.keybinds.command_palette.clone(),
        keybind_toggle_chat: settings.keybinds.toggle_chat.clone(),
        keybind_fuzzy_find: settings.keybinds.fuzzy_find.clone(),
        keybind_save: settings.keybinds.save.clone(),
        editor_font_size: settings.editor.font_size,
        editor_tab_size: settings.editor.tab_size,
        editor_word_wrap: settings.editor.word_wrap,
        check_for_updates: settings.ui.check_for_updates,
        disabled_providers: known_disabled_providers(&settings.skarn.disabled_providers),
        workspace_trusted: trust.is_trusted(),
        local_only: trust.global_local_only(),
        workspace_local_only: trust.workspace_local_only(),
        effective_local_only: trust.effective_local_only(),
        jev_key_configured,
        gemini_key_configured,
        custom_decision_key_configured,
        decision_providers,
        provider_models: provider_models_to_dto(&settings.skarn.provider_models),
        plane_binaries: plane_binaries_to_dto(&settings.plane_binaries),
        plane_install_root: settings.plane_install_root.clone(),
        default_plane_install_root: app_data_dir
            .map(|d| skarn_fs::display_path(&crate::plane_installer::default_tools_dir(d))),
        last_execution_plane: settings.last_execution_plane.clone(),
        startup_mode: settings.startup_mode,
    }
}

pub(super) fn set_plane_binary_override(
    overrides: &mut skarn_settings::PlaneBinaryOverrides,
    plane_id: &skarn_protocol::PlaneId,
    resolved_path: String,
) {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => overrides.antigravity = Some(resolved_path),
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => overrides.claude_agent = Some(resolved_path),
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => overrides.codex = Some(resolved_path),
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => overrides.gemini_cli = Some(resolved_path),
        _ => {}
    }
    overrides.sanitize();
}

pub(super) fn clear_plane_binary_override(
    overrides: &mut skarn_settings::PlaneBinaryOverrides,
    plane_id: &skarn_protocol::PlaneId,
) {
    match plane_id.as_str() {
        skarn_protocol::ANTIGRAVITY_ACP_PLANE_ID => overrides.antigravity = None,
        skarn_protocol::CLAUDE_AGENT_PLANE_ID => overrides.claude_agent = None,
        skarn_protocol::CODEX_APP_SERVER_PLANE_ID => overrides.codex = None,
        skarn_protocol::GEMINI_CLI_ACP_PLANE_ID => overrides.gemini_cli = None,
        _ => {}
    }
    overrides.sanitize();
}

pub(super) fn plane_binaries_to_dto(
    src: &skarn_settings::PlaneBinaryOverrides,
) -> skarn_protocol::PlaneBinaryOverridesDto {
    skarn_protocol::PlaneBinaryOverridesDto {
        antigravity: src.antigravity.clone(),
        claude_agent: src.claude_agent.clone(),
        codex: src.codex.clone(),
        gemini_cli: src.gemini_cli.clone(),
    }
}

pub(super) fn plane_binaries_from_dto(
    dto: &skarn_protocol::PlaneBinaryOverridesDto,
) -> skarn_settings::PlaneBinaryOverrides {
    let mut out = skarn_settings::PlaneBinaryOverrides {
        antigravity: dto.antigravity.clone(),
        claude_agent: dto.claude_agent.clone(),
        codex: dto.codex.clone(),
        gemini_cli: dto.gemini_cli.clone(),
    };
    out.sanitize();
    out
}

pub(super) fn provider_models_to_dto(
    map: &BTreeMap<String, skarn_settings::ProviderHarnessConfig>,
) -> BTreeMap<String, ProviderHarnessConfigDto> {
    map.iter()
        .map(|(k, v)| {
            (
                k.clone(),
                ProviderHarnessConfigDto {
                    enabled_models: v.enabled_models.clone(),
                    custom_models: v.custom_models.clone(),
                },
            )
        })
        .collect()
}

pub(super) fn normalize_provider_harness_id(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty()
        || trimmed.len() > skarn_protocol::MAX_ID_LENGTH
        || trimmed.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(ProtocolErrorDto {
            code: "invalid_provider_id".into(),
            message: "Provider id must be a non-empty identifier without whitespace or control characters.".into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed)
}

pub(super) fn validate_harness_model_id(raw: &str) -> Result<String, ProtocolErrorDto> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 512 || trimmed.chars().any(char::is_control) {
        return Err(ProtocolErrorDto {
            code: "invalid_model".into(),
            message:
                "Model id must be non-empty, <= 512 characters, and contain no control characters."
                    .into(),
            retryable: false,
            ..Default::default()
        });
    }
    Ok(trimmed.to_owned())
}

pub(super) fn is_loopback_base_url(raw: &str) -> bool {
    let Ok(parsed) = Url::parse(raw.trim()) else {
        return false;
    };
    matches!(
        parsed.host_str().map(|h| h.to_ascii_lowercase()).as_deref(),
        Some("127.0.0.1" | "localhost" | "::1" | "[::1]")
    )
}

pub(super) fn is_ollama_base_url(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    lower.contains("11434") || lower.contains("ollama")
}

pub(super) fn permission_mode_to_dto(
    mode: skarn_decision::PermissionMode,
) -> skarn_protocol::AgentModeDto {
    match mode {
        skarn_decision::PermissionMode::ReadOnly => skarn_protocol::AgentModeDto::ReadOnly,
        skarn_decision::PermissionMode::Review => skarn_protocol::AgentModeDto::Review,
        skarn_decision::PermissionMode::Auto => skarn_protocol::AgentModeDto::Auto,
        skarn_decision::PermissionMode::Autopilot => skarn_protocol::AgentModeDto::Autopilot,
    }
}

pub(super) fn permission_mode_from_dto_state(
    mode: skarn_protocol::AgentModeDto,
) -> skarn_decision::PermissionMode {
    match mode {
        skarn_protocol::AgentModeDto::ReadOnly => skarn_decision::PermissionMode::ReadOnly,
        skarn_protocol::AgentModeDto::Review => skarn_decision::PermissionMode::Review,
        skarn_protocol::AgentModeDto::Auto => skarn_decision::PermissionMode::Auto,
        skarn_protocol::AgentModeDto::Autopilot => skarn_decision::PermissionMode::Autopilot,
    }
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct WorkspaceOverridesFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) local_only: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) provider_order: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) permission_mode: Option<skarn_protocol::AgentModeDto>,
}

fn workspace_override_path(app_data_dir: &std::path::Path, workspace_id: &WorkspaceId) -> PathBuf {
    app_data_dir
        .join("workspaces")
        .join(format!("{}.json", workspace_id.as_str()))
}

pub(super) fn load_workspace_overrides(
    app_data_dir: &std::path::Path,
    workspace_id: &WorkspaceId,
) -> WorkspaceOverridesFile {
    let path = workspace_override_path(app_data_dir, workspace_id);
    let Ok(bytes) = std::fs::read(path) else {
        return WorkspaceOverridesFile::default();
    };
    serde_json::from_slice::<WorkspaceOverridesFile>(&bytes).unwrap_or_default()
}

pub(super) fn save_workspace_overrides(
    app_data_dir: &std::path::Path,
    workspace_id: &WorkspaceId,
    overrides: &WorkspaceOverridesFile,
) -> Result<(), String> {
    let path = workspace_override_path(app_data_dir, workspace_id);
    if overrides.local_only.is_none()
        && overrides.provider_order.is_none()
        && overrides.permission_mode.is_none()
    {
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.to_string()),
        }
    } else {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let payload = serde_json::to_vec_pretty(overrides).map_err(|e| e.to_string())?;
        std::fs::write(&path, payload).map_err(|e| e.to_string())
    }
}

/// Settings > Providers gate, normalized for the wire: unknown ids
/// (a hand-edited settings.json) are dropped and duplicates collapse, in the
/// user's order. The persisted file is never rewritten here; the next accepted
/// patch persists the normalized list.
pub(super) fn known_disabled_providers(ids: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = Vec::with_capacity(ids.len());
    for id in ids {
        if skarn_settings::is_known_provider(id) && !kept.iter().any(|seen| seen == id) {
            kept.push(id.clone());
        }
    }
    kept
}

/// P1: the `lsp.*` settings as the registry consumes them. Empty path
/// strings mean "resolve from PATH"; empty arg lists keep the built-in
/// arguments (TypeScript's `--stdio`).
pub(super) fn lsp_server_paths(settings: &skarn_settings::Settings) -> skarn_lsp::LspServerPaths {
    fn path(value: &Option<String>) -> Option<String> {
        value
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    }
    skarn_lsp::LspServerPaths {
        rust_analyzer: path(&settings.lsp.rust_analyzer_path),
        typescript_language_server: path(&settings.lsp.typescript_server_path),
        rust_analyzer_args: settings.lsp.rust_analyzer_args.clone(),
        typescript_language_server_args: settings.lsp.typescript_server_args.clone(),
        enabled: settings.lsp.enabled,
    }
}

/// Validate one keybind patch value and return its canonical spelling.
/// `None` means the patch did not carry the field. Garbage is rejected with a
/// typed error before anything touches disk.
pub(super) fn validate_keybind_patch(
    raw: Option<&str>,
    label: &str,
) -> Result<Option<String>, ProtocolErrorDto> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let trimmed = raw.trim();
    match skarn_settings::Keybind::parse(trimmed) {
        Some(keybind) => Ok(Some(keybind.canonical())),
        None => Err(ProtocolErrorDto {
            code: "invalid_settings_keybind".into(),
            message: format!(
                "The {label} keybind must be one chord such as Ctrl+S (got \"{trimmed}\")."
            ),
            retryable: false,
            ..Default::default()
        }),
    }
}

impl SkarnRuntime {
    /// Return the normalized list of persisted trusted workspace paths.
    pub fn trusted_workspaces(&self) -> Vec<PathBuf> {
        self.layout_store
            .load_settings()
            .map(|s| s.trusted_workspaces)
            .unwrap_or_default()
    }

    /// Return `true` if `path` is present in the persisted `trusted_workspaces` list
    /// (canonicalized and stripped of Windows `\\?\` prefix).
    pub fn is_workspace_trusted(&self, path: &Path) -> bool {
        self.layout_store
            .load_settings()
            .map(|s| s.is_workspace_trusted(path))
            .unwrap_or(false)
    }

    /// Persist trust for `path` in `trusted_workspaces` and unlock live permissions
    /// immediately if `path` is the currently attached workspace.
    pub fn trust_workspace(&self, path: &Path) -> Result<BootstrapState, ProtocolErrorDto> {
        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        let normalized = settings.trust_workspace(path);
        let is_active = self
            .workspace_root_path()
            .is_some_and(|root| skarn_decision::same_path(&root, &normalized));
        if is_active {
            self.trust.set_trusted(true);
            self.sessions.set_queue_allowed(true);
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to persist workspace trust: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        drop(_settings_io);
        self.sync_decision_settings_view(&settings);
        if is_active {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, true);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
            }
        }
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            None,
        );
        Ok(snapshot)
    }

    /// Revoke persisted trust for `path` and immediately downgrade live trust
    /// (stopping LSP servers and clamping unsafe modes) if `path` is active.
    pub fn revoke_workspace_trust(&self, path: &Path) -> Result<BootstrapState, ProtocolErrorDto> {
        let _settings_io = self
            .settings_io_lock
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        let mut settings = self
            .layout_store
            .load_settings()
            .map_err(|error| ProtocolErrorDto {
                code: "settings_load_failed".into(),
                message: format!("Failed to load settings: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        settings.revoke_workspace_trust(path);
        let normalized = skarn_settings::normalize_workspace_path(path);
        let is_active = self
            .workspace_root_path()
            .is_some_and(|root| skarn_decision::same_path(&root, &normalized));
        if is_active {
            self.trust.set_trusted(false);
            self.sessions.revoke_live_trust();
            self.reset_lsp();
        }
        self.layout_store
            .save_settings(&settings)
            .map_err(|error| ProtocolErrorDto {
                code: "settings_save_failed".into(),
                message: format!("Failed to revoke workspace trust: {error}"),
                retryable: true,
                ..Default::default()
            })?;
        drop(_settings_io);
        self.sync_decision_settings_view(&settings);
        if is_active {
            if let Some(root) = self.workspace_root_path() {
                let rules_dto = self.sessions.load_and_cache_rules(&root, false);
                self.record_event(FrontendEvent::RulesLoaded(rules_dto), None);
            }
        }
        let snapshot = self.bootstrap();
        self.record_event(
            FrontendEvent::BootstrapState(Box::new(snapshot.clone())),
            None,
        );
        Ok(snapshot)
    }

    /// Return the global default permission mode from `settings.json`.
    pub fn default_permission_mode(&self) -> skarn_protocol::AgentModeDto {
        permission_mode_to_dto(
            self.layout_store
                .load_settings()
                .map(|s| s.agent.default_permission_mode)
                .unwrap_or(skarn_decision::PermissionMode::Review),
        )
    }

    /// Return the persisted permission mode override for the active workspace, if any.
    pub fn workspace_permission_mode(&self) -> Option<skarn_protocol::AgentModeDto> {
        let ws_id = self.current_workspace_id()?;
        load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id).permission_mode
    }

    /// Return the effective permission mode for the current workspace (or global default),
    /// clamping `Auto` / `Autopilot` to `Review` whenever an open workspace is untrusted.
    pub fn effective_permission_mode(&self) -> skarn_protocol::AgentModeDto {
        let stored = self
            .workspace_permission_mode()
            .unwrap_or_else(|| self.default_permission_mode());
        let has_workspace = self.workspace_root_path().is_some();
        if has_workspace
            && !self.trust.is_trusted()
            && matches!(
                stored,
                skarn_protocol::AgentModeDto::Auto | skarn_protocol::AgentModeDto::Autopilot
            )
        {
            skarn_protocol::AgentModeDto::Review
        } else {
            stored
        }
    }

    /// Persist the permission mode for the currently open workspace (or update the global
    /// default when in Scratch / No Project mode). Refuses `Auto` / `Autopilot` only while
    /// a workspace folder IS open and untrusted.
    pub fn set_permission_mode(
        &self,
        mode: skarn_protocol::AgentModeDto,
    ) -> Result<skarn_protocol::AgentModeDto, ProtocolErrorDto> {
        let elevated = matches!(
            mode,
            skarn_protocol::AgentModeDto::Auto | skarn_protocol::AgentModeDto::Autopilot
        );
        let ws_id = self.current_workspace_id();
        if elevated && ws_id.is_some() && !self.trust.is_trusted() {
            return Err(ProtocolErrorDto {
                code: "workspace_untrusted".into(),
                message: "Trust this workspace before enabling Auto or Autopilot.".into(),
                retryable: false,
                ..Default::default()
            });
        }
        if let Some(ws_id) = ws_id {
            let mut overrides = load_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id);
            overrides.permission_mode = Some(mode);
            save_workspace_overrides(&self.hot_exit_app_data_dir(), &ws_id, &overrides).map_err(
                |error| ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save workspace permission mode: {error}"),
                    retryable: true,
                    ..Default::default()
                },
            )?;
        } else {
            let _settings_io = self
                .settings_io_lock
                .lock()
                .unwrap_or_else(|poison| poison.into_inner());
            let mut settings =
                self.layout_store
                    .load_settings()
                    .map_err(|error| ProtocolErrorDto {
                        code: "settings_load_failed".into(),
                        message: format!("Failed to load settings: {error}"),
                        retryable: true,
                        ..Default::default()
                    })?;
            settings.agent.default_permission_mode = permission_mode_from_dto_state(mode);
            self.layout_store
                .save_settings(&settings)
                .map_err(|error| ProtocolErrorDto {
                    code: "settings_save_failed".into(),
                    message: format!("Failed to save default permission mode: {error}"),
                    retryable: true,
                    ..Default::default()
                })?;
        }
        self.sessions.set_live_permission_mode(mode);
        Ok(mode)
    }
}
