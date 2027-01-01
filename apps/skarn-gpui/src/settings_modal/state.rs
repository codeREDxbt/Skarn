use super::*;

impl SettingsModalView {
    pub fn new(bridge: Entity<RuntimeBridge>, cx: &mut Context<Self>) -> Self {
        let (
            theme,
            current_url,
            overrides,
            initial_focused_plane,
            initial_settings_open,
            initial_agy_flow,
        ) = bridge.read_with(cx, |b, _| {
            (
                b.theme(),
                b.api_key_status().base_url,
                b.plane_binary_overrides(),
                b.settings_focused_plane.clone(),
                b.settings_open,
                b.merged_plane(&PlaneId::antigravity_acp())
                    .map(|m| m.login_flow)
                    .unwrap_or_default(),
            )
        });
        let bridge_url = bridge.clone();
        let base_url_input = cx.new(|cx| {
            StudioTextInput::new(
                "settings-base-url-input",
                "https://api.openai.com/v1",
                theme,
                cx,
            )
            .with_value(current_url)
            .with_monospace(true)
            .on_change(move |_, _, cx| {
                bridge_url.update(cx, |b, cx| b.clear_provider_feedback(cx));
            })
        });
        let bridge_key = bridge.clone();
        let api_key_input = cx.new(|cx| {
            StudioTextInput::new("settings-api-key-input", "Paste API key…", theme, cx)
                .with_masked(true)
                .with_monospace(true)
                .on_change(move |_, _, cx| {
                    bridge_key.update(cx, |b, cx| b.clear_provider_feedback(cx));
                })
        });
        let weak_self = cx.entity().downgrade();
        let model_filter_input = cx.new(|cx| {
            StudioTextInput::new("settings-model-filter-input", "Filter models…", theme, cx)
                .with_compact(true)
                .with_monospace(true)
                .on_change(move |val, _, cx| {
                    let _ = weak_self.update(cx, |this, cx| {
                        this.model_filter_query = val.to_string();
                        cx.notify();
                    });
                })
        });

        let mut plane_path_inputs = BTreeMap::new();
        for (pid, kind) in [
            (PlaneId::antigravity_acp(), PlaneKind::AntigravityAcp),
            (PlaneId::claude_agent_cli(), PlaneKind::ClaudeAgentCli),
            (PlaneId::codex_app_server(), PlaneKind::CodexAppServer),
            (PlaneId::gemini_cli_acp(), PlaneKind::GeminiCliAcp),
        ] {
            let initial_val = overrides.get_for_plane(&pid).unwrap_or("").to_string();
            let input_id = format!("settings-plane-path-{}", pid.as_str());
            let placeholder = plane_placeholder_path(kind);
            let input = cx.new(|cx| {
                StudioTextInput::new(input_id, placeholder, theme, cx)
                    .with_value(initial_val)
                    .with_compact(true)
                    .with_monospace(true)
            });
            plane_path_inputs.insert(pid, input);
        }

        let weak_for_code_change = cx.entity().downgrade();
        let weak_for_code_submit = cx.entity().downgrade();
        let antigravity_login_code_input = cx.new(|cx| {
            StudioTextInput::new(
                "settings-antigravity-login-code-input",
                "Paste code or redirect URL…",
                theme,
                cx,
            )
            .with_compact(true)
            .with_monospace(true)
            .on_change(move |val, _, cx| {
                let is_empty = val.trim().is_empty();
                let _ = weak_for_code_change.update(cx, |this, cx| {
                    this.antigravity_login_code_empty = is_empty;
                    if !is_empty {
                        this.antigravity_login_validation_err = None;
                    }
                    cx.notify();
                });
            })
            .on_submit(move |_, _, cx| {
                let _ = weak_for_code_submit.update(cx, |this, cx| {
                    this.submit_antigravity_login_code(cx);
                });
            })
        });

        let mut expanded_planes = HashSet::new();
        if let Some(pid) = initial_focused_plane {
            expanded_planes.insert(pid);
            bridge.update(cx, |b, _| {
                let _ = b.take_settings_focused_plane();
            });
        }
        let initial_agy_login_active = !matches!(initial_agy_flow, PlaneLoginFlowState::Idle);
        if initial_agy_login_active {
            expanded_planes.insert(PlaneId::antigravity_acp());
        }

        let initial_observer_key = bridge.read(cx).settings_observer_key();
        let initial_theme_variant = theme.variant;
        cx.observe(&bridge, |this, bridge, cx| {
            let (key, t, focused, settings_open, agy_flow) = bridge.read_with(cx, |b, _| {
                (
                    b.settings_observer_key(),
                    b.theme(),
                    b.settings_focused_plane.clone(),
                    b.settings_open,
                    b.merged_plane(&PlaneId::antigravity_acp())
                        .map(|m| m.login_flow)
                        .unwrap_or_default(),
                )
            });
            let closed_modal = this.was_settings_open && !settings_open;
            if closed_modal {
                this.clear_antigravity_login_input(cx);
            }
            this.was_settings_open = settings_open;

            let had_focus = if let Some(pid) = focused {
                this.expanded_planes.insert(pid);
                bridge.update(cx, |b, _| {
                    let _ = b.take_settings_focused_plane();
                });
                true
            } else {
                false
            };

            let agy_active = !matches!(agy_flow, PlaneLoginFlowState::Idle);
            let agy_transition = agy_active != this.last_antigravity_login_active;
            if agy_active && !this.last_antigravity_login_active {
                this.expanded_planes.insert(PlaneId::antigravity_acp());
            } else if !agy_active && this.last_antigravity_login_active {
                this.clear_antigravity_login_input(cx);
            }
            this.last_antigravity_login_active = agy_active;

            if t.variant != this.last_theme_variant {
                this.last_theme_variant = t.variant;
                this.base_url_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.api_key_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.model_filter_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                this.antigravity_login_code_input
                    .update(cx, |inp, cx| inp.set_theme(t, cx));
                for inp in this.plane_path_inputs.values() {
                    inp.update(cx, |i, cx| i.set_theme(t, cx));
                }
            }
            if !had_focus && !closed_modal && !agy_transition && key == this.last_observer_key {
                return;
            }
            this.last_observer_key = key;
            cx.notify();
        })
        .detach();

        Self {
            bridge,
            base_url_input,
            api_key_input,
            model_filter_input,
            plane_path_inputs,
            antigravity_login_code_input,
            antigravity_login_code_empty: true,
            antigravity_login_validation_err: None,
            was_settings_open: initial_settings_open,
            last_antigravity_login_active: initial_agy_login_active,
            expanded_planes,
            expanded_manual_planes: HashSet::new(),
            expanded_install_errors: HashSet::new(),
            confirm_uninstall_targets: BTreeMap::new(),
            pending_trust_prompt_mode: None,
            model_filter_query: String::new(),
            selected_preset: None,
            reveal_key: false,
            highlights_expanded: false,
            content_scroll: gpui::ScrollHandle::new(),
            last_observer_key: initial_observer_key,
            last_theme_variant: initial_theme_variant,
            #[cfg(test)]
            bounds_capture: std::rc::Rc::new(std::cell::RefCell::new(
                SettingsBoundsCapture::default(),
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn is_plane_expanded(&self, plane_id: &PlaneId) -> bool {
        self.expanded_planes.contains(plane_id)
    }

    #[cfg(test)]
    pub(crate) fn content_scroll_handle(&self) -> gpui::ScrollHandle {
        self.content_scroll.clone()
    }

    #[cfg(test)]
    pub(crate) fn bounds_snapshot(&self) -> SettingsBoundsCapture {
        self.bounds_capture.borrow().clone()
    }

    pub fn sync_from_runtime(&mut self, cx: &mut Context<Self>) {
        let url = self.bridge.read(cx).api_key_status().base_url;
        if self.base_url_input.read(cx).value().is_empty() && !url.is_empty() {
            self.base_url_input
                .update(cx, |inp, cx| inp.set_value(url, cx));
        }
    }
}
