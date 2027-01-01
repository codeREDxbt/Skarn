use super::*;

impl RuntimeBridge {
    pub fn effective_model_id(&self) -> Option<String> {
        if let Some(session) = self.active_session() {
            let session_plane = self.active_session_plane();
            if !session_plane.id.is_native_skarn() {
                return self.reconcile_model_for_plane(&session_plane, session.model_id.as_deref());
            }
            if let Some(ref model_id) = session.model_id {
                if self.is_model_valid_for_plane(&session_plane, model_id) {
                    return Some(model_id.clone());
                }
            }
            return self.reconcile_model_for_plane(&session_plane, None);
        }
        let draft_plane = self.resolved_draft_plane();
        self.reconcile_model_for_plane(&draft_plane, self.draft_model_id.as_deref())
    }

    fn plane_model_dto_for(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: &str,
    ) -> Option<skarn_protocol::PlaneModelOptionDto> {
        if let Some(m) = plane.models.iter().find(|m| m.id == model_id) {
            return Some(m.clone());
        }
        if plane.models.is_empty() {
            return skarn_runtime::evergreen_plane_model_aliases(&plane.id)
                .into_iter()
                .find(|m| m.id == model_id);
        }
        None
    }

    pub fn reasoning_capability_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> ReasoningCapabilityDto {
        if plane.id.is_native_skarn() {
            if let Some(id) = model_id {
                if let Some(model) = self.models_slice().iter().find(|m| m.id == id) {
                    return model.reasoning_capability.clone();
                }
            }
        } else if let Some(id) = model_id {
            if let Some(dto) = self.plane_model_dto_for(plane, id) {
                if !dto.supported_efforts.is_empty() {
                    return ReasoningCapabilityDto {
                        kind: ReasoningKindDto::Levels,
                        supported_levels: dto.supported_efforts,
                        default_level: dto.default_effort,
                        mandatory: true,
                        supports_custom_passthrough: false,
                    };
                }
                if dto.effort.is_some() {
                    // Slug-grouped external plane models (e.g. Antigravity `-low`/`-high`)
                    // expose effort variants directly as separate model slugs.
                    return ReasoningCapabilityDto::default();
                }
            }
        }
        let Some(id) = model_id else {
            return ReasoningCapabilityDto::default();
        };
        let mut cap = skarn_ai::infer_reasoning_capability(id);
        let base_url = if plane.id.is_native_skarn() {
            self.bootstrap
                .active_provider_id
                .as_deref()
                .unwrap_or_default()
        } else {
            ""
        };
        skarn_ai::apply_provider_reasoning_policy(base_url, id, &mut cap);
        ReasoningCapabilityDto {
            kind: match cap.kind {
                skarn_ai::ReasoningKind::None => ReasoningKindDto::None,
                skarn_ai::ReasoningKind::Toggle => ReasoningKindDto::Toggle,
                skarn_ai::ReasoningKind::Levels => ReasoningKindDto::Levels,
                skarn_ai::ReasoningKind::Budget => ReasoningKindDto::Budget,
            },
            supported_levels: cap.supported_levels,
            default_level: cap.default_level,
            mandatory: cap.mandatory,
            supports_custom_passthrough: cap.supports_custom_passthrough,
        }
    }

    /// Reconcile the active reasoning effort for `(plane, model_id)`:
    /// 1. Last-used valid effort remembered for `(plane.id, model_id)`
    /// 2. Model's advertised default effort
    /// 3. First supported effort
    /// 4. `None` when the model exposes no effort control
    pub fn reconcile_reasoning_effort_for_plane_model(
        &self,
        plane: &skarn_protocol::PlaneDescriptor,
        model_id: Option<&str>,
    ) -> Option<String> {
        let cap = self.reasoning_capability_for_plane_model(plane, model_id);
        if cap.kind == ReasoningKindDto::None {
            return None;
        }
        if let Some(id) = model_id {
            if let Some(remembered) = self
                .last_effort_by_plane_model
                .get(&(plane.id.clone(), id.to_ascii_lowercase()))
            {
                if let Some(valid) =
                    resolve_effective_reasoning_effort(Some(remembered.as_str()), &cap)
                {
                    return Some(valid);
                }
            }
        }
        if let Some(ref default) = cap.default_level {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(default.as_str()), &cap) {
                return Some(valid);
            }
        }
        visible_reasoning_levels(&cap)
            .into_iter()
            .next()
            .map(|o| o.id)
    }

    pub(super) fn dispatch_session_reasoning_effort(
        &mut self,
        session_id: &SessionId,
        effort: Option<String>,
    ) {
        let env = self.envelope(
            FrontendCommand::SetSessionReasoningEffort {
                session_id: session_id.clone(),
                effort,
            },
            Some(session_id.clone()),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
    }

    pub fn active_reasoning_capability(&self) -> ReasoningCapabilityDto {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        self.reasoning_capability_for_plane_model(&plane, model_id.as_deref())
    }

    pub fn active_reasoning_effort(&self) -> Option<String> {
        let cap = self.active_reasoning_capability();
        let raw = self
            .active_session()
            .and_then(|s| s.reasoning_effort.as_deref())
            .or_else(|| {
                if self.active_session_id.is_none() {
                    self.draft_reasoning_effort.as_deref()
                } else {
                    None
                }
            })
            .filter(|s| !s.is_empty());
        let fallback = self.runtime.agent_preferences().default_reasoning_effort();
        if cap.kind != ReasoningKindDto::None {
            if let Some(raw_val) = raw {
                if let Some(exact) = cap
                    .supported_levels
                    .iter()
                    .find(|l| l.eq_ignore_ascii_case(raw_val.trim()))
                {
                    return Some(exact.clone());
                }
            }
            if raw.is_none() {
                if let Some(ref model_default) = cap.default_level {
                    if let Some(exact) =
                        resolve_effective_reasoning_effort(Some(model_default), &cap)
                    {
                        return Some(exact);
                    }
                }
            }
        }
        resolve_effective_reasoning_effort(raw.or(fallback.as_deref()), &cap)
    }

    pub fn active_context_metrics(&self) -> ContextWindowMetrics {
        let session = self.active_session();
        let fallback_window = self.active_model_ref().and_then(|m| m.context_window);
        compute_live_context_metrics(session, fallback_window, self.is_active_turn_running())
    }

    pub fn select_model(&mut self, model_id: String, cx: &mut Context<Self>) {
        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(skarn_protocol::PlaneId::native_skarn(), canonical.clone());
                if self.active_session_id.is_none()
                    && self.resolved_draft_plane().id.is_native_skarn()
                {
                    self.draft_model_id = Some(canonical.clone());
                }
                self.last_error = None;
                if let Some(sid) = self.active_session_id.clone() {
                    let has_turns = self
                        .active_session()
                        .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                    if has_turns {
                        let env = self.envelope(
                            FrontendCommand::HandoffSessionModel {
                                session_id: sid.clone(),
                                target_model_id: canonical,
                                compact: false,
                            },
                            Some(sid),
                        );
                        let res = self.runtime.dispatch_result(env);
                        self.record_result(res);
                    }
                }
            }
            Err(err) => {
                self.last_error = Some(err.message);
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }

    /// Atomically switch both execution plane and active model.
    ///
    /// When `active_session_id == None` (empty welcome screen), updates and persists
    /// the draft plane + model with zero error toast and zero empty ghost sessions.
    /// When `active_session_id == Some(id)`, switches the active session atomically
    /// and rolls back on failure.
    pub fn select_plane_and_model(
        &mut self,
        plane_id: skarn_protocol::PlaneId,
        model_id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), ProtocolErrorDto> {
        let prev_plane = self.active_session_plane();
        let prev_plane_id = prev_plane.id.clone();
        let prev_model_id = self.effective_model_id();
        if let Some(ref pm) = prev_model_id {
            let prev_eff = self
                .active_session()
                .and_then(|s| s.reasoning_effort.as_deref())
                .or_else(|| {
                    if self.active_session_id.is_none() {
                        self.draft_reasoning_effort.as_deref()
                    } else {
                        None
                    }
                });
            if let Some(eff) = prev_eff {
                let prev_cap = self.reasoning_capability_for_plane_model(&prev_plane, Some(pm));
                if let Some(valid) = resolve_effective_reasoning_effort(Some(eff), &prev_cap) {
                    self.last_effort_by_plane_model
                        .insert((prev_plane_id.clone(), pm.to_ascii_lowercase()), valid);
                }
            }
        }
        let switching_plane = prev_plane_id != plane_id;
        let has_session = self.active_session_id.is_some();

        if !has_session {
            let target_desc = match self.validate_plane_selectable(&plane_id) {
                Ok(merged) => merged.descriptor,
                Err(err) => {
                    if switching_plane {
                        self.push_toast(
                            ToastTone::Warn,
                            "Could not switch execution plane",
                            Some(err.message.clone()),
                            None,
                            cx,
                        );
                    }
                    cx.notify();
                    return Err(err);
                }
            };
            let prev_draft_plane = self.draft_plane_id.clone();
            let prev_draft_model = self.draft_model_id.clone();
            let prev_draft_effort = self.draft_reasoning_effort.clone();
            if plane_id.is_native_skarn() {
                match self.runtime.set_active_model(&model_id) {
                    Ok(canonical) => {
                        self.selected_model_id = Some(canonical.clone());
                        self.last_model_by_plane
                            .insert(plane_id.clone(), canonical.clone());
                        self.draft_plane_id = Some(plane_id.clone());
                        self.draft_reasoning_effort = self
                            .reconcile_reasoning_effort_for_plane_model(
                                &target_desc,
                                Some(&canonical),
                            );
                        self.draft_model_id = Some(canonical);
                        self.last_error = None;
                        self.persist_last_execution_plane(&plane_id);
                        cx.notify();
                        return Ok(());
                    }
                    Err(err) => {
                        self.draft_plane_id = prev_draft_plane;
                        self.draft_model_id = prev_draft_model;
                        self.draft_reasoning_effort = prev_draft_effort;
                        self.last_error = Some(err.message.clone());
                        cx.notify();
                        return Err(err);
                    }
                }
            }
            self.draft_plane_id = Some(plane_id.clone());
            self.draft_reasoning_effort =
                self.reconcile_reasoning_effort_for_plane_model(&target_desc, Some(&model_id));
            self.draft_model_id = Some(model_id.clone());
            self.last_model_by_plane.insert(plane_id.clone(), model_id);
            self.last_error = None;
            self.persist_last_execution_plane(&plane_id);
            cx.notify();
            return Ok(());
        }

        if switching_plane {
            if let Err(err) = self.set_session_plane(plane_id.clone()) {
                self.push_toast(
                    ToastTone::Warn,
                    "Could not switch execution plane",
                    Some(err.message.clone()),
                    None,
                    cx,
                );
                cx.notify();
                return Err(err);
            }
        }

        // External planes persist the session-scoped model directly without
        // mutating Native Skarn's global BYOK `settings.skarn.active_model`.
        if !plane_id.is_native_skarn() {
            let sid = self.active_session_id.clone().expect("checked above");
            match self.runtime.set_session_model_only(&sid, Some(&model_id)) {
                Ok(()) => {
                    self.last_model_by_plane
                        .insert(plane_id.clone(), model_id.clone());
                    if let Some(merged) = self.merged_plane(&plane_id) {
                        let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                            &merged.descriptor,
                            Some(&model_id),
                        );
                        self.dispatch_session_reasoning_effort(&sid, next_effort);
                    }
                    self.last_error = None;
                    self.resync_from_runtime();
                    cx.notify();
                    return Ok(());
                }
                Err(err) => {
                    if switching_plane {
                        let _ = self.set_session_plane(prev_plane_id);
                    }
                    self.last_error = Some(err.message.clone());
                    self.resync_from_runtime();
                    cx.notify();
                    return Err(err);
                }
            }
        }

        match self.runtime.set_active_model(&model_id) {
            Ok(canonical) => {
                self.selected_model_id = Some(canonical.clone());
                self.last_model_by_plane
                    .insert(plane_id.clone(), canonical.clone());
                self.last_error = None;
                if plane_id.is_native_skarn() {
                    if let Some(sid) = self.active_session_id.clone() {
                        if let Some(merged) = self.merged_plane(&plane_id) {
                            let next_effort = self.reconcile_reasoning_effort_for_plane_model(
                                &merged.descriptor,
                                Some(&canonical),
                            );
                            self.dispatch_session_reasoning_effort(&sid, next_effort);
                        }
                        let has_turns = self
                            .active_session()
                            .is_some_and(|s| !s.messages.is_empty() || !s.timeline.is_empty());
                        if has_turns {
                            let env = self.envelope(
                                FrontendCommand::HandoffSessionModel {
                                    session_id: sid.clone(),
                                    target_model_id: canonical,
                                    compact: false,
                                },
                                Some(sid),
                            );
                            let res = self.runtime.dispatch_result(env);
                            self.record_result(res);
                        }
                    }
                }
                self.resync_from_runtime();
                cx.notify();
                Ok(())
            }
            Err(err) => {
                // Roll back plane switch so plane_id and model_id remain atomic.
                if switching_plane {
                    let _ = self.set_session_plane(prev_plane_id);
                }
                self.last_error = Some(err.message.clone());
                self.resync_from_runtime();
                cx.notify();
                Err(err)
            }
        }
    }

    pub fn set_reasoning_effort(&mut self, effort: Option<String>, cx: &mut Context<Self>) {
        let plane = self.active_session_plane();
        let model_id = self.effective_model_id();
        let cap = self.reasoning_capability_for_plane_model(&plane, model_id.as_deref());
        let sanitized = effort
            .as_deref()
            .and_then(|e| resolve_effective_reasoning_effort(Some(e), &cap))
            .or(effort);
        if let (Some(ref m), Some(ref eff)) = (&model_id, &sanitized) {
            if let Some(valid) = resolve_effective_reasoning_effort(Some(eff.as_str()), &cap) {
                self.last_effort_by_plane_model
                    .insert((plane.id.clone(), m.to_ascii_lowercase()), valid);
            }
        }
        let Some(sid) = self.active_session_id.clone() else {
            self.draft_reasoning_effort = sanitized;
            cx.notify();
            return;
        };
        self.dispatch_session_reasoning_effort(&sid, sanitized);
        self.resync_from_runtime();
        cx.notify();
    }

    pub fn compact_active_context(&mut self, cx: &mut Context<Self>) {
        let Some(sid) = self.active_session_id.clone() else {
            return;
        };
        let Some(model_id) = self.effective_model_id() else {
            self.last_error = Some("Select a model before compacting context.".to_string());
            cx.notify();
            return;
        };
        let env = self.envelope(
            FrontendCommand::HandoffSessionModel {
                session_id: sid.clone(),
                target_model_id: model_id,
                compact: true,
            },
            Some(sid),
        );
        let res = self.runtime.dispatch_result(env);
        self.record_result(res);
        self.resync_from_runtime();
        cx.notify();
    }
}
