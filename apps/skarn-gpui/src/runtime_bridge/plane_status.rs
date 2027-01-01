use super::*;

/// Canonical merged view of an execution plane combining `cached_planes`,
/// `plane_updates`, `plane_installs`, `plane_usage`, `plane_auth_required`,
/// `plane_login_pending`, `plane_models_refreshing`, and `plane_refresh_status`.
///
/// Serves as the single source of truth across `composer.rs` and `settings_modal.rs`
/// so auth state, account identity, models, availability, and versions never diverge.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MergedPlaneView {
    pub descriptor: skarn_protocol::PlaneDescriptor,
    pub installed_version: Option<String>,
    pub latest_version: Option<String>,
    pub update_state: skarn_protocol::PlaneUpdateState,
    pub can_self_update: bool,
    pub manual_command: Option<String>,
    pub update_message: Option<String>,
    pub update_info: Option<skarn_protocol::PlaneUpdateInfoDto>,
    pub install_state: Option<skarn_protocol::PlaneInstallState>,
    pub login_flow: skarn_protocol::PlaneLoginFlowState,
    pub login_pending: bool,
    pub models_refreshing: bool,
    pub refresh_status: Option<String>,
}

impl MergedPlaneView {
    pub fn is_installed(&self) -> bool {
        self.descriptor.available
    }

    pub fn is_auth_required(&self) -> bool {
        self.descriptor.available
            && self.descriptor.auth_state == skarn_protocol::PlaneAuthState::AuthRequired
    }

    pub fn is_authenticated(&self) -> bool {
        self.descriptor.available
            && self.descriptor.auth_state == skarn_protocol::PlaneAuthState::Authenticated
    }

    pub fn is_ready(&self) -> bool {
        self.descriptor.available
            && !matches!(
                self.descriptor.auth_state,
                skarn_protocol::PlaneAuthState::AuthRequired
                    | skarn_protocol::PlaneAuthState::NotInstalled
            )
    }
}

impl RuntimeBridge {
    fn prev_plane_was_awaiting_auth(&self, pid: &skarn_protocol::PlaneId) -> bool {
        if self.plane_auth_required.contains(pid)
            || self.plane_login_pending.contains(pid)
            || self.plane_awaiting_first_auth_notice.contains(pid)
        {
            return true;
        }
        if let Some(prev) = self.plane_updates.get(pid) {
            if prev.auth_state == skarn_protocol::PlaneAuthState::AuthRequired {
                return true;
            }
            if matches!(
                prev.login_flow.as_ref(),
                Some(skarn_protocol::PlaneLoginFlowState::Starting { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            ) {
                return true;
            }
        }
        false
    }

    pub(super) fn cancel_plane_refresh_notice_timer(&mut self, pid: &skarn_protocol::PlaneId) {
        self.next_plane_refresh_notice_gen = self.next_plane_refresh_notice_gen.wrapping_add(1);
        self.plane_refresh_notice_gen
            .insert(pid.clone(), self.next_plane_refresh_notice_gen);
        self.plane_refresh_notice_tasks.remove(pid);
    }

    fn schedule_plane_refresh_notice_clear(
        &mut self,
        pid: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) {
        self.next_plane_refresh_notice_gen = self.next_plane_refresh_notice_gen.wrapping_add(1);
        let generation = self.next_plane_refresh_notice_gen;
        self.plane_refresh_notice_gen
            .insert(pid.clone(), generation);
        let pid_for_task = pid.clone();
        let task = cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(PLANE_REFRESH_SUCCESS_TTL)
                .await;
            let _ = this.update(cx, |bridge, cx| {
                if bridge.plane_refresh_notice_gen.get(&pid_for_task).copied() != Some(generation) {
                    return;
                }
                bridge.plane_refresh_notice_gen.remove(&pid_for_task);
                bridge.plane_refresh_notice_tasks.remove(&pid_for_task);
                if bridge
                    .plane_refresh_status
                    .get(&pid_for_task)
                    .is_some_and(|s| is_transient_model_load_status(s))
                {
                    bridge.plane_refresh_status.remove(&pid_for_task);
                    cx.notify();
                }
            });
        });
        self.plane_refresh_notice_tasks.insert(pid, task);
    }

    pub(super) fn apply_plane_updates_metadata(
        &mut self,
        updates: &BTreeMap<skarn_protocol::PlaneId, skarn_protocol::PlaneUpdateInfoDto>,
        mut cx: Option<&mut Context<Self>>,
    ) {
        self.plane_models_refreshing
            .retain(|pid| updates.contains_key(pid));
        self.plane_refresh_status
            .retain(|pid, _| updates.contains_key(pid));
        self.plane_refresh_notice_tasks
            .retain(|pid, _| updates.contains_key(pid));
        self.plane_refresh_notice_gen
            .retain(|pid, _| updates.contains_key(pid));
        for (pid, u) in updates {
            let was_awaiting_auth = self.prev_plane_was_awaiting_auth(pid);
            match u.auth_state {
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    self.plane_auth_required.insert(pid.clone());
                    self.plane_awaiting_first_auth_notice.insert(pid.clone());
                }
                skarn_protocol::PlaneAuthState::Authenticated => {
                    self.plane_auth_required.remove(pid);
                    self.plane_login_pending.remove(pid);
                    if was_awaiting_auth {
                        self.plane_awaiting_first_auth_notice.insert(pid.clone());
                    }
                }
                _ => {}
            }
            if matches!(
                u.login_flow.as_ref(),
                Some(skarn_protocol::PlaneLoginFlowState::Starting { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::AwaitingCode { .. })
                    | Some(skarn_protocol::PlaneLoginFlowState::Verifying { .. })
            ) {
                self.plane_awaiting_first_auth_notice.insert(pid.clone());
            }
            if u.models_refreshing {
                self.plane_models_refreshing.insert(pid.clone());
                self.cancel_plane_refresh_notice_timer(pid);
                let status = u
                    .last_refresh_status
                    .clone()
                    .unwrap_or_else(|| "Refreshing…".to_owned());
                self.plane_refresh_status.insert(pid.clone(), status);
                continue;
            }
            self.plane_models_refreshing.remove(pid);
            match u.last_refresh_status {
                Some(ref msg) if is_transient_model_load_status(msg) => {
                    let same_active_timer = self.plane_refresh_notice_tasks.contains_key(pid)
                        && self.plane_refresh_status.get(pid).map(String::as_str)
                            == Some(msg.as_str());
                    if let Some(cx_ref) = cx.as_deref_mut() {
                        let manual = self.manual_model_refresh_pending.remove(pid);
                        let first_auth = u.auth_state
                            == skarn_protocol::PlaneAuthState::Authenticated
                            && self.plane_awaiting_first_auth_notice.remove(pid);
                        if manual || first_auth {
                            self.plane_refresh_status.insert(pid.clone(), msg.clone());
                            self.schedule_plane_refresh_notice_clear(pid.clone(), cx_ref);
                        } else if !same_active_timer {
                            self.cancel_plane_refresh_notice_timer(pid);
                            self.plane_refresh_status.remove(pid);
                        }
                    } else if !same_active_timer {
                        self.cancel_plane_refresh_notice_timer(pid);
                        self.plane_refresh_status.remove(pid);
                    }
                }
                Some(ref msg) => {
                    self.manual_model_refresh_pending.remove(pid);
                    if u.auth_state == skarn_protocol::PlaneAuthState::Authenticated {
                        self.plane_awaiting_first_auth_notice.remove(pid);
                    }
                    self.cancel_plane_refresh_notice_timer(pid);
                    self.plane_refresh_status.insert(pid.clone(), msg.clone());
                }
                None => {
                    self.cancel_plane_refresh_notice_timer(pid);
                    self.plane_refresh_status.remove(pid);
                }
            }
        }
    }

    pub(super) fn build_merged_plane_view(
        &self,
        base: &skarn_protocol::PlaneDescriptor,
    ) -> MergedPlaneView {
        let pid = &base.id;
        let update_info = self.plane_updates.get(pid).cloned();
        let install_state = self.plane_installs.get(pid).cloned();
        let mut descriptor = base.clone();

        if let Some(skarn_protocol::PlaneInstallState::Installed { ref resolved_path }) =
            install_state
        {
            let trimmed = resolved_path.trim();
            if !trimmed.is_empty() {
                descriptor.available = true;
                descriptor.resolved_path = Some(trimmed.to_owned());
            }
        }

        let usage_auth_required = self
            .plane_usage
            .get(pid)
            .is_some_and(|u| u.status == skarn_protocol::PlaneUsageStatus::AuthRequired);

        // Precedence: live `plane_updates` auth_state (`Authenticated` / `AuthRequired`)
        // wins over stale `cached_planes` and stale `plane_usage`.
        descriptor.auth_state = if !descriptor.available {
            skarn_protocol::PlaneAuthState::NotInstalled
        } else if let Some(ref info) = update_info {
            match info.auth_state {
                skarn_protocol::PlaneAuthState::Authenticated => {
                    skarn_protocol::PlaneAuthState::Authenticated
                }
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    skarn_protocol::PlaneAuthState::AuthRequired
                }
                skarn_protocol::PlaneAuthState::NotInstalled
                | skarn_protocol::PlaneAuthState::Unknown => {
                    if self.plane_auth_required.contains(pid) {
                        skarn_protocol::PlaneAuthState::AuthRequired
                    } else if descriptor.auth_state != skarn_protocol::PlaneAuthState::Unknown
                        && descriptor.auth_state != skarn_protocol::PlaneAuthState::NotInstalled
                    {
                        descriptor.auth_state
                    } else if info.auth_state == skarn_protocol::PlaneAuthState::Unknown
                        && usage_auth_required
                    {
                        skarn_protocol::PlaneAuthState::AuthRequired
                    } else {
                        skarn_protocol::PlaneAuthState::Unknown
                    }
                }
            }
        } else if self.plane_auth_required.contains(pid) {
            skarn_protocol::PlaneAuthState::AuthRequired
        } else if descriptor.auth_state != skarn_protocol::PlaneAuthState::Unknown {
            descriptor.auth_state
        } else if usage_auth_required {
            skarn_protocol::PlaneAuthState::AuthRequired
        } else {
            skarn_protocol::PlaneAuthState::Unknown
        };

        if matches!(
            descriptor.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            descriptor.account_label = None;
            descriptor.models.clear();
            descriptor.slash_commands.clear();
        } else if let Some(ref info) = update_info {
            if let Some(ref label) = info.account_label {
                descriptor.account_label = Some(label.clone());
            }
            if !info.available_models.is_empty() {
                descriptor.models = info.available_models.clone();
            }
            if !info.slash_commands.is_empty() {
                descriptor.slash_commands = info.slash_commands.clone();
            }
        }

        let installed_version = update_info
            .as_ref()
            .and_then(|u| u.installed_version.clone());
        let latest_version = update_info.as_ref().and_then(|u| u.latest_version.clone());
        let update_state = update_info.as_ref().map(|u| u.state).unwrap_or_default();
        let can_self_update = update_info.as_ref().is_some_and(|u| u.can_self_update);
        let manual_command = update_info.as_ref().and_then(|u| u.manual_command.clone());
        let update_message = update_info.as_ref().and_then(|u| u.message.clone());
        let login_flow = update_info
            .as_ref()
            .and_then(|u| u.login_flow.clone())
            .unwrap_or_default();
        let login_pending = descriptor.auth_state != skarn_protocol::PlaneAuthState::Authenticated
            && self.plane_login_pending.contains(pid);
        let models_refreshing = self.plane_models_refreshing.contains(pid)
            || update_info.as_ref().is_some_and(|u| u.models_refreshing);
        let refresh_status = self.plane_refresh_status.get(pid).cloned();

        MergedPlaneView {
            descriptor,
            installed_version,
            latest_version,
            update_state,
            can_self_update,
            manual_command,
            update_message,
            update_info,
            install_state,
            login_flow,
            login_pending,
            models_refreshing,
            refresh_status,
        }
    }

    /// Synchronize `cached_planes`, `plane_auth_required`, and `plane_login_pending`
    /// with the latest `plane_updates` and `plane_installs` state.
    pub(crate) fn sync_cached_planes_from_updates(&mut self) {
        let merged: Vec<skarn_protocol::PlaneDescriptor> = self
            .cached_planes
            .iter()
            .map(|base| self.build_merged_plane_view(base).descriptor)
            .collect();
        for desc in &merged {
            match desc.auth_state {
                skarn_protocol::PlaneAuthState::Authenticated => {
                    self.plane_auth_required.remove(&desc.id);
                    self.plane_login_pending.remove(&desc.id);
                }
                skarn_protocol::PlaneAuthState::NotInstalled => {
                    self.plane_auth_required.remove(&desc.id);
                    self.plane_login_pending.remove(&desc.id);
                }
                skarn_protocol::PlaneAuthState::AuthRequired => {
                    self.plane_auth_required.insert(desc.id.clone());
                    self.plane_awaiting_first_auth_notice
                        .insert(desc.id.clone());
                }
                skarn_protocol::PlaneAuthState::Unknown => {}
            }
        }
        self.cached_planes = merged;
    }

    /// Canonical merged view of all execution planes registered on the runtime
    /// (`NativeSkarn` first, then sorted by plane id). Zero `%PATH%` scans.
    pub fn merged_planes(&self) -> Vec<MergedPlaneView> {
        self.cached_planes
            .iter()
            .map(|base| self.build_merged_plane_view(base))
            .collect()
    }

    /// Canonical merged view for a single execution plane. Zero `%PATH%` scans.
    pub fn merged_plane(&self, plane_id: &skarn_protocol::PlaneId) -> Option<MergedPlaneView> {
        self.cached_planes
            .iter()
            .find(|p| &p.id == plane_id)
            .map(|base| self.build_merged_plane_view(base))
    }

    /// Advertised native slash commands for the active session's execution plane
    /// (or the draft/persisted default plane when `active_session_id == None`).
    pub fn active_plane_slash_commands(&self) -> Vec<skarn_protocol::PlaneSlashCommand> {
        let plane = self.active_session_plane();
        if matches!(
            plane.auth_state,
            skarn_protocol::PlaneAuthState::AuthRequired
                | skarn_protocol::PlaneAuthState::NotInstalled
        ) {
            return Vec::new();
        }
        plane.slash_commands
    }

    /// Read-only list of execution planes registered on the runtime
    /// (`NativeSkarn` first, then sorted by plane id). Routes through
    /// `merged_planes()` so callers never observe stale `cached_planes`.
    pub fn available_planes(&self) -> Vec<skarn_protocol::PlaneDescriptor> {
        self.merged_planes()
            .into_iter()
            .map(|m| m.descriptor)
            .collect()
    }

    /// Zero-clone slice view of cached execution planes.
    pub fn available_planes_slice(&self) -> &[skarn_protocol::PlaneDescriptor] {
        &self.cached_planes
    }

    /// Read-only cached usage snapshot for `plane_id`.
    pub fn plane_usage(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> skarn_protocol::PlaneUsageSnapshotDto {
        self.plane_usage
            .get(plane_id)
            .cloned()
            .unwrap_or_else(|| self.runtime.plane_usage(plane_id))
    }

    /// Whether an explicit `RefreshPlaneUsage` request is currently in flight for `plane_id`.
    pub fn is_plane_usage_refreshing(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        self.plane_usage_refreshing.contains(plane_id)
    }

    /// Returns `true` when `plane_id` has no cached usage snapshot, lacks a
    /// timestamp, or is at least [`PLANE_USAGE_STALE_AFTER_SECS`] (60s) old.
    pub fn is_plane_usage_stale(
        &self,
        plane_id: &skarn_protocol::PlaneId,
        now_epoch_secs: i64,
    ) -> bool {
        match self.plane_usage.get(plane_id) {
            Some(snap) => match snap.updated_at_epoch_secs {
                Some(ts) => now_epoch_secs.saturating_sub(ts) >= PLANE_USAGE_STALE_AFTER_SECS,
                None => true,
            },
            None => true,
        }
    }

    /// Dispatch a non-blocking TTL-cached background usage refresh (`force = false`)
    /// when `plane_id` is an authenticated active-quota plane (`AntigravityAcp` or
    /// `CodexAppServer`), is not already refreshing, and its cached snapshot is
    /// missing or older than [`PLANE_USAGE_STALE_AFTER_SECS`].
    /// Returns `true` only when a refresh was dispatched.
    pub fn refresh_plane_usage_if_stale_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        now_epoch_secs: i64,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.plane_usage_refreshing.contains(&plane_id) {
            return false;
        }
        let Some(merged) = self.merged_plane(&plane_id) else {
            return false;
        };
        let is_active_quota_plane = matches!(
            merged.descriptor.kind,
            skarn_protocol::PlaneKind::AntigravityAcp | skarn_protocol::PlaneKind::CodexAppServer
        );
        if !is_active_quota_plane || !merged.is_authenticated() {
            return false;
        }
        if !self.is_plane_usage_stale(&plane_id, now_epoch_secs) {
            return false;
        }
        self.plane_usage_refreshing.insert(plane_id.clone());
        if self
            .runtime
            .refresh_plane_usage_if_stale(&plane_id)
            .is_err()
        {
            self.plane_usage_refreshing.remove(&plane_id);
            return false;
        }
        cx.notify();
        true
    }

    /// Request an explicit usage refresh for `plane_id` (bypasses TTL cache).
    pub fn refresh_plane_usage_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        if self.plane_usage_refreshing.contains(&plane_id) {
            return Ok(());
        }
        self.plane_usage_refreshing.insert(plane_id.clone());
        let env = self.envelope(
            FrontendCommand::RefreshPlaneUsage {
                plane_id: plane_id.clone(),
            },
            None,
        );
        let res = self.runtime.dispatch_result(env);
        if res.is_err() {
            self.plane_usage_refreshing.remove(&plane_id);
        }
        cx.notify();
        res.map(|_| ())
    }

    #[cfg(test)]
    pub(crate) fn set_plane_usage_for_test(
        &mut self,
        snapshot: skarn_protocol::PlaneUsageSnapshotDto,
        cx: &mut Context<Self>,
    ) {
        self.plane_usage_refreshing.remove(&snapshot.plane_id);
        match snapshot.status {
            skarn_protocol::PlaneUsageStatus::AuthRequired => {
                let already_authed = self
                    .plane_updates
                    .get(&snapshot.plane_id)
                    .is_some_and(|u| u.auth_state == skarn_protocol::PlaneAuthState::Authenticated);
                if !already_authed {
                    self.plane_auth_required.insert(snapshot.plane_id.clone());
                }
            }
            skarn_protocol::PlaneUsageStatus::Available => {
                self.plane_auth_required.remove(&snapshot.plane_id);
            }
            _ => {}
        }
        self.plane_usage.insert(snapshot.plane_id.clone(), snapshot);
        self.sync_cached_planes_from_updates();
        cx.notify();
    }

    /// Number of installed external planes currently reporting `UpdateAvailable`.
    pub fn plane_updates_available_count(&self) -> usize {
        self.plane_updates
            .values()
            .filter(|info| info.state == skarn_protocol::PlaneUpdateState::UpdateAvailable)
            .count()
    }

    /// Whether an external plane version check is currently running.
    pub fn is_plane_updates_checking(&self) -> bool {
        self.plane_updates_checking
    }

    /// Whether a local plane re-detection probe is currently running.
    pub fn is_plane_redetecting(&self) -> bool {
        self.plane_redetecting
    }

    /// Whether the canonical merged plane view reports native sign-in required for `plane_id`.
    pub fn is_plane_auth_required(&self, plane_id: &skarn_protocol::PlaneId) -> bool {
        if let Some(merged) = self.merged_plane(plane_id) {
            return merged.is_auth_required();
        }
        self.plane_updates
            .get(plane_id)
            .is_some_and(|u| u.auth_state == skarn_protocol::PlaneAuthState::AuthRequired)
    }
}
