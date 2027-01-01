use super::*;

/// Flatten newlines and tabs so single-line status/tool rows always ellipsize cleanly.
pub(super) fn single_line_tool_hint(text: &str) -> String {
    if text.contains('\n') || text.contains('\r') || text.contains('\t') {
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    } else {
        text.to_string()
    }
}

fn tool_row_icon(tool: &ToolWorkItem) -> StudioIcon {
    if tool.policy_blocked || tool.is_err {
        return StudioIcon::Error;
    }
    match tool.tool_name.as_str() {
        "edit_file" | "write_file" | "apply_patch" => StudioIcon::Edit,
        "read_file" | "read" | "view_file" => StudioIcon::File,
        "list_dir" | "list_directory" | "find_files" | "glob" | "read_dir" => StudioIcon::Files,
        "search" | "grep" | "grep_search" | "search_files" | "ripgrep" | "web_search"
        | "search_web" | "fetch_url" | "web_fetch" => StudioIcon::Search,
        "bash" | "run_command" | "shell" | "execute" | "exec" | "terminal" => StudioIcon::Terminal,
        _ => StudioIcon::Code,
    }
}

fn tool_group_icon(tools: &[&ToolWorkItem], is_edit_group: bool) -> StudioIcon {
    if is_edit_group {
        return StudioIcon::Diff;
    }
    let mut saw_read = false;
    let mut saw_search = false;
    let mut saw_cmd = false;
    let mut saw_other = false;
    for tool in tools {
        match classify_completed_tool(tool) {
            Some(ToolActivityCategory::Read) => saw_read = true,
            Some(ToolActivityCategory::Search) => saw_search = true,
            Some(ToolActivityCategory::Command) => saw_cmd = true,
            Some(ToolActivityCategory::Edit) | Some(ToolActivityCategory::Other) | None => {
                saw_other = true;
            }
        }
    }
    let kinds = usize::from(saw_read)
        + usize::from(saw_search)
        + usize::from(saw_cmd)
        + usize::from(saw_other);
    if kinds == 1 {
        if saw_cmd {
            StudioIcon::Terminal
        } else if saw_search {
            StudioIcon::Search
        } else if saw_read {
            StudioIcon::File
        } else {
            StudioIcon::Files
        }
    } else {
        StudioIcon::Files
    }
}

impl TranscriptView {
    fn toggle_tool_group(&mut self, turn_id: &str, group_id: String, cx: &mut Context<Self>) {
        let expanding = if self.expanded_tool_groups.remove(&group_id) {
            false
        } else {
            self.expanded_tool_groups.insert(group_id.clone());
            true
        };
        let reduce_motion = cx.reduce_motion();
        let entry = self.tool_group_springs.entry(group_id).or_insert_with(|| {
            SpringValue::new(if expanding { 0.0 } else { 1.0 }, SpringConfig::SNAPPY)
        });
        entry.set_target(if expanding { 1.0 } else { 0.0 }, reduce_motion);
        if let Some(work_idx) = self.cached_items.iter().position(
            |it| matches!(it, TranscriptItem::AssistantWork { turn_id: tid, .. } if tid == turn_id),
        ) {
            self.splice_preserving_scroll(work_idx..work_idx + 1, 1);
        }
        cx.notify();
    }

    pub(super) fn render_tool_row(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if tool.tool_name == "spawn_subagent" {
            return self.render_subagent_chip(tool, t, cx);
        }
        let is_error = tool.policy_blocked || tool.is_err;
        let is_running = !tool.finished && !is_error;
        let status_color = if is_error {
            t.err
        } else if is_running {
            self.active_status_color(t)
        } else {
            t.ink_muted
        };
        let status_label = if tool.policy_blocked {
            "blocked"
        } else if tool.is_err {
            "error"
        } else if tool.finished {
            "done"
        } else {
            "running"
        };
        let row_icon = tool_row_icon(tool);
        let group_name = SharedString::from(format!("tool-row-grp-{}", tool.call_id));

        div()
            .id(SharedString::from(format!(
                "transcript-tool-row-{}",
                tool.call_id
            )))
            .debug_selector({
                let cid = tool.call_id.clone();
                move || format!("transcript-tool-row-{cid}")
            })
            .group(group_name.clone())
            .relative()
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_SM))
            .hover(|s| s.bg(t.surface.alpha(0.45)))
            .when(is_error, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(2.0))
                        .bottom(px(2.0))
                        .w(px(2.0))
                        .bg(t.err.alpha(0.55)),
                )
            })
            .flex()
            .flex_col()
            .gap(px(SPACE_HALF))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(icon(
                                row_icon,
                                ICON_SM,
                                if is_error {
                                    t.err
                                } else if is_running {
                                    status_color
                                } else {
                                    t.ink_muted
                                },
                            ))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .max_w(gpui::relative(0.62))
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(if is_error {
                                        t.err
                                    } else if is_running {
                                        t.ink_primary
                                    } else {
                                        t.ink_secondary
                                    })
                                    .child(tool.tool_name.clone()),
                            )
                            .child(
                                div()
                                    .debug_selector({
                                        let cid = tool.call_id.clone();
                                        move || format!("transcript-tool-row-hint-{cid}")
                                    })
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(FONT_MONO)
                                    .text_size(px(TYPE_META))
                                    .text_color(t.ink_muted)
                                    .child(single_line_tool_hint(&tool.target_hint())),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector({
                                let cid = tool.call_id.clone();
                                move || format!("transcript-tool-row-status-{cid}")
                            })
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_BADGE))
                            .text_color(status_color)
                            .when(tool.finished && !is_error, |el| {
                                el.opacity(0.72).group_hover(group_name, |s| s.opacity(1.0))
                            })
                            .child(status_label),
                    ),
            )
            .when_some(
                tool.result_summary
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty()),
                |el, summary| {
                    let preview = if summary.chars().count() > 240 {
                        let clipped: String = summary.chars().take(240).collect();
                        format!("{clipped}…")
                    } else {
                        summary.to_string()
                    };
                    el.child(
                        div()
                            .w_full()
                            .min_w_0()
                            .overflow_hidden()
                            .pl(px(SPACE_4))
                            .font_family(FONT_MONO)
                            .text_size(px(TYPE_META))
                            .text_color(if is_error {
                                t.err.alpha(0.9)
                            } else {
                                t.ink_muted
                            })
                            .child(preview),
                    )
                },
            )
            .into_any_element()
    }

    fn render_subagent_chip(
        &self,
        tool: &ToolWorkItem,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (parsed_mission, parsed_policy) = parse_spawn_subagent_args(&tool.args_summary);
        let live: Option<SubagentCardState> = self
            .bridge
            .read_with(cx, |b, _| b.find_subagent_for_tool(tool).cloned());
        let extracted_id = tool
            .result_summary
            .as_deref()
            .and_then(extract_subagent_id_from_tool_result);

        let mission = live
            .as_ref()
            .map(|s| s.mission.clone())
            .unwrap_or(parsed_mission);
        let policy = live.as_ref().map(|s| s.policy).unwrap_or(parsed_policy);
        let policy_label = match policy {
            SubagentPolicyDto::ReadOnly => "Read-Only",
            SubagentPolicyDto::Full => "Write",
        };

        // Determine honest terminal/live status matching SubagentTerminalStatus.
        let status_opt: Option<SubagentTerminalStatus> = if let Some(state) = live.as_ref() {
            state.status
        } else if tool.is_err || tool.policy_blocked {
            Some(SubagentTerminalStatus::Failed)
        } else if let Some(summary) = tool.result_summary.as_deref() {
            let lower = summary.to_ascii_lowercase();
            if lower.contains("iteration cap") {
                Some(SubagentTerminalStatus::IterationCapReached)
            } else if lower.contains("ended without completing") {
                Some(SubagentTerminalStatus::Failed)
            } else if lower.contains("started in the background") {
                None
            } else if tool.finished {
                Some(SubagentTerminalStatus::Completed)
            } else {
                None
            }
        } else if tool.finished {
            Some(SubagentTerminalStatus::Completed)
        } else {
            None
        };

        let (status_icon, status_label, status_color, status_bg) = match status_opt {
            None => (StudioIcon::Spinner, "Running", t.pyrite, t.faint),
            Some(SubagentTerminalStatus::Completed) => {
                (StudioIcon::Check, "Done", t.ink_muted, t.surface.alpha(0.5))
            }
            Some(SubagentTerminalStatus::IterationCapReached) => {
                (StudioIcon::Warning, "Cap Reached", t.warn, t.warn_well)
            }
            Some(SubagentTerminalStatus::Failed) => {
                (StudioIcon::Error, "Failed", t.err, t.err_well)
            }
            Some(SubagentTerminalStatus::Cancelled) => {
                (StudioIcon::Minus, "Cancelled", t.ink_muted, t.faint)
            }
        };

        let step_ratio = live
            .as_ref()
            .filter(|s| s.step > 0 || s.max_steps > 0)
            .map(SubagentCardState::step_ratio);
        let focus_target = live.as_ref().map(|s| s.id.clone()).or(extracted_id);

        div()
            .id(SharedString::from(format!(
                "subagent-chip-{}",
                tool.call_id
            )))
            .debug_selector({
                let cid = tool.call_id.clone();
                move || format!("subagent-chip-{cid}")
            })
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .px(px(SPACE_2))
            .py(px(SPACE_1))
            .rounded(px(RADIUS_SM))
            .hover(|s| s.bg(t.surface.alpha(0.45)))
            .cursor_pointer()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(SPACE_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                let target = focus_target.clone();
                this.bridge.update(cx, |b, cx| {
                    if let Some(id) = target {
                        b.focus_subagent(&id, cx);
                    } else {
                        b.set_inspector_tab(crate::runtime_bridge::InspectorTab::Agents, cx);
                    }
                });
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .child(icon(
                        StudioIcon::Spark,
                        ICON_SM,
                        if status_opt.is_none() {
                            t.pyrite
                        } else {
                            t.ink_muted
                        },
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .truncate()
                            .text_size(px(TYPE_UI))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink_secondary)
                            .child(single_line_tool_hint(&mission)),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_1))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_PILL))
                            .bg(t.surface.alpha(0.55))
                            .text_size(px(TYPE_BADGE))
                            .text_color(t.ink_muted)
                            .child(policy_label),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(SPACE_2))
                    .flex_shrink_0()
                    .when_some(step_ratio, |row, ratio| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(ratio),
                        )
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .px(px(SPACE_2))
                            .py(px(SPACE_HALF))
                            .rounded(px(RADIUS_PILL))
                            .bg(status_bg)
                            .flex()
                            .items_center()
                            .gap(px(SPACE_1))
                            .text_size(px(TYPE_BADGE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_color)
                            .child(if status_opt.is_none() {
                                crate::ui::spinner_icon(
                                    SharedString::from(format!("subagent-spin-{}", tool.call_id)),
                                    10.0,
                                    status_color,
                                    true,
                                    self.motion_reduce,
                                )
                            } else {
                                icon(status_icon, ICON_XS, status_color).into_any_element()
                            })
                            .child(status_label),
                    ),
            )
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_tool_group_row(
        &self,
        turn_id: &str,
        group_ix: usize,
        tools: &[&ToolWorkItem],
        is_edit_group: bool,
        t: StudioTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let group_id = format!("{turn_id}-g{group_ix}");
        let is_expanded = self.expanded_tool_groups.contains(&group_id);
        let group_progress = self
            .tool_group_springs
            .get(&group_id)
            .map(|s| s.value.clamp(0.0, 1.0))
            .unwrap_or(if is_expanded { 1.0 } else { 0.0 });
        let toggle_turn_id = turn_id.to_string();
        let toggle_group_id = group_id.clone();
        let selector_group_id = group_id.clone();
        let (summary_text, edit_totals) = if is_edit_group {
            summarize_completed_edit_group(tools)
        } else {
            (summarize_completed_activity_group(tools), None)
        };
        let group_icon = tool_group_icon(tools, is_edit_group);

        div()
            .id(SharedString::from(format!(
                "transcript-tool-group-{group_id}"
            )))
            .debug_selector(move || format!("transcript-tool-group-{selector_group_id}"))
            .w_full()
            .min_w_0()
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(format!(
                        "transcript-tool-group-toggle-{group_id}"
                    )))
                    .w_full()
                    .min_w_0()
                    .overflow_hidden()
                    .h(px(26.0))
                    .px(px(SPACE_2))
                    .rounded(px(RADIUS_SM))
                    .hover(|s| s.bg(t.surface.alpha(0.45)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(SPACE_2))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_tool_group(&toggle_turn_id, toggle_group_id.clone(), cx);
                    }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .flex()
                            .items_center()
                            .gap(px(SPACE_2))
                            .child(
                                icon(StudioIcon::ChevronRight, ICON_SM, t.ink_muted)
                                    .with_transformation(Transformation::rotate(radians(
                                        group_progress * std::f32::consts::FRAC_PI_2,
                                    ))),
                            )
                            .child(icon(group_icon, ICON_SM, t.ink_muted))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .truncate()
                                    .font_family(if is_edit_group { FONT_MONO } else { FONT_UI })
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_UI))
                                    .text_color(t.ink_muted)
                                    .child(summary_text),
                            ),
                    )
                    .when_some(edit_totals, |hdr, (add, del)| {
                        hdr.when(add > 0 || del > 0, |h| {
                            h.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .flex()
                                    .items_center()
                                    .gap(px(SPACE_1))
                                    .font_family(FONT_MONO)
                                    .font_features(tabular_nums())
                                    .text_size(px(TYPE_BADGE))
                                    .child(div().text_color(t.ok).child(format!("+{add}")))
                                    .child(div().text_color(t.err).child(format!("-{del}"))),
                            )
                        })
                    })
                    .when(edit_totals.is_none(), |hdr| {
                        hdr.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .font_family(FONT_MONO)
                                .font_features(tabular_nums())
                                .text_size(px(TYPE_BADGE))
                                .text_color(t.ink_muted)
                                .child(format!("{} steps", tools.len())),
                        )
                    }),
            )
            .when(is_expanded, |el| {
                el.child(
                    div()
                        .relative()
                        .top(px(3.0 * (1.0 - group_progress)))
                        .opacity(group_progress)
                        .min_w_0()
                        .overflow_hidden()
                        .ml(px(SPACE_3))
                        .pl(px(SPACE_3))
                        .py(px(SPACE_HALF))
                        .border_l_1()
                        .border_color(t.grid_minor)
                        .flex()
                        .flex_col()
                        .gap(px(SPACE_HALF))
                        .children(tools.iter().map(|tool| self.render_tool_row(tool, t, cx))),
                )
            })
            .into_any_element()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ToolActivityCategory {
    Read,
    Search,
    Command,
    Edit,
    Other,
}

pub(super) fn classify_completed_tool(tool: &ToolWorkItem) -> Option<ToolActivityCategory> {
    if !tool.finished || tool.is_err || tool.policy_blocked {
        return None;
    }
    match tool.tool_name.as_str() {
        "spawn_subagent" | "ask_user_question" | "ask_user" | "todo_write" | "exit_plan_mode"
        | "plan" => None,
        "edit_file" | "write_file" | "apply_patch" => Some(ToolActivityCategory::Edit),
        "read_file" | "read" | "view_file" | "list_dir" | "list_directory" | "find_files"
        | "glob" | "read_dir" => Some(ToolActivityCategory::Read),
        "search" | "grep" | "grep_search" | "search_files" | "ripgrep" | "web_search"
        | "search_web" | "fetch_url" | "web_fetch" => Some(ToolActivityCategory::Search),
        "bash" | "run_command" | "shell" | "execute" | "exec" | "terminal" => {
            Some(ToolActivityCategory::Command)
        }
        _ => Some(ToolActivityCategory::Other),
    }
}

pub(super) fn summarize_completed_activity_group(tools: &[&ToolWorkItem]) -> String {
    let mut searches = 0usize;
    let mut reads = 0usize;
    let mut commands = 0usize;
    let mut others = 0usize;
    for tool in tools {
        match classify_completed_tool(tool) {
            Some(ToolActivityCategory::Search) => searches += 1,
            Some(ToolActivityCategory::Read) => reads += 1,
            Some(ToolActivityCategory::Command) => commands += 1,
            Some(ToolActivityCategory::Other) => others += 1,
            Some(ToolActivityCategory::Edit) | None => {}
        }
    }
    let mut parts = Vec::new();
    if searches > 0 {
        parts.push(format!(
            "Searched {searches} {}",
            if searches == 1 { "query" } else { "queries" }
        ));
    }
    if reads > 0 {
        parts.push(format!(
            "Read {reads} {}",
            if reads == 1 { "file" } else { "files" }
        ));
    }
    if commands > 0 {
        parts.push(format!(
            "Ran {commands} {}",
            if commands == 1 { "command" } else { "commands" }
        ));
    }
    if others > 0 {
        parts.push(format!(
            "Called {others} {}",
            if others == 1 { "tool" } else { "tools" }
        ));
    }
    if parts.is_empty() {
        format!("{} steps", tools.len())
    } else {
        parts.join(" · ")
    }
}

fn summarize_completed_edit_group(tools: &[&ToolWorkItem]) -> (String, Option<(usize, usize)>) {
    let mut paths: Vec<String> = Vec::new();
    let mut total_add = 0usize;
    let mut total_del = 0usize;
    for tool in tools {
        let path = tool.target_hint().replace('\\', "/");
        if !path.is_empty() && !paths.iter().any(|p| p == &path) {
            paths.push(path);
        }
        let (a, d) = compute_tool_line_delta(tool);
        total_add += a;
        total_del += d;
    }
    let label = if paths.len() == 1 {
        format!("Edited {}", paths[0])
    } else {
        format!("Edited {} files", paths.len())
    };
    (label, Some((total_add, total_del)))
}
