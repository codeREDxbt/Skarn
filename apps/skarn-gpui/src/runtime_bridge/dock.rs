use super::*;

impl RuntimeBridge {
    // -----------------------------------------------------------------------
    // Stage G5: Terminal, Workflows, Decisions, Toasts, Sound & Live Browser
    // -----------------------------------------------------------------------

    pub fn set_sound_cues_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.sound_cues_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_rich_composer_enabled(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.rich_composer_enabled = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    pub fn set_auto_open_task_list(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.auto_open_task_list = enabled;
        self.save_gpui_preferences();
        cx.notify();
    }

    /// Open the integrated terminal inside `Skarn — Agents`'s Right Inspector (`Terminal` tab)
    /// and execute `command` in the active shell PTY. Creates a session on demand if none exists.
    pub fn run_command_in_terminal(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let payload = if trimmed.ends_with('\n') || trimmed.ends_with('\r') {
            trimmed.to_string()
        } else {
            format!("{trimmed}\r")
        };
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &payload);
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &payload);
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(payload);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
    }

    /// Open Skarn's terminal pane with `command` staged at the prompt (NO trailing Enter)
    /// so the user can review and confirm before running. Never executes silently.
    pub fn open_terminal_ready_with_command(&mut self, command: &str, cx: &mut Context<Self>) {
        let trimmed = command.trim();
        if trimmed.is_empty() {
            return;
        }
        self.settings_open = false;
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        let staged = trimmed.replace(['\r', '\n'], " ");
        if let Some(term_id) = self.active_terminal_id.clone() {
            if self.terminals.iter().any(|t| t.terminal_id == term_id) {
                self.send_terminal_input(&term_id, &staged);
                self.push_toast(
                    ToastTone::Info,
                    "Ready in terminal",
                    Some("Review the command and press Enter to run.".into()),
                    None,
                    cx,
                );
                cx.notify();
                return;
            }
        }
        if let Some(first_id) = self.terminals.first().map(|t| t.terminal_id.clone()) {
            self.active_terminal_id = Some(first_id.clone());
            self.send_terminal_input(&first_id, &staged);
            self.push_toast(
                ToastTone::Info,
                "Ready in terminal",
                Some("Review the command and press Enter to run.".into()),
                None,
                cx,
            );
            cx.notify();
            return;
        }
        self.pending_terminal_command = Some(staged);
        let cols = self.last_terminal_cols;
        let rows = self.last_terminal_rows;
        self.create_terminal(cols, rows, cx);
        self.push_toast(
            ToastTone::Info,
            "Ready in terminal",
            Some("Review the command and press Enter to run.".into()),
            None,
            cx,
        );
    }

    pub fn set_window_focused(&mut self, focused: bool) {
        self.window_focused = focused;
    }

    pub fn push_toast(
        &mut self,
        tone: ToastTone,
        title: impl Into<String>,
        detail: Option<String>,
        cue: Option<SoundCue>,
        cx: &mut Context<Self>,
    ) {
        let now = std::time::Instant::now();
        self.toasts.push(tone, title, detail, now);
        if let Some(c) = cue {
            play_cue(c, self.sound_cues_enabled);
        }
        self.ensure_toast_timer(cx);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn dismiss_toast(&mut self, id: u64, cx: &mut Context<Self>) {
        self.toasts.dismiss(id);
        crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
        cx.notify();
    }

    pub fn hover_toast(&mut self, id: u64, hovered: bool, cx: &mut Context<Self>) {
        if self
            .toasts
            .set_hovered(id, hovered, std::time::Instant::now())
            && !hovered
        {
            self.ensure_toast_timer(cx);
        }
    }

    fn ensure_toast_timer(&mut self, cx: &mut Context<Self>) {
        if self.toasts.is_empty() || self.toasts.all_hovered() {
            return;
        }
        self._toast_task = cx.spawn(
            async move |this: WeakEntity<Self>, cx: &mut AsyncApp| loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let keep_going = this
                    .update(cx, |bridge, cx| {
                        if bridge.toasts.tick(std::time::Instant::now()) {
                            crate::perf::record_bridge_notify(crate::perf::NotifyTrigger::Toast);
                            cx.notify();
                        }
                        !bridge.toasts.is_empty() && !bridge.toasts.all_hovered()
                    })
                    .unwrap_or(false);
                if !keep_going {
                    break;
                }
            },
        );
    }

    pub fn set_agents_sidebar_tab(&mut self, tab: AgentsSidebarTab, cx: &mut Context<Self>) {
        self.agents_sidebar_tab = tab;
        cx.notify();
    }

    pub fn toggle_bottom_dock(&mut self, cx: &mut Context<Self>) {
        self.bottom_dock_open = !self.bottom_dock_open;
        cx.notify();
    }

    pub fn open_bottom_dock_tab(&mut self, tab: BottomDockTab, cx: &mut Context<Self>) {
        self.bottom_dock_tab = tab;
        self.bottom_dock_open = true;
        cx.notify();
    }

    pub fn set_bottom_dock_height(&mut self, height_px: f32, cx: &mut Context<Self>) {
        self.bottom_dock_height_px =
            height_px.clamp(BOTTOM_DOCK_MIN_HEIGHT_PX, BOTTOM_DOCK_MAX_HEIGHT_PX);
        cx.notify();
    }

    pub fn open_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        self.inspector_open = true;
        self.inspector_overview_mode = false;
        self.inspector_tab = InspectorTab::Terminal;
        if let Some(sid) = self.active_session_id.clone() {
            self.inspector_pinned_closed_sessions.remove(&sid);
        }
        self.pending_terminal_focus = true;
        cx.notify();
    }

    pub fn toggle_inspector_terminal(&mut self, cx: &mut Context<Self>) {
        if self.inspector_open
            && !self.inspector_overview_mode
            && self.inspector_tab == InspectorTab::Terminal
        {
            self.inspector_open = false;
            if let Some(sid) = self.active_session_id.clone() {
                self.inspector_pinned_closed_sessions.insert(sid);
            }
            cx.notify();
        } else {
            self.open_inspector_terminal(cx);
        }
    }

    pub fn open_agents_decisions(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Decisions, cx);
    }

    pub fn open_agents_workflows(&mut self, cx: &mut Context<Self>) {
        self.set_inspector_tab(InspectorTab::Workflows, cx);
    }

    pub fn create_terminal(&mut self, cols: u16, rows: u16, cx: &mut Context<Self>) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalCreate {
                request_id: req_id,
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not open terminal",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn send_terminal_input(&mut self, terminal_id: &str, data: &str) {
        if let Err(err) = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalInput {
                terminal_id: terminal_id.to_string(),
                data: data.to_string(),
            },
            None,
        )) {
            self.last_error = Some(err.message);
        }
    }

    pub fn resize_terminal(&mut self, terminal_id: &str, cols: u16, rows: u16) {
        let safe_cols = cols.clamp(2, 1000);
        let safe_rows = rows.clamp(1, 1000);
        self.last_terminal_cols = safe_cols;
        self.last_terminal_rows = safe_rows;
        if let Some(term) = self
            .terminals
            .iter_mut()
            .find(|t| t.terminal_id == terminal_id)
        {
            if term.cols == safe_cols && term.rows == safe_rows {
                return;
            }
            term.resize(safe_cols, safe_rows);
        }
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalResize {
                terminal_id: terminal_id.to_string(),
                cols: safe_cols,
                rows: safe_rows,
            },
            None,
        ));
    }

    pub fn close_terminal(&mut self, terminal_id: &str, cx: &mut Context<Self>) {
        let _ = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::TerminalClose {
                terminal_id: terminal_id.to_string(),
            },
            None,
        ));
        if let Some(pos) = self
            .terminals
            .iter()
            .position(|t| t.terminal_id == terminal_id)
        {
            self.terminals.remove(pos);
            if self.active_terminal_id.as_deref() == Some(terminal_id) {
                self.active_terminal_id = self
                    .terminals
                    .get(pos.min(self.terminals.len().saturating_sub(1)))
                    .map(|t| t.terminal_id.clone());
            }
        }
        cx.notify();
    }

    pub fn select_terminal(&mut self, terminal_id: String, cx: &mut Context<Self>) {
        self.active_terminal_id = Some(terminal_id);
        cx.notify();
    }

    pub fn run_workflow_spec(&mut self, spec: WorkflowSpecDto, cx: &mut Context<Self>) {
        let req_id = Self::next_request_id();
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowRun {
                request_id: req_id,
                spec,
            },
            None,
        ));
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Workflow could not start",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn stop_workflow(&mut self, run_id: &str, cx: &mut Context<Self>) {
        let Some(req_id) = self.workflow_request_ids.get(run_id).cloned() else {
            return;
        };
        let res = self.runtime.dispatch_result(
            self.envelope(FrontendCommand::WorkflowStop { request_id: req_id }, None),
        );
        if let Err(err) = res {
            self.push_toast(
                ToastTone::Error,
                "Could not stop workflow",
                Some(err.message),
                Some(SoundCue::Error),
                cx,
            );
        }
        cx.notify();
    }

    pub fn answer_workflow_approval(
        &mut self,
        request_id: RequestId,
        approval_id: ApprovalId,
        decision: DecisionDto,
        cx: &mut Context<Self>,
    ) {
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::WorkflowDecision {
                request_id,
                approval_id: approval_id.clone(),
                decision,
            },
            None,
        ));
        if res.is_ok() {
            self.workflow_approvals
                .retain(|a| a.approval_id != approval_id);
        }
        cx.notify();
    }

    pub fn select_workflow_run(&mut self, run_id: String, cx: &mut Context<Self>) {
        self.active_workflow_run_id = Some(run_id);
        cx.notify();
    }

    pub fn revoke_scoped_grant(
        &mut self,
        action_class: ActionClassDto,
        target_pattern: String,
        session_scoped: bool,
        cx: &mut Context<Self>,
    ) {
        let sid = if session_scoped {
            self.active_session_id.clone()
        } else {
            None
        };
        let res = self.runtime.dispatch_result(self.envelope(
            FrontendCommand::RevokeScopedGrant {
                session_id: sid,
                action_class,
                target_pattern: target_pattern.clone(),
            },
            self.active_session_id.clone(),
        ));
        match res {
            Ok(_) => {
                self.scoped_grants.retain(|g| {
                    !(g.action_class == action_class && g.target_pattern == target_pattern)
                });
                self.push_toast(
                    ToastTone::Ok,
                    "Grant revoked",
                    Some(target_pattern),
                    None,
                    cx,
                );
            }
            Err(err) => {
                self.push_toast(
                    ToastTone::Error,
                    "Could not revoke grant",
                    Some(err.message),
                    Some(SoundCue::Error),
                    cx,
                );
            }
        }
        self.resync_from_runtime();
        cx.notify();
    }
}
