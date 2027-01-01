use super::*;

impl RuntimeBridge {
    pub(super) fn persisted_last_execution_plane_id(&self) -> Option<skarn_protocol::PlaneId> {
        let raw = self
            .bootstrap
            .settings
            .last_execution_plane
            .as_deref()?
            .trim();
        if raw.is_empty() {
            return None;
        }
        skarn_protocol::PlaneId::new(raw).ok()
    }

    pub(super) fn resolved_draft_plane(&self) -> skarn_protocol::PlaneDescriptor {
        let candidate = self
            .draft_plane_id
            .clone()
            .or_else(|| self.persisted_last_execution_plane_id());
        if let Some(pid) = candidate {
            if let Some(merged) = self.merged_plane(&pid) {
                if merged.is_ready() {
                    return merged.descriptor;
                }
            }
        }
        self.merged_plane(&skarn_protocol::PlaneId::native_skarn())
            .map(|m| m.descriptor)
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn)
    }

    pub(super) fn persist_last_execution_plane(&mut self, plane_id: &skarn_protocol::PlaneId) {
        let value = plane_id.as_str().to_owned();
        let env = self.envelope(
            FrontendCommand::SettingsUpdate {
                patch: SettingsPatchDto {
                    last_execution_plane: Some(value.clone()),
                    ..Default::default()
                },
            },
            None,
        );
        if self.runtime.dispatch_result(env).is_ok() {
            self.bootstrap.settings.last_execution_plane = Some(value);
        }
    }

    pub(super) fn validate_plane_selectable(
        &self,
        plane_id: &skarn_protocol::PlaneId,
    ) -> Result<MergedPlaneView, ProtocolErrorDto> {
        let Some(merged) = self.merged_plane(plane_id) else {
            return Err(ProtocolErrorDto::new(
                "plane_not_found",
                "Execution plane is not registered.",
                false,
            ));
        };
        if !merged.is_installed() {
            return Err(ProtocolErrorDto::new(
                "plane_unavailable",
                "Install this execution plane before selecting it.",
                false,
            ));
        }
        if merged.is_auth_required() {
            return Err(ProtocolErrorDto::new(
                "plane_auth_required",
                "Sign in to this execution plane before selecting it.",
                false,
            ));
        }
        Ok(merged)
    }

    /// Read-only descriptor for the active session's execution plane (or the
    /// draft/persisted default plane when `active_session_id == None`), falling
    /// back cleanly to `NativeSkarn` if uninstalled or `AuthRequired`.
    pub fn active_session_plane(&self) -> skarn_protocol::PlaneDescriptor {
        let Some(session_id) = self.active_session_id.as_ref() else {
            return self.resolved_draft_plane();
        };
        if let Some(session) = self
            .snapshot
            .sessions
            .iter()
            .find(|s| &s.session_id == session_id)
        {
            if let Some(found) = self
                .merged_plane(&session.plane_id)
                .map(|m| m.descriptor)
                .filter(|p| p.available)
            {
                return found;
            }
            return skarn_protocol::PlaneDescriptor::native_skarn();
        }
        self.merged_plane(&skarn_protocol::PlaneId::native_skarn())
            .map(|m| m.descriptor)
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn)
    }

    /// Return the active session's resolved plane descriptor and active cold-start
    /// launch state, if currently launching. Reads from `cached_planes`.
    pub fn active_session_launch_state(
        &self,
    ) -> Option<(
        skarn_protocol::PlaneDescriptor,
        skarn_protocol::PlaneLaunchStateDto,
    )> {
        let session = self.active_session()?;
        let launch = session.launch_state.clone()?;
        let plane = self
            .cached_planes
            .iter()
            .find(|p| p.id == launch.plane_id)
            .cloned()
            .unwrap_or_else(skarn_protocol::PlaneDescriptor::native_skarn);
        Some((plane, launch))
    }

    /// Check whether `model_id` belongs to `plane`'s catalog/aliases so a stale
    /// cross-plane model (e.g. Gemini after switching to Claude) is never shown
    /// or dispatched.
    pub fn is_model_valid_for_plane(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: &str,
    ) -> bool {
        let trimmed = model_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        if plane.id.is_native_skarn() {
            let catalog = self.available_models();
            return catalog.is_empty() || catalog.iter().any(|m| m.id == trimmed);
        }
        if !plane.models.is_empty() {
            return plane.models.iter().any(|m| m.id == trimmed);
        }
        let aliases = skarn_runtime::evergreen_plane_model_aliases(&plane.id);
        if !aliases.is_empty() {
            return aliases.iter().any(|m| m.id == trimmed);
        }
        // No live catalog or static aliases yet: block obvious cross-plane IDs.
        let lower = trimmed.to_ascii_lowercase();
        let leaf = lower.rsplit_once('/').map(|(_, l)| l).unwrap_or(&lower);
        match plane.kind {
            skarn_protocol::PlaneKind::ClaudeAgentCli => {
                leaf.starts_with("claude")
                    || matches!(
                        leaf,
                        "sonnet" | "opus" | "haiku" | "fable" | "opusplan" | "best"
                    )
            }
            skarn_protocol::PlaneKind::CodexAppServer => {
                leaf.starts_with("gpt")
                    || leaf.starts_with("codex")
                    || leaf.starts_with("o1")
                    || leaf.starts_with("o3")
                    || leaf.starts_with("o4")
                    || leaf.starts_with("o5")
                    || leaf.starts_with("computer-use")
            }
            skarn_protocol::PlaneKind::GeminiCliAcp => leaf.starts_with("gemini"),
            skarn_protocol::PlaneKind::AntigravityAcp => {
                leaf.starts_with("gemini") || leaf.starts_with("claude")
            }
            skarn_protocol::PlaneKind::NativeSkarn | _ => true,
        }
    }

    /// Reconcile the active `model_id` for `plane` with priority:
    /// 1. `current` if valid for `plane`
    /// 2. `last_model_by_plane[plane.id]` if valid for `plane`
    /// 3. `plane`'s first discovered model or evergreen alias
    /// 4. For `NativeSkarn`: `selected_model_id` -> `bootstrap.active_model_id` -> first BYOK model.
    pub fn reconcile_model_for_plane(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        current: Option<&str>,
    ) -> Option<String> {
        if let Some(cur) = current {
            if self.is_model_valid_for_plane(plane, cur) {
                return Some(cur.to_string());
            }
        }
        if let Some(last) = self.last_model_by_plane.get(&plane.id) {
            if self.is_model_valid_for_plane(plane, last) {
                return Some(last.clone());
            }
        }
        if plane.id.is_native_skarn() {
            return self
                .selected_model_id
                .clone()
                .filter(|id| self.is_model_valid_for_plane(plane, id))
                .or_else(|| {
                    self.bootstrap
                        .active_model_id
                        .clone()
                        .filter(|id| self.is_model_valid_for_plane(plane, id))
                })
                .or_else(|| self.available_models().first().map(|m| m.id.clone()));
        }
        if let Some(first_live) = plane.models.first() {
            return Some(first_live.id.clone());
        }
        skarn_runtime::evergreen_plane_model_aliases(&plane.id)
            .into_iter()
            .next()
            .map(|m| m.id)
    }

    /// Assign the active session's execution plane (or update & persist the
    /// draft default plane when `active_session_id == None` with zero ghost
    /// sessions and zero error toasts). Immediately reconciles `model_id`
    /// against the target plane's catalog.
    pub fn set_session_plane(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_plane = self.active_session_plane();
        let prev_model = self.effective_model_id();
        if let Some(ref m) = prev_model {
            if self.is_model_valid_for_plane(&prev_plane, m) {
                self.last_model_by_plane
                    .insert(prev_plane.id.clone(), m.clone());
            }
        }

        let Some(session_id) = self.active_session_id.clone() else {
            let merged = self.validate_plane_selectable(&plane_id)?;
            let changed_plane = prev_plane.id != plane_id;
            if let Some(ref m) = prev_model {
                if let Some(eff) = self.draft_reasoning_effort.as_deref() {
                    let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(m));
                    if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                        self.last_effort_by_plane_model
                            .insert((prev_plane.id.clone(), m.to_ascii_lowercase()), valid);
                    }
                }
            }
            self.draft_plane_id = Some(plane_id.clone());
            if changed_plane {
                let next_model = self.reconcile_model_for_plane(&merged.descriptor, None);
                self.draft_reasoning_effort = self.reconcile_reasoning_effort_for_plane_model(
                    &merged.descriptor,
                    next_model.as_deref(),
                );
                self.draft_model_id = next_model;
            }
            self.last_error = None;
            self.persist_last_execution_plane(&plane_id);
            return Ok(());
        };
        if let Some(ref m) = prev_model {
            if let Some(eff) = self
                .active_session()
                .and_then(|s| s.reasoning_effort.as_deref())
            {
                let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(m));
                if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                    self.last_effort_by_plane_model
                        .insert((prev_plane.id.clone(), m.to_ascii_lowercase()), valid);
                }
            }
        }
        let env = self.envelope(
            FrontendCommand::SetSessionPlane {
                session_id: session_id.clone(),
                plane_id: plane_id.clone(),
            },
            Some(session_id.clone()),
        );
        self.runtime.dispatch_result(env)?;
        if let Some(merged) = self.merged_plane(&plane_id) {
            let next_model = self.reconcile_model_for_plane(&merged.descriptor, None);
            if !plane_id.is_native_skarn() {
                let _ = self
                    .runtime
                    .set_session_model_only(&session_id, next_model.as_deref());
                if let Some(ref m) = next_model {
                    self.last_model_by_plane.insert(plane_id.clone(), m.clone());
                }
            }
            let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                &merged.descriptor,
                next_model.as_deref(),
            );
            self.dispatch_session_reasoning_effort(&session_id, next_effort);
        }
        self.resync_from_runtime();
        Ok(())
    }

    /// Assign the active session's execution plane and notify GPUI observers.
    pub fn set_session_plane_with_cx(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let res = self.set_session_plane(plane_id);
        if let Err(ref err) = res {
            self.push_toast(
                ToastTone::Warn,
                "Could not switch execution plane",
                Some(err.message.clone()),
                None,
                cx,
            );
        }
        cx.notify();
        res
    }
}
